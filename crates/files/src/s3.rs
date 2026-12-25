//! Built-in S3 client for the file browser. Requests use AWS Signature Version 4.
mod config;
mod sign;
use crate::{
    protocol::{s3_endpoint as endpoint, Profile},
    remote::{Connector, Entry, Features, Login, Progress, Remote},
    time::{now, unix_time},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use config::{bypassed, credentials, proxy, Credentials, Proxy};
use quick_xml::events::Event;
use sign::{amz_date, canonical_query, encode, hash, Signature};
use std::{
    collections::HashMap,
    env, fmt,
    io::{self, Read, Write},
    sync::atomic::Ordering,
    time::Duration,
};

const MIB: u64 = 1024 * 1024;
const MAX_XML: u64 = 8 * 1024 * 1024;
const MAX_PAGES: usize = 100;
const MAX_COPY: u64 = 5 * 1024 * MIB;
const UNSIGNED: &str = "UNSIGNED-PAYLOAD";

/// The login has no password unless the vault supplied one.
pub fn connector(p: &Profile, login: Login) -> Connector {
    let p = p.clone();
    Box::new(move |ask| {
        let env = |name: &str| env::var(name).ok().filter(|v| !v.is_empty());
        let creds = credentials(&p, &login, &env, ask)?;
        let mut s3 = S3::new(&p, creds, proxy(&env)?)?;
        s3.login = Some(login);
        Ok(Box::new(s3))
    })
}

/// `2013-05-24T00:00:00.000Z`
fn iso_time(s: &str) -> Option<i64> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<u32>().ok();
    unix_time(
        i64::from(n(0, 4)?),
        n(5, 7)?,
        n(8, 10)?,
        n(11, 13)?,
        n(14, 16)?,
        n(17, 19)?,
    )
}

/// `Fri, 24 May 2013 00:00:00 GMT`
fn http_time(s: &str) -> Option<i64> {
    let mut words = s.split_whitespace().skip(1);
    let day = words.next()?.parse().ok()?;
    let month = words.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| *m == month)? as u32
        + 1;
    let year = words.next()?.parse().ok()?;
    let mut clock = words.next()?.split(':');
    let mut next = || clock.next()?.parse().ok();
    unix_time(year, month, day, next()?, next()?, next()?)
}

