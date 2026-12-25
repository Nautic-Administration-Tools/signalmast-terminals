//! An S3 server in this process and tests that use it.
use super::{config::*, *};
use crate::remote::Ask;
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    sync::{Arc, Mutex},
    thread,
};
use zeroize::Zeroizing;

const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

fn signature(a: String) -> String {
    a.rsplit_once("Signature=").unwrap().1.into()
}

/// The published AWS Signature Version 4 test suite.
#[test]
fn s3_signing_matches_aws_test_suite() {
    let sign = |method: &str, query: &str| {
        signature(
            Signature {
                method,
                path: "/",
                query,
                headers: vec![
                    ("x-amz-date", "20150830T123600Z"),
                    ("host", "example.amazonaws.com"),
                ],
                payload: &hash(b""),
                date: "20150830T123600Z",
                region: "us-east-1",
                service: "service",
            }
            .authorization("AKIDEXAMPLE", SECRET),
        )
    };
    assert_eq!(
        sign("GET", ""),
        "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
    );
    assert_eq!(
        sign(
            "GET",
            &canonical_query(&[("Param2", "value2"), ("Param1", "value1")])
        ),
        "b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500"
    );
    assert_eq!(
        sign("POST", ""),
        "5da7c1a2acd57cee7505fc6676e4e544621c30862966e37dddb68e92efbe5d6b"
    );
}

/// The examples in the S3 API reference, "Signature calculations".
#[test]
fn s3_signing_matches_s3_examples() {
    let secret = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    let date = "20130524T000000Z";
    let sign = |method: &str, path: &str, query: &str, extra: &[(&str, &str)], body: &[u8]| {
        let payload = hash(body);
        let mut headers = vec![
            ("host", "examplebucket.s3.amazonaws.com"),
            ("x-amz-content-sha256", payload.as_str()),
            ("x-amz-date", date),
        ];
        headers.extend_from_slice(extra);
        signature(
            Signature {
                method,
                path,
                query,
                headers,
                payload: &payload,
                date,
                region: "us-east-1",
                service: "s3",
            }
            .authorization("AKIAIOSFODNN7EXAMPLE", secret),
        )
    };
    assert_eq!(
        sign("GET", "/test.txt", "", &[("range", "bytes=0-9")], b""),
        "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
    );
    assert_eq!(
        sign(
            "PUT",
            &format!("/{}", encode("test$file.text", true)),
            "",
            &[
                ("date", "Fri, 24 May 2013 00:00:00 GMT"),
                ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
            ],
            b"Welcome to Amazon S3.",
        ),
        "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"
    );
    assert_eq!(
        sign("GET", "/", &canonical_query(&[("lifecycle", "")]), &[], b""),
        "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543"
    );
    assert_eq!(
        sign(
            "GET",
            "/",
            &canonical_query(&[("prefix", "J"), ("max-keys", "2")]),
            &[],
            b""
        ),
        "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
    );
    assert_eq!(amz_date(1_369_353_600), date);
    assert_eq!(
        http_time("Fri, 24 May 2013 00:00:00 GMT"),
        Some(1_369_353_600)
    );
    assert_eq!(iso_time("2013-05-24T00:00:00.000Z"), Some(1_369_353_600));
}

#[derive(Default)]
struct State {
    objects: BTreeMap<String, Vec<u8>>,
    parts: BTreeMap<u32, Vec<u8>>,
    log: Vec<String>,
    fail_part: bool,
    deny_buckets: bool,
    redirect: bool,
    no_conditions: bool,
    /// Another answer to a copy.
    copied: Option<&'static str>,
}
const COPIED: &str = "<CopyObjectResult><LastModified>2013-05-24T00:00:00.000Z</LastModified>\
                      <ETag>&quot;e&quot;</ETag></CopyObjectResult>";

fn decode(text: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next().unwrap(), bytes.next().unwrap()];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).unwrap(), 16).unwrap());
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).unwrap()
}

fn escape(s: &str) -> String {
    quick_xml::escape::escape(s).into_owned()
}

