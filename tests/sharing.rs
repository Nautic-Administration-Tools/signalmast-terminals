use std::{
    io::Write,
    process::{Command, Stdio},
    time::Duration,
};
/// The system can give one free port to two tests that run at the same moment.
fn free_address() -> std::net::SocketAddr {
    static GIVEN: std::sync::Mutex<Vec<std::net::SocketAddr>> = std::sync::Mutex::new(vec![]);
    let mut given = GIVEN.lock().unwrap();
    loop {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        if !given.contains(&at) {
            given.push(at);
            return at;
        }
    }
}
#[test]
fn shared_tree() {
    let path = tempfile::tempdir().unwrap();
    let addr = free_address();
    let token = "local-integration-test-credential-only";
    let url = format!("http://{addr}/sessions.json");
    let mut server = Command::new(env!("CARGO_BIN_EXE_signalmast-share"))
        .arg(path.path().join("tree.json"))
        .env("SIGNALMAST_BIND", addr.to_string())
        .env("SIGNALMAST_TOKEN", token)
        .spawn()
        .unwrap();
    let result = std::panic::catch_unwind(|| {
        for _ in 0..100 {
            if std::net::TcpStream::connect(addr).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(40))
        }
        assert_eq!(
            ureq::get(&url)
                .call()
                .unwrap_err()
                .into_response()
                .unwrap()
                .status(),
            401
        );
        let rev = ureq::get(&url)
            .set("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap()
            .header("ETag")
            .unwrap()
            .to_string();
        let cli = |args: &[&str], body: &str| {
            let mut c = Command::new(env!("CARGO_BIN_EXE_signalmast-cli"))
                .args(args)
                .env("SIGNALMAST_SOURCE", &url)
                .env("SIGNALMAST_TOKEN", token)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            c.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
            let out = c.wait_with_output().unwrap();
            assert!(out.status.success());
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
        };
        cli(
            &["put"],
            r#"{"name":"Lab/Work","kind":"Ssh","host":"server.invalid","login":"dev"}"#,
        );
        assert_eq!(
            ureq::put(&url)
                .set("Authorization", &format!("Bearer {token}"))
                .set("If-Match", &rev)
                .send_string("[]")
                .unwrap_err()
                .into_response()
                .unwrap()
                .status(),
            412
        );
        cli(&["move", "Lab", "Engineering"], "");
        assert_eq!(cli(&["get", "Engineering/Work"], "")["login"], "dev");
        cli(&["remove", "Engineering/Work"], "");
        assert_eq!(cli(&["list"], ""), serde_json::json!([]));
    });
    let _ = server.kill();
    let _ = server.wait();
    result.unwrap()
}