/// Visit every element with its path below the root and its direct text.
fn xml(text: &str, mut visit: impl FnMut(&[String], &str)) -> Result<String> {
    let mut reader = quick_xml::Reader::from_str(text);
    reader.config_mut().expand_empty_elements = true;
    let mut path: Vec<String> = Vec::new();
    let mut root = String::new();
    let mut value = String::new();
    loop {
        match reader.read_event().context("Invalid XML from the server")? {
            Event::Start(e) => {
                ensure!(path.len() < 16, "Invalid XML from the server");
                path.push(String::from_utf8_lossy(e.local_name().as_ref()).into_owned());
                if path.len() == 1 {
                    root.clone_from(&path[0]);
                }
                value.clear();
            }
            Event::Text(t) => value.push_str(&t.unescape().context("Invalid XML from the server")?),
            Event::CData(t) => value.push_str(&String::from_utf8_lossy(&t)),
            Event::End(_) => {
                if path.len() > 1 {
                    visit(&path[1..], &value);
                }
                path.pop();
                value.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    ensure!(
        !root.is_empty() && path.is_empty(),
        "Invalid XML from the server"
    );
    Ok(root)
}

#[derive(Debug)]
struct ApiError {
    status: u16,
    code: String,
    message: String,
}
impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hint = match (self.code.as_str(), self.status) {
            ("InvalidAccessKeyId", _) => ". Check the access key ID",
            ("SignatureDoesNotMatch", _) => ". Check the secret access key",
            ("ExpiredToken", _) => ". Refresh the session credentials",
            ("RequestTimeTooSkewed", _) => ". Check the clock of this computer",
            ("AccessDenied", _) | (_, 403) => ". Check the permissions of this key",
            _ => "",
        };
        write!(f, "S3 error {} {}", self.status, self.code)?;
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        f.write_str(hint)
    }
}
impl std::error::Error for ApiError {}

fn status_of(e: &anyhow::Error) -> u16 {
    e.downcast_ref::<ApiError>().map_or(0, |e| e.status)
}

fn api_error(status: u16, body: &str) -> ApiError {
    let clean = |s: &str| {
        s.chars()
            .filter(|c| !c.is_control())
            .take(300)
            .collect::<String>()
    };
    let (mut code, mut message) = (String::new(), String::new());
    let _ = xml(body, |path, text| match path {
        [name] if name == "Code" => code = clean(text),
        [name] if name == "Message" => message = clean(text),
        _ => {}
    });
    ApiError {
        status,
        code,
        message,
    }
}

fn body_text(response: ureq::Response, max: u64) -> Result<String> {
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(max + 1)
        .read_to_end(&mut bytes)
        .context("The connection was lost")?;
    ensure!(bytes.len() as u64 <= max, "The server reply is too large");
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn valid_region(region: &str) -> bool {
    !region.is_empty()
        && region.len() <= 40
        && region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Bucket names become part of host names, so only harmless characters pass.
fn valid_bucket(bucket: &str) -> bool {
    !bucket.starts_with(['.', '-'])
        && (1..=255).contains(&bucket.len())
        && bucket
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Split "/bucket/some/key" into bucket and key.
fn split(path: &str) -> (&str, &str) {
    let path = path.trim_start_matches('/');
    path.split_once('/').unwrap_or((path, ""))
}

fn normalize(path: &str) -> String {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Counts bytes as the HTTP library sends them and stops when canceled.
struct Counted<'a> {
    data: &'a [u8],
    progress: &'a Progress,
}
impl Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.data.read(buf)?;
        self.progress
            .add(n)
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(n)
    }
}

struct Request<'a> {
    method: &'a str,
    bucket: &'a str,
    key: &'a str,
    query: &'a [(&'a str, &'a str)],
    headers: &'a [(&'a str, &'a str)],
    body: &'a [u8],
    progress: Option<&'a Progress>,
}
impl<'a> Request<'a> {
    fn new(method: &'a str, bucket: &'a str, key: &'a str) -> Self {
        Self {
            method,
            bucket,
            key,
            query: &[],
            headers: &[],
            body: &[],
            progress: None,
        }
    }
}

struct S3 {
    creds: Credentials,
    endpoint: Option<url::Url>,
    agent: ureq::Agent,
    /// The same through the proxy.
    proxied: Option<ureq::Agent>,
    direct: Vec<String>,
    login: Option<Login>,
    /// Buckets whose region differs from the configured one.
    regions: HashMap<String, String>,
    bucket: String,
    start: String,
    /// Larger uploads use multipart.
    single_max: u64,
    part_min: u64,
}

impl S3 {
    fn new(p: &Profile, creds: Credentials, proxy: Proxy) -> Result<Self> {
        ensure!(valid_region(&creds.region), "Invalid S3 region name");
        let location = p.host.trim();
        let location = location.strip_prefix("s3://").unwrap_or(location);
        let start = normalize(location);
        let bucket = split(&start).0.to_string();
        ensure!(
            bucket.is_empty() || valid_bucket(&bucket),
            "Enter the location as s3://bucket/prefix"
        );
        let agent = || {
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(15))
                .timeout_read(Duration::from_secs(30))
                .timeout_write(Duration::from_secs(30))
        };
        Ok(Self {
            creds,
            endpoint: endpoint(&p.s3_endpoint)?,
            agent: agent().build(),
            proxied: proxy.server.map(|server| agent().proxy(server).build()),
            direct: proxy.direct,
            login: None,
            regions: HashMap::new(),
            bucket,
            start,
            single_max: 64 * MIB,
            part_min: 8 * MIB,
        })
    }

    /// The full URL and the path that must be signed.
    fn url(&self, region: &str, bucket: &str, key: &str) -> Result<(url::Url, String)> {
        ensure!(
            bucket.is_empty() || valid_bucket(bucket),
            "Invalid bucket name"
        );
        ensure!(
            !key.split('/').any(|s| s == "." || s == ".."),
            "Keys with . or .. between slashes are not supported"
        );
        let key = encode(key, true);
        let (base, path) = match &self.endpoint {
            Some(e) => {
                let mut path = e.path().trim_end_matches('/').to_string();
                if !bucket.is_empty() {
                    path = format!("{path}/{bucket}");
                    if !key.is_empty() {
                        path = format!("{path}/{key}");
                    }
                }
                (e.origin().ascii_serialization(), path)
            }
            None => {
                let suffix = if region.starts_with("cn-") {
                    "amazonaws.com.cn"
                } else {
                    "amazonaws.com"
                };
                let service = format!("s3.{region}.{suffix}");
                // Dots in a bucket name break the wildcard certificate.
                if bucket.is_empty() {
                    (format!("https://{service}"), String::new())
                } else if bucket.contains(['.', '_']) {
                    let mut path = format!("/{bucket}");
                    if !key.is_empty() {
                        path = format!("{path}/{key}");
                    }
                    (format!("https://{service}"), path)
                } else {
                    (format!("https://{bucket}.{service}"), format!("/{key}"))
                }
            }
        };
        let path = if path.is_empty() { "/".into() } else { path };
        let url = url::Url::parse(&format!("{base}{path}")).context("Invalid object name")?;
        // Never send a request whose path differs from the one that was asked for.
        ensure!(url.path() == path, "This object name is not supported");
        Ok((url, path))
    }

    fn send(&self, r: &Request, region: &str) -> Result<ureq::Response> {
        let (mut url, path) = self.url(region, r.bucket, r.key)?;
        let query = canonical_query(r.query);
        if !query.is_empty() {
            url.set_query(Some(&query));
        }
        let mut host = url.host_str().context("Invalid S3 endpoint")?.to_string();
        if let Some(port) = url.port() {
            host = format!("{host}:{port}");
        }
        let payload = if r.body.is_empty() {
            hash(b"")
        } else if url.scheme() == "https" {
            UNSIGNED.into()
        } else {
            hash(r.body)
        };
        let date = amz_date(now());
        let mut headers = vec![
            ("host", host.as_str()),
            ("x-amz-content-sha256", payload.as_str()),
            ("x-amz-date", date.as_str()),
        ];
        if let Some(token) = &self.creds.token {
            headers.push(("x-amz-security-token", token.as_str()));
        }
        headers.extend_from_slice(r.headers);
        let authorization = Signature {
            method: r.method,
            path: &path,
            query: &query,
            headers: headers.clone(),
            payload: &payload,
            date: &date,
            region,
            service: "s3",
        }
        .authorization(&self.creds.access, &self.creds.secret);
        // Plain HTTP is allowed for this computer only, which no proxy can reach.
        let through = self
            .proxied
            .as_ref()
            .filter(|_| url.scheme() == "https" && !bypassed(&self.direct, &url));
        let agent = through.unwrap_or(&self.agent);
        let mut request = agent.request_url(r.method, &url);
        for (name, value) in headers {
            request = request.set(name, value);
        }
        request = request.set("authorization", &authorization);
        let result = if matches!(r.method, "PUT" | "POST") {
            let request = request.set("content-length", &r.body.len().to_string());
            match r.progress {
                Some(progress) => request.send(Counted {
                    data: r.body,
                    progress,
                }),
                None => request.send_bytes(r.body),
            }
        } else {
            request.call()
        };
        match result {
            Ok(response) | Err(ureq::Error::Status(_, response)) => Ok(response),
            Err(ureq::Error::Transport(e)) => {
                if r.progress.is_some_and(|p| p.cancel.load(Ordering::Relaxed)) {
                    bail!("Canceled")
                }
                let place = match (through.is_some(), e.kind()) {
                    (true, ureq::ErrorKind::ProxyUnauthorized) => {
                        bail!("The proxy of HTTPS_PROXY refused its user name or password")
                    }
                    (true, _) => " through the proxy of HTTPS_PROXY",
                    _ => "",
                };
                Err(anyhow!(
                    "Cannot reach {host}{place}: {}. Check the network, region and endpoint",
                    e.message()
                        .map(str::to_string)
                        .unwrap_or_else(|| e.kind().to_string())
                ))
            }
        }
    }

    /// Send a request, following one region redirect, and turn failures into `ApiError`.
    fn call(&mut self, r: Request) -> Result<ureq::Response> {
        let region = self
            .regions
            .get(r.bucket)
            .unwrap_or(&self.creds.region)
            .clone();
        let sent = r.progress.map(|p| p.done.load(Ordering::Relaxed));
        let mut response = self.send(&r, &region)?;
        if response.status() >= 300 {
            let other = response
                .header("x-amz-bucket-region")
                .filter(|h| valid_region(h) && *h != region)
                .map(str::to_string);
            if let Some(other) = other {
                if let (Some(progress), Some(sent)) = (r.progress, sent) {
                    progress.done.store(sent, Ordering::Relaxed);
                }
                response = self.send(&r, &other)?;
                self.regions.insert(r.bucket.into(), other);
            }
        }
        let status = response.status();
        if status >= 300 {
            let text = body_text(response, 64 * 1024).unwrap_or_default();
            return Err(api_error(status, &text).into());
        }
        if let Some(login) = self.login.take() {
            login.prove()
        }
        Ok(response)
    }

    /// Size and modification time, or `None` when the object does not exist.
    fn head(&mut self, bucket: &str, key: &str) -> Result<Option<(u64, Option<i64>)>> {
        match self.call(Request::new("HEAD", bucket, key)) {
            Ok(r) => Ok(Some((
                r.header("content-length")
                    .and_then(|v| v.parse().ok())
                    .context("The server did not report a size")?,
                r.header("last-modified").and_then(http_time),
            ))),
            Err(e) if status_of(&e) == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn buckets(&mut self) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        let mut token = String::new();
        for _ in 0..MAX_PAGES {
            let query = [("continuation-token", token.as_str())];
            let mut request = Request::new("GET", "", "");
            if !token.is_empty() {
                request.query = &query;
            }
            let text = body_text(self.call(request)?, MAX_XML)?;
            let mut next = String::new();
            let mut entry = Entry {
                folder: true,
                ..Default::default()
            };
            xml(&text, |path, value| match path {
                [a, b, c] if a == "Buckets" && b == "Bucket" => match c.as_str() {
                    "Name" => entry.name = value.into(),
                    "CreationDate" => entry.modified = iso_time(value),
                    _ => {}
                },
                [a, b] if a == "Buckets" && b == "Bucket" => {
                    if valid_bucket(&entry.name) {
                        out.push(entry.clone());
                    }
                }
                [a] if a == "ContinuationToken" => next = value.into(),
                _ => {}
            })?;
            if next.is_empty() {
                return Ok(out);
            }
            token = next;
        }
        bail!("There are too many buckets to list")
    }

    /// One `ListObjectsV2` page. Returns the token for the next one.
    fn page(
        &mut self,
        bucket: &str,
        prefix: &str,
        token: &str,
        max: &str,
        out: &mut Vec<Entry>,
    ) -> Result<(usize, String)> {
        let mut query = vec![
            ("list-type", "2"),
            ("delimiter", "/"),
            ("prefix", prefix),
            ("max-keys", max),
        ];
        if !token.is_empty() {
            query.push(("continuation-token", token));
        }
        let mut request = Request::new("GET", bucket, "");
        request.query = &query;
        let text = body_text(self.call(request)?, MAX_XML)?;
        let mut found = 0;
        let (mut next, mut truncated) = (String::new(), false);
        let mut entry = Entry::default();
        let add = |mut entry: Entry, out: &mut Vec<Entry>| {
            let Some(name) = entry.name.strip_prefix(prefix) else {
                return;
            };
            let name = if entry.folder {
                name.strip_suffix('/').unwrap_or(name)
            } else {
                name
            };
            if !matches!(name, "" | "." | "..")
                && !name.contains('/')
                && !name.contains(char::is_control)
            {
                entry.name = name.into();
                out.push(entry);
            }
        };
        let root = xml(&text, |path, value| match path {
            [a, b] if a == "Contents" => match b.as_str() {
                "Key" => entry.name = value.into(),
                "Size" => entry.size = value.parse().ok(),
                "LastModified" => entry.modified = iso_time(value),
                _ => {}
            },
            [a] if a == "Contents" => {
                found += 1;
                add(std::mem::take(&mut entry), out);
            }
            [a, b] if a == "CommonPrefixes" && b == "Prefix" => {
                found += 1;
                add(
                    Entry {
                        name: value.into(),
                        folder: true,
                        ..Default::default()
                    },
                    out,
                );
            }
            [a] if a == "IsTruncated" => truncated = value == "true",
            [a] if a == "NextContinuationToken" => next = value.into(),
            _ => {}
        })?;
        ensure!(root == "ListBucketResult", "This is not an S3 listing");
        ensure!(
            !truncated || !next.is_empty(),
            "The server cut the listing short"
        );
        Ok((found, if truncated { next } else { String::new() }))
    }

    fn objects(&mut self, bucket: &str, prefix: &str) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        let mut token = String::new();
        for _ in 0..MAX_PAGES {
            token = self.page(bucket, prefix, &token, "1000", &mut out)?.1;
            if token.is_empty() {
                return Ok(out);
            }
        }
        bail!("This folder has too many entries to list. Open a narrower prefix")
    }

    /// Bucket and key of a path that must name an object.
    fn object(&self, path: &str) -> Result<(String, String)> {
        let path = self.absolute(path);
        let (bucket, key) = split(&path);
        ensure!(!key.is_empty(), "Open a bucket and name a file");
        Ok((bucket.into(), key.into()))
    }

    fn absolute(&self, path: &str) -> String {
        match path {
            "" | "." => self.start.clone(),
            p if p.starts_with('/') => normalize(p),
            p => normalize(&format!("{}/{p}", self.start)),
        }
    }

    /// PUT that refuses to replace an existing object when `create` is set.
    fn put(&mut self, request: Request, create: bool) -> Result<ureq::Response> {
        let condition = [("if-none-match", "*")];
        let (bucket, key) = (request.bucket, request.key);
        let (method, query, body, progress) = (
            request.method,
            request.query,
            request.body,
            request.progress,
        );
        let sent = progress.map(|p| p.done.load(Ordering::Relaxed));
        let mut conditional = Request::new(method, bucket, key);
        (conditional.query, conditional.body, conditional.progress) = (query, body, progress);
        if create {
            conditional.headers = &condition;
        }
        match self.call(conditional) {
            // Some compatible services lack conditional writes; the earlier check remains.
            Err(e) if create && status_of(&e) == 501 => {
                if let (Some(progress), Some(sent)) = (progress, sent) {
                    progress.done.store(sent, Ordering::Relaxed);
                }
                let mut request = Request::new(method, bucket, key);
                (request.query, request.body, request.progress) = (query, body, progress);
                self.call(request)
            }
            Err(e) if status_of(&e) == 412 => bail!("The file already exists"),
            other => other,
        }
    }

    fn multipart(
        &mut self,
        bucket: &str,
        key: &str,
        from: &mut dyn Read,
        size: u64,
        create: bool,
        progress: &Progress,
    ) -> Result<()> {
        let mut request = Request::new("POST", bucket, key);
        request.query = &[("uploads", "")];
        let text = body_text(self.call(request)?, 64 * 1024)?;
        let mut id = String::new();
        xml(&text, |path, value| {
            if matches!(path, [a] if a == "UploadId") {
                id = value.into();
            }
        })?;
        ensure!(!id.is_empty(), "The server did not start the upload");
        let result = self.parts(bucket, key, &id, from, size, create, progress);
        if result.is_err() {
            let query = [("uploadId", id.as_str())];
            let mut abort = Request::new("DELETE", bucket, key);
            abort.query = &query;
            // Best effort: the original error matters more.
            let _ = self.call(abort);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn parts(
        &mut self,
        bucket: &str,
        key: &str,
        id: &str,
        from: &mut dyn Read,
        size: u64,
        create: bool,
        progress: &Progress,
    ) -> Result<()> {
        let part = self.part_min.max(size.div_ceil(10_000));
        let mut buffer = vec![0; usize::try_from(part.min(size))?];
        let mut complete = String::from("<CompleteMultipartUpload>");
        let mut left = size;
        let mut number = 0;
        while left > 0 {
            let n = left.min(part) as usize;
            ensure!(!progress.cancel.load(Ordering::Relaxed), "Canceled");
            from.read_exact(&mut buffer[..n])
                .context("Cannot read the local file, or it became shorter")?;
            number += 1;
            let number_text = number.to_string();
            let query = [("partNumber", number_text.as_str()), ("uploadId", id)];
            let mut request = Request::new("PUT", bucket, key);
            request.query = &query;
            request.body = &buffer[..n];
            request.progress = Some(progress);
            let response = self.call(request)?;
            let tag = response
                .header("etag")
                .context("The server did not confirm a part")?;
            complete.push_str(&format!(
                "<Part><PartNumber>{number}</PartNumber><ETag>{}</ETag></Part>",
                quick_xml::escape::escape(tag)
            ));
            left -= n as u64;
        }
        complete.push_str("</CompleteMultipartUpload>");
        let query = [("uploadId", id)];
        let mut request = Request::new("POST", bucket, key);
        request.query = &query;
        request.body = complete.as_bytes();
        let text = body_text(self.put(request, create)?, 64 * 1024)?;
        // S3 can report a failure with status 200 here.
        if xml(&text, |_, _| {})? == "Error" {
            return Err(api_error(200, &text).into());
        }
        Ok(())
    }
}

impl Remote for S3 {
    fn features(&self) -> Features {
        Features {
            mkdir: true,
            rename: true,
            remove: true,
            chmod: false,
        }
    }

    fn list(&mut self, path: &str) -> Result<(String, Vec<Entry>)> {
        let path = self.absolute(path);
        let (bucket, key) = split(&path);
        let entries = if bucket.is_empty() {
            match self.buckets() {
                Err(e) if status_of(&e) == 403 && !self.bucket.is_empty() => vec![Entry {
                    name: self.bucket.clone(),
                    folder: true,
                    ..Default::default()
                }],
                other => other?,
            }
        } else {
            let prefix = if key.is_empty() {
                String::new()
            } else {
                format!("{key}/")
            };
            self.objects(bucket, &prefix)?
        };
        Ok((path, entries))
    }

    fn stat(&mut self, path: &str) -> Result<Entry> {
        let path = self.absolute(path);
        let (bucket, key) = split(&path);
        let name = path.rsplit('/').next().filter(|n| !n.is_empty());
        let mut entry = Entry {
            name: name.unwrap_or("/").into(),
            folder: true,
            ..Default::default()
        };
        if key.is_empty() {
            return Ok(entry);
        }
        if let Some((size, modified)) = self.head(bucket, key)? {
            (entry.folder, entry.size, entry.modified) = (false, Some(size), modified);
            return Ok(entry);
        }
        let (found, _) = self.page(bucket, &format!("{key}/"), "", "1", &mut Vec::new())?;
        ensure!(found > 0, "Not found: {path}");
        Ok(entry)
    }

    fn download(&mut self, path: &str, to: &mut dyn Write, progress: &Progress) -> Result<u64> {
        let (bucket, key) = self.object(path)?;
        let response = self.call(Request::new("GET", &bucket, &key))?;
        let expected: Option<u64> = response
            .header("content-length")
            .and_then(|v| v.parse().ok());
        let mut body = response.into_reader();
        let mut buffer = vec![0; 64 * 1024];
        let mut total = 0;
        loop {
            ensure!(!progress.cancel.load(Ordering::Relaxed), "Canceled");
            let n = body
                .read(&mut buffer)
                .context("The download was interrupted")?;
            if n == 0 {
                break;
            }
            to.write_all(&buffer[..n])
                .context("Cannot write the local file")?;
            total += n as u64;
            progress.add(n)?;
        }
        ensure!(
            expected.is_none_or(|e| e == total),
            "The download is incomplete. Try again"
        );
        to.flush().context("Cannot write the local file")?;
        Ok(total)
    }

    fn upload(
        &mut self,
        path: &str,
        from: &mut dyn Read,
        size: u64,
        overwrite: bool,
        progress: &Progress,
    ) -> Result<u64> {
        let (bucket, key) = self.object(path)?;
        ensure!(size <= 5 * 1024 * 1024 * MIB, "S3 objects stop at 5 TiB");
        if !overwrite {
            ensure!(
                self.head(&bucket, &key)?.is_none(),
                "The file already exists"
            );
        }
        if size > self.single_max {
            self.multipart(&bucket, &key, from, size, !overwrite, progress)?;
        } else {
            let mut body = Vec::with_capacity(size as usize);
            from.take(size)
                .read_to_end(&mut body)
                .context("Cannot read the local file")?;
            ensure!(
                body.len() as u64 == size,
                "The local file became shorter during the upload"
            );
            let mut request = Request::new("PUT", &bucket, &key);
            request.body = &body;
            request.progress = Some(progress);
            self.put(request, !overwrite)?;
        }
        Ok(size)
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path);
        let (bucket, key) = split(&path);
        ensure!(
            !key.is_empty(),
            "Creating buckets is not supported. Open a bucket first"
        );
        let key = format!("{key}/");
        self.put(Request::new("PUT", bucket, &key), true)?;
        Ok(())
    }

    fn renames_folders(&self) -> bool {
        false
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let (bucket, key) = self.object(from)?;
        let (to_bucket, to_key) = self.object(to)?;
        // Copy then delete would destroy the object if both names were the same.
        ensure!(
            (&bucket, &key) != (&to_bucket, &to_key),
            "The new name is the same as the old one"
        );
        let Some((size, _)) = self.head(&bucket, &key)? else {
            bail!("S3 folders cannot be renamed. Copy the files to a new folder instead")
        };
        ensure!(
            size <= MAX_COPY,
            "Files over 5 GB cannot be renamed on S3. Download and upload it instead"
        );
        // S3 has no conditional copy: another client can create the target after this check.
        ensure!(
            self.head(&to_bucket, &to_key)?.is_none(),
            "The target name already exists"
        );
        let source = format!("/{bucket}/{}", encode(&key, true));
        let headers = [("x-amz-copy-source", source.as_str())];
        let mut request = Request::new("PUT", &to_bucket, &to_key);
        request.headers = &headers;
        let text = body_text(self.call(request)?, 64 * 1024)?;
        let mut tag = String::new();
        let root = xml(&text, |path, value| {
            if matches!(path, [a] if a == "ETag") {
                tag = value.trim().into()
            }
        })
        .context("The server did not confirm the copy, so the old file stays")?;
        if root != "CopyObjectResult" {
            return Err(api_error(200, &text).into());
        }
        // S3 sends status 200 before the copy ends. Only the tag shows that it did.
        ensure!(
            !tag.trim_matches('"').is_empty(),
            "The server did not confirm the copy, so the old file stays. The new name can hold \
             an incomplete copy"
        );
        self.call(Request::new("DELETE", &bucket, &key))
            .context("The file was copied, but the old name could not be deleted")?;
        Ok(())
    }

    fn remove(&mut self, path: &str, folder: bool) -> Result<()> {
        let (bucket, mut key) = self
            .object(path)
            .context("Deleting buckets is not supported")?;
        if folder {
            key.push('/');
            let mut children = Vec::new();
            let (found, next) = self.page(&bucket, &key, "", "2", &mut children)?;
            // The folder marker itself is listed but is not a child.
            ensure!(
                children.is_empty() && found <= 1 && next.is_empty(),
                "The folder is not empty"
            );
        }
        self.call(Request::new("DELETE", &bucket, &key))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