fn handle(state: &mut State, mut request: tiny_http::Request) {
    let headers: HashMap<String, String> = request
        .headers()
        .iter()
        .map(|h| {
            (
                h.field.as_str().as_str().to_ascii_lowercase(),
                h.value.as_str().to_string(),
            )
        })
        .collect();
    let method = request.method().to_string();
    let url = request.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let mut body = Vec::new();
    request.as_reader().read_to_end(&mut body).unwrap();

    // Recompute the signature from what actually arrived.
    let auth = &headers["authorization"];
    let field = |name: &str| {
        let rest = auth.split_once(name).unwrap().1;
        rest.split([',', ' ']).next().unwrap().to_string()
    };
    let signed = field("SignedHeaders=");
    let scope = field("Credential=");
    let scope: Vec<_> = scope.split('/').collect();
    let payload = &headers["x-amz-content-sha256"];
    let expected = Signature {
        method: &method,
        path,
        query,
        headers: signed
            .split(';')
            .map(|n| (n, headers[n].as_str()))
            .collect(),
        payload,
        date: &headers["x-amz-date"],
        region: scope[2],
        service: "s3",
    }
    .authorization("AKID", SECRET);
    assert_eq!(&expected, auth, "{method} {url}");
    if payload != UNSIGNED {
        assert_eq!(payload, &hash(&body));
    }

    let params: HashMap<String, String> = query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect();
    state.log.push(format!("{method} {url}"));
    let respond = |status: u16, body: Vec<u8>, extra: &[(&str, &str)]| {
        let mut response = tiny_http::Response::from_data(body).with_status_code(status);
        for (k, v) in extra {
            response.add_header(tiny_http::Header::from_bytes(*k, *v).unwrap());
        }
        response
    };
    let error = |status: u16, code: &str| {
        respond(
            status,
            format!("<Error><Code>{code}</Code><Message>nope\u{7}</Message></Error>").into_bytes(),
            &[],
        )
    };
    let ok = |xml: String| respond(200, xml.into_bytes(), &[]);
    if state.redirect && scope[2] != "eu-west-1" {
        let response = respond(301, Vec::new(), &[("x-amz-bucket-region", "eu-west-1")]);
        let _ = request.respond(response);
        return;
    }
    let path = decode(path.trim_start_matches('/'));
    let (bucket, key) = path.split_once('/').unwrap_or((&path, ""));
    let exists = state.objects.contains_key(key);
    let conditional = headers.contains_key("if-none-match");
    let response = if bucket.is_empty() {
        if state.deny_buckets {
            error(403, "AccessDenied")
        } else {
            ok("<ListAllMyBucketsResult><Buckets><Bucket><Name>data</Name>\
                <CreationDate>2013-05-24T00:00:00.000Z</CreationDate></Bucket>\
                <Bucket><Name>other</Name></Bucket></Buckets></ListAllMyBucketsResult>"
                .into())
        }
    } else if bucket != "data" {
        error(404, "NoSuchBucket")
    } else if params.contains_key("list-type") {
        let prefix = &params["prefix"];
        let mut items: Vec<(String, Option<usize>)> = Vec::new();
        for (k, v) in &state.objects {
            let Some(rest) = k.strip_prefix(prefix) else {
                continue;
            };
            match rest.split_once('/') {
                Some((folder, _)) => {
                    let p = format!("{prefix}{folder}/");
                    if !items.iter().any(|i| i.0 == p) {
                        items.push((p, None));
                    }
                }
                None => items.push((k.clone(), Some(v.len()))),
            }
        }
        // Two items per page to exercise continuation.
        let from: usize = params
            .get("continuation-token")
            .map_or(0, |t| t.trim_start_matches("t=+/").parse().unwrap());
        let max: usize = params["max-keys"].parse().unwrap();
        let to = items.len().min(from + max.min(2));
        let mut xml = String::from("<ListBucketResult>");
        for (name, size) in &items[from..to] {
            let name = escape(name);
            xml += &match size {
                Some(size) => format!(
                    "<Contents><Key>{name}</Key><Size>{size}</Size>\
                     <LastModified>2013-05-24T00:00:00.000Z</LastModified></Contents>"
                ),
                None => format!("<CommonPrefixes><Prefix>{name}</Prefix></CommonPrefixes>"),
            };
        }
        if to < items.len() {
            xml += &format!(
                "<IsTruncated>true</IsTruncated>\
                 <NextContinuationToken>t=+/{to}</NextContinuationToken>"
            );
        }
        ok(xml + "</ListBucketResult>")
    } else if params.contains_key("uploads") {
        state.parts.clear();
        ok("<InitiateMultipartUploadResult><UploadId>id+/=1</UploadId>\
            </InitiateMultipartUploadResult>"
            .into())
    } else if let Some(id) = params.get("uploadId") {
        assert_eq!(id, "id+/=1");
        match method.as_str() {
            "PUT" if state.fail_part && params["partNumber"] == "2" => error(500, "InternalError"),
            "PUT" => {
                let n = params["partNumber"].parse().unwrap();
                state.parts.insert(n, body);
                respond(200, Vec::new(), &[("ETag", &format!("\"e{n}\""))])
            }
            "DELETE" => {
                state.parts.clear();
                respond(204, Vec::new(), &[])
            }
            _ => {
                let text = String::from_utf8(body).unwrap();
                assert!(text.contains("<PartNumber>1</PartNumber><ETag>&quot;e1&quot;</ETag>"));
                let whole = state.parts.values().flatten().copied().collect();
                state.objects.insert(key.into(), whole);
                ok("<CompleteMultipartUploadResult/>".into())
            }
        }
    } else {
        match method.as_str() {
            "HEAD" | "GET" => match state.objects.get(key) {
                Some(data) => respond(
                    200,
                    data.clone(),
                    &[("Last-Modified", "Fri, 24 May 2013 00:00:00 GMT")],
                ),
                None => error(404, "NoSuchKey"),
            },
            "PUT" if conditional && state.no_conditions => error(501, "NotImplemented"),
            "PUT" if conditional && exists => error(412, "PreconditionFailed"),
            "PUT" => match headers.get("x-amz-copy-source") {
                Some(source) => {
                    let source = decode(source.strip_prefix("/data/").unwrap());
                    let data = state.objects[&source].clone();
                    state.objects.insert(key.into(), data);
                    ok(state.copied.unwrap_or(COPIED).into())
                }
                None => {
                    state.objects.insert(key.into(), body);
                    ok(String::new())
                }
            },
            "DELETE" => {
                state.objects.remove(key);
                respond(204, Vec::new(), &[])
            }
            _ => error(400, "Unexpected"),
        }
    };
    let _ = request.respond(response);
}