/// A server for `file` with its own temporary folder, stopped when the test ends.
struct Running {
    server: std::process::Child,
    url: String,
}
const TOKEN: &str = "local-integration-test-credential-only";
impl Running {
    fn start(file: &std::path::Path, temp: &std::path::Path) -> Self {
        let addr = free_address();
        let server = Command::new(env!("CARGO_BIN_EXE_signalmast-share"))
            .arg(file)
            .env("SIGNALMAST_BIND", addr.to_string())
            .env("SIGNALMAST_TOKEN", TOKEN)
            .envs(["TMP", "TEMP", "TMPDIR"].map(|name| (name, temp)))
            .spawn()
            .unwrap();
        for _ in 0..100 {
            if std::net::TcpStream::connect(addr).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(40))
        }
        let url = format!("http://{addr}/sessions.json");
        Self { server, url }
    }
    fn tag(&self) -> String {
        let request = ureq::get(&self.url).set("Authorization", &format!("Bearer {TOKEN}"));
        request.call().unwrap().header("ETag").unwrap().to_owned()
    }
    fn put(&self, tag: &str) -> ureq::Response {
        let sent = ureq::put(&self.url)
            .set("Authorization", &format!("Bearer {TOKEN}"))
            .set("If-Match", tag)
            .send_string(r#"[{"name":"New"}]"#);
        sent.unwrap_or_else(|e| e.into_response().unwrap())
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}
#[test]
fn a_locked_tree_is_not_changed() {
    use sha2::{Digest, Sha256};
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("tree.json");
    let server = Running::start(&file, folder.path());
    let tag = server.tag();
    // The lock of a desktop that is writing the same file.
    let id = file.canonicalize().unwrap().to_string_lossy().into_owned();
    let id = if cfg!(windows) { id.to_lowercase() } else { id };
    let name = format!("harbor-{:x}.lock", Sha256::digest(id.as_bytes()));
    let lock = std::fs::File::create(folder.path().join(name)).unwrap();
    lock.lock().unwrap();
    let start = std::time::Instant::now();
    let answer = server.put(&tag);
    assert_eq!(answer.status(), 503);
    assert!(answer.header("Retry-After").is_some());
    // The desktop stops waiting after 8 seconds.
    assert!(start.elapsed() < Duration::from_secs(6));
    // The tag is compared only under the lock.
    assert_eq!(server.put("\"old\"").status(), 503);
    assert_eq!(std::fs::read(&file).unwrap(), b"[]");
    drop(lock);
    assert_eq!(server.put(&tag).status(), 200);
}
#[test]
fn a_container_without_a_temporary_folder_saves() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("tree.json");
    let server = Running::start(&file, &folder.path().join("missing"));
    assert_eq!(server.put(&server.tag()).status(), 200);
    assert!(std::fs::read_to_string(&file).unwrap().contains("New"));
}

struct Client<'a>(&'a Running, String);
impl Client<'_> {
    fn call(&self, method: &str, page: &str, tag: &str, body: &str) -> (u16, String, String) {
        let url = self.0.url.replace("sessions.json", page);
        let r = ureq::request(method, &url)
            .set("Authorization", &format!("Bearer {}", self.1))
            .set("If-Match", tag);
        let r = match body {
            "" => r.call(),
            b => r.send_string(b),
        };
        let r = r.unwrap_or_else(|e| e.into_response().unwrap());
        let tag = r.header("ETag").unwrap_or_default().to_owned();
        (r.status(), tag, r.into_string().unwrap())
    }
    fn json(&self, page: &str) -> serde_json::Value {
        let (code, _, body) = self.call("GET", page, "", "");
        assert_eq!(code, 200, "{page}");
        serde_json::from_str(&body).unwrap()
    }
    fn save(&self, body: &str) -> u16 {
        let tag = self.call("GET", "sessions.json", "", "").1;
        self.call("PUT", "sessions.json", &tag, body).0
    }
    fn person(&self, change: serde_json::Value) -> (u16, String) {
        let (code, _, body) = self.call("POST", "people", "", &change.to_string());
        let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        (code, v["key"].as_str().unwrap_or_default().to_owned())
    }
}
#[test]
fn each_role_can_do_its_own_part() {
    use serde_json::json;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("tree.json");
    let server = Running::start(&file, folder.path());
    let owner = Client(&server, TOKEN.into());
    let add = |name: &str, role: &str| {
        let (code, key) = owner.person(json!({"action": "add", "name": name, "role": role}));
        assert_eq!(code, 200);
        assert!(key.len() > 60);
        Client(&server, key)
    };
    let (sam, kim, alex) = (add("Sam", "read"), add("Kim", "edit"), add("Alex", "admin"));
    // Keys are not on the disk.
    let stored = std::fs::read_to_string(folder.path().join("tree.people.json")).unwrap();
    assert!([&sam, &kim, &alex].iter().all(|c| !stored.contains(&c.1)));
    let me = sam.json("me");
    assert_eq!((&me["name"], &me["role"]), (&json!("Sam"), &json!("read")));

    let one = r#"[{"name":"Web","kind":"Ssh","host":"a"}]"#;
    assert_eq!(kim.save(one), 200);
    assert_eq!(sam.save("[]"), 403);
    assert_eq!(sam.json("sessions.json")[0]["name"], "Web");
    assert_eq!(
        kim.save(r#"[{"name":"Web","kind":"Ssh","host":"b"},{"name":"New"}]"#),
        200
    );
    for (who, page, code) in [
        (&sam, "history", 403),
        (&sam, "history/1", 403),
        (&sam, "people", 403),
        (&kim, "people", 403),
        (&kim, "history/99", 404),
        (&kim, "other", 404),
    ] {
        assert_eq!(who.call("GET", page, "", "").0, code, "{page}");
    }
    let change = json!({"action": "role", "name": "Kim", "role": "admin"});
    assert_eq!(kim.person(change).0, 403);

    let history = kim.json("history");
    let last = &history[0];
    assert_eq!(last["by"], "Kim");
    assert_eq!((&last["added"], &last["changed"]), (&json!(1), &json!(1)));
    assert_eq!(last["names"], json!(["+ New", "~ Web"]));
    // The first list, then the two saves.
    assert_eq!(history.as_array().unwrap().len(), 3);
    let id = &history[1]["id"];
    assert_eq!(kim.call("GET", &format!("history/{id}"), "", "").2, one);

    // Someone changes the file itself. The next save keeps that version as well.
    std::fs::write(&file, "[]").unwrap();
    assert_eq!(alex.save(one), 200);
    let history = alex.json("history");
    assert_eq!(
        (&history[0]["by"], &history[1]["by"]),
        (&json!("Alex"), &json!(""))
    );
    assert_eq!(history[1]["removed"], 2);

    let (code, key) = alex.person(json!({"action": "key", "name": "Kim"}));
    assert_eq!(code, 200);
    assert_eq!(kim.call("GET", "me", "", "").0, 401);
    let kim = Client(&server, key);
    assert_eq!(kim.json("me")["role"], "edit");
    assert_eq!(
        alex.person(json!({"action": "remove", "name": "Kim"})).0,
        200
    );
    assert_eq!(kim.call("GET", "sessions.json", "", "").0, 401);
    assert_eq!(
        alex.person(json!({"action": "add", "name": "sam", "role": "read"}))
            .0,
        409
    );
    assert_eq!(
        alex.person(json!({"action": "add", "name": "owner", "role": "read"}))
            .0,
        409
    );
    assert_eq!(
        alex.person(json!({"action": "add", "name": "X", "role": "king"}))
            .0,
        400
    );
}
#[test]
fn people_from_the_command_line_use_a_running_server() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("tree.json");
    let share = |args: &[&str], bind: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_signalmast-share"));
        c.args(args)
            // The names from before 0.15 still work.
            .env("HARBOR_CATALOG", &file)
            .env("HARBOR_BIND", bind)
            .env_remove("SIGNALMAST_TOKEN");
        c
    };
    let addr = free_address().to_string();
    assert!(!share(&["health"], &addr).status().unwrap().success());
    let mut server = Running {
        server: share(&[], &addr).spawn().unwrap(),
        url: format!("http://{addr}/sessions.json"),
    };
    for _ in 0..100 {
        if std::net::TcpStream::connect(&addr).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(40))
    }
    assert!(share(&["health"], &addr).status().unwrap().success());
    let out = share(&["people", "add", "Alex", "admin"], &addr)
        .output()
        .unwrap();
    assert!(out.status.success());
    let key = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    let alex = Client(&server, key.clone());
    assert_eq!(alex.json("me")["name"], "Alex");
    // Without a token of the server, one admin has to stay.
    let alone = serde_json::json!({"action": "remove", "name": "Alex"});
    assert_eq!(alex.person(alone).0, 409);
    assert_eq!(
        Client(&server, "signalmast_wrong".into())
            .call("GET", "me", "", "")
            .0,
        401
    );

    // The command line of a user, with its own settings folder.
    let own = tempfile::tempdir().unwrap();
    let cli = own.path().join("signalmast-cli.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_signalmast-cli"), &cli).unwrap();
    let run = |args: &[&str], input: &str| {
        let mut c = Command::new(&cli)
            .args(args)
            .env_remove("SIGNALMAST_TOKEN")
            .env_remove("SIGNALMAST_SOURCE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = c.wait_with_output().unwrap();
        let text = [out.stdout, out.stderr].concat();
        (out.status.success(), String::from_utf8(text).unwrap())
    };
    let url = server.url.clone();
    assert!(!run(&["shared", "join", &url], "signalmast_wrong").0);
    let (ok, text) = run(&["shared", "join", &url], &key);
    assert!(ok && text.contains("Alex"), "{text}");
    if cfg!(windows) {
        let saved = std::fs::read_to_string(own.path().join("access.json")).unwrap();
        assert!(!saved.contains(&key));
        assert!(
            run(
                &["put"],
                r#"{"name":"Web","kind":"Ssh","host":"a.invalid"}"#
            )
            .0
        );
        let (ok, text) = run(&["shared", "add", "Sam", "read"], "");
        assert!(!ok && text.contains("--key-file"), "{text}");
        let sam = own.path().join("sam.key");
        let path = sam.to_str().unwrap();
        assert!(run(&["shared", "add", "Sam", "read", "--key-file", path], "").0);
        let sam = Client(&server, std::fs::read_to_string(&sam).unwrap());
        assert_eq!(sam.json("me")["role"], "read");
        assert!(run(&["remove", "Web"], "").0);
        assert!(run(&["shared", "restore", "2"], "").0);
        assert!(run(&["get", "Web"], "").0);
        assert!(run(&["shared", "leave"], "").0);
        assert!(!own.path().join("access.json").exists());
        assert_eq!(run(&["list"], "").1.trim(), "[]");
    }
    let _ = server.server.kill();
}