struct Server {
    http: Arc<tiny_http::Server>,
    state: Arc<Mutex<State>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.http.unblock();
    }
}

fn server(keys: &[&str]) -> (Server, S3) {
    let http = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
    let state = Arc::new(Mutex::new(State::default()));
    state.lock().unwrap().objects = keys
        .iter()
        .map(|k| (k.to_string(), k.as_bytes().to_vec()))
        .collect();
    let (listener, shared) = (http.clone(), state.clone());
    thread::spawn(move || {
        for request in listener.incoming_requests() {
            handle(&mut shared.lock().unwrap(), request);
        }
    });
    let profile = Profile {
        host: "s3://data/dir".into(),
        s3_endpoint: format!("http://{}", http.server_addr()),
        ..Default::default()
    };
    let creds = Credentials {
        access: "AKID".into(),
        secret: Zeroizing::new(SECRET.into()),
        token: Some(Zeroizing::new("token+/=".into())),
        region: "us-east-1".into(),
    };
    let s3 = S3::new(&profile, creds, Proxy::default()).unwrap();
    (Server { http, state }, s3)
}
fn names(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.name.as_str()).collect()
}
fn count(s: &Server, what: &str) -> usize {
    let state = s.state.lock().unwrap();
    state.log.iter().filter(|l| l.contains(what)).count()
}

const ODD: &str = "a b+c&d=e%f#g?h<i>\"j'é.txt";

#[test]
fn s3_browses_pages_and_transfers_odd_names() {
    let odd = format!("dir/{ODD}");
    let (s, mut s3) = server(&["dir/", "dir/sub/x", "dir/z1", "dir/z2", &odd, "top"]);
    let progress = Progress::default();
    let (path, entries) = s3.list(".").unwrap();
    assert_eq!(path, "/data/dir");
    assert_eq!(names(&entries), [ODD, "sub", "z1", "z2"]);
    assert!(entries[1].folder);
    assert_eq!(entries[0].modified, Some(1_369_353_600));
    assert!(count(&s, "continuation-token=t%3D%2B%2F2") == 1);
    assert_eq!(names(&s3.list("/data/dir/..").unwrap().1), ["dir", "top"]);
    assert_eq!(names(&s3.list("/").unwrap().1), ["data", "other"]);

    let file = format!("/data/dir/{ODD}");
    let mut out = Vec::new();
    s3.download(&file, &mut out, &progress).unwrap();
    assert_eq!(out, odd.as_bytes());
    assert_eq!(s3.stat(&file).unwrap().size, Some(odd.len() as u64));
    assert!(s3.stat("/data/dir/sub").unwrap().folder);
    assert!(s3.stat("/data/dir/none").is_err());

    let new = format!("/data/dir/new {ODD}");
    let done = Progress::default();
    s3.upload(&new, &mut &b"abc"[..], 3, false, &done).unwrap();
    assert_eq!(done.done.load(Ordering::Relaxed), 3);
    let again = s3.upload(&new, &mut &b"x"[..], 1, false, &progress);
    assert_eq!(again.unwrap_err().to_string(), "The file already exists");
    s3.upload(&new, &mut &b"xy"[..], 2, true, &progress)
        .unwrap();

    assert!(s3.rename(&new, &new).is_err());
    assert!(s3.rename(&new, &file).is_err());
    assert!(s3.rename("/data/dir/sub", "/data/dir/sub2").is_err());
    s3.rename(&new, "/data/dir/moved").unwrap();
    s3.rename(&file, "/data/dir/moved2").unwrap();
    assert_eq!(s.state.lock().unwrap().objects["dir/moved"], b"xy");
    assert_eq!(
        s.state.lock().unwrap().objects["dir/moved2"],
        odd.as_bytes()
    );

    s3.mkdir("/data/dir/made").unwrap();
    assert!(s3.mkdir("/data/dir/made").is_err());
    assert!(s3.remove("/data/dir/sub", true).is_err());
    s3.remove("/data/dir/made", true).unwrap();
    s3.remove("/data/dir/moved", false).unwrap();
    let state = s.state.lock().unwrap();
    assert!(!state.objects.contains_key("dir/made/"));
    assert!(!state.objects.contains_key("dir/moved"));
}

#[test]
fn s3_multipart_uploads_and_aborts() {
    let (s, mut s3) = server(&[]);
    (s3.single_max, s3.part_min) = (10, 8);
    let body: Vec<u8> = (0..20).collect();
    let progress = Progress::default();
    s3.upload("/data/big", &mut &body[..], 20, false, &progress)
        .unwrap();
    assert_eq!(s.state.lock().unwrap().objects["big"], body);
    assert_eq!(count(&s, "partNumber="), 3);
    assert_eq!(progress.done.load(Ordering::Relaxed), 20);

    s.state.lock().unwrap().fail_part = true;
    let error = s3
        .upload("/data/big2", &mut &body[..], 20, false, &progress)
        .unwrap_err();
    assert!(error.to_string().contains("InternalError"), "{error}");
    assert_eq!(count(&s, "DELETE /data/big2?uploadId="), 1);

    progress.cancel.store(true, Ordering::Relaxed);
    let error = s3
        .upload("/data/big3", &mut &body[..], 20, false, &progress)
        .unwrap_err();
    assert_eq!(error.to_string(), "Canceled");
    assert_eq!(count(&s, "DELETE /data/big3?uploadId="), 1);
    let error = s3
        .upload("/data/small", &mut &body[..], 5, false, &progress)
        .unwrap_err();
    assert_eq!(error.to_string(), "Canceled");
    assert!(!s.state.lock().unwrap().objects.contains_key("small"));
}