#[test]
fn strangers_cannot_hold_or_crash_the_server() {
    use std::{io::Read, net::TcpStream};
    let folder = tempfile::tempdir().unwrap();
    let server = Running::start(&folder.path().join("tree.json"), folder.path());
    let host = server.url.split('/').nth(2).unwrap().to_owned();
    let raw = |text: &str| {
        let mut s = TcpStream::connect(&host).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(text.as_bytes()).unwrap();
        s
    };
    let answer = |mut s: TcpStream| {
        let mut b = [0; 12];
        s.read_exact(&mut b).unwrap();
        String::from_utf8(b.into()).unwrap()
    };
    // A body that never comes, more often than the server had workers.
    let start = std::time::Instant::now();
    for size in ["100000", "999999999999999999"].repeat(10) {
        let head = format!("PUT /sessions.json HTTP/1.1\r\nContent-Length: {size}\r\n\r\n");
        assert_eq!(answer(raw(&head)), "HTTP/1.1 401");
    }
    let _waiting: Vec<_> = (0..20).map(|_| raw("GET /sess")).collect();
    assert_eq!(answer(raw("GET /health HTTP/1.1\r\n\r\n")), "HTTP/1.1 200");
    assert!(start.elapsed() < Duration::from_secs(30));
    let auth = format!("Authorization: Bearer {TOKEN}\r\n");
    let large = format!("PUT /sessions.json HTTP/1.1\r\n{auth}Content-Length: 9000000\r\n\r\n");
    assert_eq!(answer(raw(&large)), "HTTP/1.1 413");
    // curl asks first before it sends a large body.
    let tag = server.tag();
    let ask = format!(
        "PUT /sessions.json HTTP/1.1\r\n{auth}If-Match: {tag}\r\nExpect: 100-continue\r\n\
         Content-Length: 14\r\n\r\n"
    );
    let mut s = raw(&ask);
    let mut b = [0; 25];
    s.read_exact(&mut b).unwrap();
    assert!(b.starts_with(b"HTTP/1.1 100"));
    s.write_all(br#"[{"name":"A"}]"#).unwrap();
    assert_eq!(answer(s), "HTTP/1.1 200");
}