#[test]
fn s3_errors_redirects_and_compatible_services() {
    let (s, mut s3) = server(&["dir/a"]);
    let error = s3.list("/missing").unwrap_err().to_string();
    assert_eq!(error, "S3 error 404 NoSuchBucket: nope");
    s.state.lock().unwrap().deny_buckets = true;
    assert_eq!(names(&s3.list("/").unwrap().1), ["data"]);
    s3.bucket.clear();
    let error = s3.list("/").unwrap_err().to_string();
    assert!(error.contains("403 AccessDenied") && error.contains("permissions"));

    s.state.lock().unwrap().no_conditions = true;
    let progress = Progress::default();
    s3.upload("/data/new", &mut &b"abc"[..], 3, false, &progress)
        .unwrap();
    assert_eq!(s.state.lock().unwrap().objects["new"], b"abc");
    assert_eq!(progress.done.load(Ordering::Relaxed), 3);

    s.state.lock().unwrap().redirect = true;
    assert_eq!(names(&s3.list("/data/dir").unwrap().1), ["a"]);
    assert_eq!(s3.regions["data"], "eu-west-1");
    // Dot segments would be rewritten by URL parsing, so they are refused.
    assert!(s3.url("us-east-1", "data", "a/../b").is_err());
}

#[test]
fn s3_urls_endpoints_and_locations() {
    let (_s, mut s3) = server(&[]);
    s3.endpoint = None;
    let url = |region, bucket, key| s3.url(region, bucket, key).unwrap().0.to_string();
    assert_eq!(
        url("eu-west-1", "data", "a b"),
        "https://data.s3.eu-west-1.amazonaws.com/a%20b"
    );
    assert_eq!(
        url("us-east-1", "my.data", "k"),
        "https://s3.us-east-1.amazonaws.com/my.data/k"
    );
    assert_eq!(
        url("cn-north-1", "", ""),
        "https://s3.cn-north-1.amazonaws.com.cn/"
    );
    assert!(s3.url("us-east-1", "evil.com#", "").is_err());
    assert!(endpoint("minio.example:9000").unwrap().is_some());
    assert!(endpoint("http://127.0.0.1:9000").is_ok());
    assert!(endpoint("http://[::1]:9000").is_ok());
    assert!(endpoint("http://minio.example").is_err());
    assert!(endpoint("https://user:pw@minio.example").is_err());
}

struct Answers(Mutex<VecDeque<&'static str>>);
impl Ask for Answers {
    fn ask(&self, _question: &str, _secret: bool) -> Result<Zeroizing<String>> {
        let answer = self.0.lock().unwrap().pop_front().context("Canceled")?;
        Ok(Zeroizing::new(answer.into()))
    }
}

#[test]
fn s3_credential_sources_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("credentials");
    let config = dir.path().join("config");
    fs::write(
        &shared,
        "[default]\naws_access_key_id = FILE\naws_secret_access_key=fs\n\
         [work]\naws_access_key_id=WORK\naws_secret_access_key=ws\naws_session_token=wt\n",
    )
    .unwrap();
    fs::write(
        &config,
        "[default]\nregion = eu-north-1\n[profile work]\nregion=ap-south-1\n\
         [profile sso]\nsso_session = x\n[profile role]\nrole_arn=arn\nsource_profile=work\n",
    )
    .unwrap();
    let mut vars = HashMap::from([
        ("AWS_SHARED_CREDENTIALS_FILE", shared.to_str().unwrap()),
        ("AWS_CONFIG_FILE", config.to_str().unwrap()),
    ]);
    let get = |p: &Profile, vars: &HashMap<&str, &str>, password: &str, ask: &[&'static str]| {
        credentials(
            p,
            &Login::new(Zeroizing::new(password.into()), false),
            &|n| vars.get(n).map(|v| v.to_string()),
            &Answers(Mutex::new(ask.iter().copied().collect())),
        )
    };
    let user = |u: &str| Profile {
        user: u.into(),
        ..Default::default()
    };
    let c = get(&user(""), &vars, "", &[]).unwrap();
    assert_eq!(
        (c.access.as_str(), c.region.as_str()),
        ("FILE", "eu-north-1")
    );
    let c = get(&user("work"), &vars, "", &[]).unwrap();
    assert_eq!(
        (c.access.as_str(), c.region.as_str()),
        ("WORK", "ap-south-1")
    );
    assert_eq!(c.token.unwrap().as_str(), "wt");
    for (profile, word) in [("sso", "single sign-on"), ("role", "assumes a role")] {
        let error = get(&user(profile), &vars, "", &[]).err().unwrap();
        assert!(error.to_string().contains(word), "{error}");
    }
    let c = get(&user("none"), &vars, "", &["ASKED", "s"]).unwrap();
    assert_eq!(c.access, "ASKED");
    assert!(get(&user("none"), &vars, "", &[]).is_err());

    vars.insert("AWS_ACCESS_KEY_ID", "ENV");
    vars.insert("AWS_SECRET_ACCESS_KEY", "es");
    assert_eq!(get(&user("work"), &vars, "", &[]).unwrap().access, "ENV");
    let vault = Profile {
        login: "entry".into(),
        ..user("VAULT")
    };
    assert_eq!(get(&vault, &vars, "vs", &[]).unwrap().access, "VAULT");
    assert!(get(&vault, &vars, "", &[]).is_err());
    assert!(get(&vault, &vars, "has space", &[]).is_err());
}

fn vars(list: &[(&str, &str)]) -> Result<Proxy> {
    proxy(&|name| {
        let (_, value) = list.iter().find(|(n, _)| *n == name)?;
        Some(value.to_string())
    })
}
#[test]
fn s3_proxy_settings() {
    assert!(vars(&[]).unwrap().server.is_none());
    for good in [
        "http://p.example:3128",
        "p.example:3128",
        "http://p.example/",
    ] {
        assert!(vars(&[("https_proxy", good)]).unwrap().server.is_some());
    }
    assert!(vars(&[("ALL_PROXY", "http://p.example")])
        .unwrap()
        .server
        .is_some());
    for bad in [
        "https://me:hidden@p.example",
        "socks5://me:hidden@p.example",
        "http://me:hidden@",
    ] {
        let e = vars(&[("HTTPS_PROXY", bad)]).err().unwrap();
        assert!(!format!("{e:#}").contains("hidden"), "{e:#}");
    }
    let list = vars(&[
        ("HTTPS_PROXY", "http://p.example"),
        (
            "NO_PROXY",
            "localhost, .corp.example,*.other.example minio.example:9000",
        ),
    ])
    .unwrap()
    .direct;
    for (url, direct) in [
        ("https://localhost/", true),
        ("https://a.corp.example/", true),
        ("https://corp.example/", true),
        ("https://notcorp.example/", false),
        ("https://b.other.example/", true),
        ("https://minio.example:9000/", true),
        ("https://minio.example/", false),
        ("https://s3.amazonaws.com/", false),
    ] {
        assert_eq!(
            bypassed(&list, &url::Url::parse(url).unwrap()),
            direct,
            "{url}"
        );
    }
}
/// A tunnel to `to` for everybody who knows the password of the proxy.
fn tunnel(to: u16) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let log = heads.clone();
    thread::spawn(move || {
        for mut client in listener.incoming().map_while(Result::ok) {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                client.read_exact(&mut byte).unwrap();
                head.push(byte[0])
            }
            let head = String::from_utf8(head).unwrap();
            // "me:p@ss"
            let known = head.contains("bWU6cEBzcw==");
            log.lock().unwrap().push(head);
            if !known {
                let _ = client.write_all(b"HTTP/1.1 407 No\r\nContent-Length: 0\r\n\r\n");
                continue;
            }
            client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            let mut server = std::net::TcpStream::connect(("127.0.0.1", to)).unwrap();
            let (mut a, mut b) = (client.try_clone().unwrap(), server.try_clone().unwrap());
            thread::spawn(move || io::copy(&mut a, &mut b));
            thread::spawn(move || io::copy(&mut server, &mut client));
        }
    });
    (port, heads)
}
#[test]
fn s3_goes_through_the_proxy_and_the_proxy_sees_no_secret() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for tcp in listener.incoming().map_while(Result::ok) {
            let tls = rustls::ServerConnection::new(crate::test_tls::server_tls()).unwrap();
            let mut tls = rustls::StreamOwned::new(tls, tcp);
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                if tls.read_exact(&mut byte).is_err() {
                    break;
                }
                head.push(byte[0])
            }
            let body = "<ListAllMyBucketsResult><Buckets><Bucket><Name>through</Name>\
                        </Bucket></Buckets></ListAllMyBucketsResult>";
            let _ = write!(
                tls,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let (through, heads) = tunnel(port);
    let open = |address: String, no_proxy: &str| {
        let profile = Profile {
            s3_endpoint: format!("https://localhost:{port}"),
            ..Default::default()
        };
        let creds = Credentials {
            access: "AKID".into(),
            secret: Zeroizing::new(SECRET.into()),
            token: Some(Zeroizing::new("token".into())),
            region: "us-east-1".into(),
        };
        let set = || vars(&[("HTTPS_PROXY", &address), ("NO_PROXY", no_proxy)]).unwrap();
        let mut s3 = S3::new(&profile, creds, set()).unwrap();
        // The server has a certificate of the test authority.
        let agent = || ureq::AgentBuilder::new().tls_config(crate::test_tls::client_tls());
        s3.agent = agent().build();
        s3.proxied = set().server.map(|p| agent().proxy(p).build());
        s3
    };
    let mut s3 = open(format!("http://me:p%40ss@127.0.0.1:{through}"), "");
    assert_eq!(names(&s3.list(".").unwrap().1), ["through"]);
    {
        let heads = heads.lock().unwrap();
        assert!(
            heads[0].starts_with(&format!("CONNECT localhost:{port} ")),
            "{heads:?}"
        );
        assert!(
            !heads[0].contains("AKID") && !heads[0].contains("token"),
            "{heads:?}"
        );
    }
    let mut s3 = open(format!("http://me:hidden@127.0.0.1:{through}"), "");
    let e = format!("{:#}", s3.list(".").unwrap_err());
    assert!(e.contains("refused its user name or password"), "{e}");
    assert!(!e.contains("hidden"), "{e}");
    let before = heads.lock().unwrap().len();
    let mut s3 = open(format!("http://127.0.0.1:{through}"), "localhost");
    assert_eq!(names(&s3.list(".").unwrap().1), ["through"]);
    assert_eq!(heads.lock().unwrap().len(), before);
}

#[test]
fn s3_rename_keeps_the_source_without_a_confirmed_copy() {
    let (s, mut s3) = server(&["dir/a"]);
    assert!(!s3.renames_folders());
    for answer in [
        "",
        "<CopyObjectResult/>",
        "<CopyObjectResult><ETag></ETag></CopyObjectResult>",
        "<CopyObjectResult><ETag>&quot;&quot;</ETag></CopyObjectResult>",
        "<CopyObjectResult><ETag>&quot;e&quot;</ETag>",
        "<Error><Code>InternalError</Code></Error>",
    ] {
        s.state.lock().unwrap().copied = Some(answer);
        assert!(s3.rename("/data/dir/a", "/data/dir/b").is_err(), "{answer}");
        let mut state = s.state.lock().unwrap();
        assert_eq!(state.objects["dir/a"], b"dir/a", "{answer}");
        state.objects.remove("dir/b");
    }
    assert_eq!(count(&s, "DELETE"), 0);
    s.state.lock().unwrap().copied = None;
    s3.rename("/data/dir/a", "/data/dir/b").unwrap();
    assert_eq!(count(&s, "DELETE"), 1);
}
