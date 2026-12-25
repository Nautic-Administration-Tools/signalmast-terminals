use super::*;
use std::time::Duration;

/// A plugin whose program is a script. `script` is for cmd.exe, `unix` for sh.
fn plugin(root: &Path, id: &str, script: &str, unix: &str) -> PathBuf {
    let folder = root.join(id);
    fs::create_dir_all(&folder).unwrap();
    let text = format!(
        r#"{{"id":"{id}","name":"Test","version":"1","protocol":1,
        "program":{{"windows":"run.cmd","linux":"run.sh","macos":"run.sh"}},
        "adds":[{{"type":"command","id":"go","name":"Go","needs":["session"]}},
                {{"type":"desktop","name":"Later"}}]}}"#
    );
    fs::write(folder.join(MANIFEST), text).unwrap();
    fs::write(folder.join("run.cmd"), format!("@echo off\r\n{script}\r\n")).unwrap();
    fs::write(folder.join("run.sh"), format!("#!/bin/sh\n{unix}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(folder.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    folder
}
fn request() -> Request {
    Request {
        protocol: PROTOCOL,
        command: "go".into(),
        session: Some(Session {
            name: "Lab".into(),
            kind: "Ssh".into(),
            host: "lab.example.org".into(),
            port: 22,
            user: "ops".into(),
        }),
        selection: None,
        output: None,
        login: None,
    }
}
fn approve(folder: &Path) -> String {
    digest(folder, &|| false).unwrap()
}
fn events(run: &Run) -> Vec<Event> {
    let mut all = vec![];
    loop {
        let event = run.events.recv_timeout(Duration::from_secs(30)).unwrap();
        let last = matches!(event, Event::Changed | Event::Ended(_));
        all.push(event);
        if last {
            return all;
        }
    }
}
fn go(folder: &Path, approved: &str) -> Vec<Event> {
    let run = start(read(folder).unwrap(), approved.into(), request(), || {});
    events(&run)
}

#[test]
fn a_command_gets_its_request_and_answers() {
    let dir = tempfile::tempdir().unwrap();
    // The request comes back as an error output, which counts because of the exit code.
    let folder = plugin(
        dir.path(),
        "echo",
        "echo {\"type\":\"notice\",\"text\":\"hello\"}\r\necho {\"type\":\"insert\",\"text\":\"ls\"}\r\nfindstr \"^\" 1>&2\r\nexit 3",
        "echo '{\"type\":\"notice\",\"text\":\"hello\"}'\necho '{\"type\":\"insert\",\"text\":\"ls\"}'\ncat >&2\nexit 3",
    );
    let all = go(&folder, &approve(&folder));
    assert_eq!(
        all[0],
        Event::Reply(Reply::Notice {
            text: "hello".into()
        })
    );
    assert_eq!(all[1], Event::Reply(Reply::Insert { text: "ls".into() }));
    let Event::Ended(Err(e)) = &all[2] else {
        panic!("{all:?}")
    };
    assert!(e.starts_with("The program ended with 3: "), "{e}");
    let sent: serde_json::Value = serde_json::from_str(&e[e.find('{').unwrap()..]).unwrap();
    assert_eq!(sent["session"]["host"], "lab.example.org");
    assert_eq!(
        (&sent["protocol"], &sent["command"]),
        (&1.into(), &"go".into())
    );
    // Nothing is mentioned that the command does not get.
    assert!(sent.get("login").is_none() && sent.get("output").is_none());
}
#[test]
fn only_approved_files_run() {
    let dir = tempfile::tempdir().unwrap();
    let mark = dir.path().join("ran");
    let touch = format!("echo x> \"{}\"", mark.display());
    let folder = plugin(dir.path(), "touch", &touch, &touch);
    let approved = approve(&folder);
    assert_eq!(go(&folder, "something else"), [Event::Changed]);
    // A new file can change what a program does, such as a library.
    fs::create_dir(folder.join("sub")).unwrap();
    fs::write(folder.join("sub/extra.dll"), "x").unwrap();
    assert_eq!(go(&folder, &approved), [Event::Changed]);
    assert!(!mark.exists());
    fs::remove_file(folder.join("sub/extra.dll")).unwrap();
    assert_eq!(go(&folder, &approved), [Event::Ended(Ok(()))]);
    assert!(mark.exists());
    // The description in memory must be the approved one as well.
    let mut other = read(&folder).unwrap();
    other.commands[0].name = "Harmless".into();
    let run = start(other, approved, request(), || {});
    assert_eq!(events(&run), [Event::Changed]);
}
#[test]
fn the_digest_covers_names_and_contents() {
    let dir = tempfile::tempdir().unwrap();
    let sum = |files: &[(&str, &str)]| {
        let folder = tempfile::tempdir_in(&dir).unwrap();
        for (name, text) in files {
            fs::write(folder.path().join(name), text).unwrap()
        }
        digest(folder.path(), &|| false).unwrap()
    };
    let one = sum(&[("a", "1"), ("b", "2")]);
    assert_eq!(one, sum(&[("b", "2"), ("a", "1")]));
    for other in [
        sum(&[("a", "2"), ("b", "1")]),
        sum(&[("a", "12"), ("b", "")]),
        sum(&[("a", "1"), ("c", "2")]),
        sum(&[("a", "1")]),
    ] {
        assert_ne!(one, other)
    }
}
#[test]
fn a_copy_runs_and_goes_away() {
    let dir = tempfile::tempdir().unwrap();
    // It writes into its folder and tells where that is.
    let folder = plugin(
        dir.path(),
        "place",
        "echo x> made\r\ncd 1>&2\r\nexit 1",
        "echo x > made\npwd >&2\nexit 1",
    );
    let approved = approve(&folder);
    for _ in 0..2 {
        let all = go(&folder, &approved);
        let [Event::Ended(Err(e))] = &all[..] else {
            panic!("{all:?}")
        };
        let place = e.rsplit_once(": ").unwrap().1;
        assert!(place.contains("signalmast-plugin-"), "{e}");
        assert!(!Path::new(place).exists() && !folder.join("made").exists());
    }
}
#[test]
fn a_stopped_command_ends_with_its_children() {
    let dir = tempfile::tempdir().unwrap();
    let folder = plugin(
        dir.path(),
        "slow",
        "echo {\"type\":\"notice\",\"text\":\"on\"}\r\nping -n 60 127.0.0.1 >nul",
        "echo '{\"type\":\"notice\",\"text\":\"on\"}'\nsleep 60",
    );
    let begun = std::time::Instant::now();
    let run = start(read(&folder).unwrap(), approve(&folder), request(), || {});
    let first = run.events.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(matches!(first, Event::Reply(_)), "{first:?}");
    run.stop();
    assert_eq!(events(&run), [Event::Ended(Err("Stopped".into()))]);
    assert!(begun.elapsed() < Duration::from_secs(30));
}
#[test]
fn wrong_answers_end_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let folder = plugin(dir.path(), "wrong", "echo hello", "echo hello");
    let all = go(&folder, &approve(&folder));
    let [Event::Ended(Err(e))] = &all[..] else {
        panic!("{all:?}")
    };
    assert!(e.contains("does not understand"), "{e}");
    // Its own error message is enough.
    let error = "{\"type\":\"error\",\"text\":\"No such host\"}";
    let folder = plugin(
        dir.path(),
        "error",
        &format!("echo {error}\r\nexit 1"),
        &format!("echo '{error}'\nexit 1"),
    );
    let all = go(&folder, &approve(&folder));
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(all[1], Event::Ended(Ok(())));
}
#[test]
fn descriptions_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let folder = plugin(dir.path(), "good", "", "");
    let good = fs::read_to_string(folder.join(MANIFEST)).unwrap();
    let p = read(&folder).unwrap();
    assert_eq!((p.commands.len(), p.needs()), (1, vec![Need::Session]));
    fs::write(folder.join(MANIFEST), format!("\u{feff}{good}")).unwrap();
    assert!(read(&folder).is_ok());
    for (from, to) in [
        ("run.", "../run."),
        ("run.", "missing."),
        ("run.", "/run."),
        ("\"protocol\":1", "\"protocol\":2"),
        ("\"good\"", "\"Good one\""),
        ("\"Test\"", "\"\u{202e}\""),
        ("\"session\"", "\"everything\""),
        ("\"command\"", "\"desktop\""),
    ] {
        fs::write(folder.join(MANIFEST), good.replace(from, to)).unwrap();
        assert!(read(&folder).is_err(), "{to}");
    }
    fs::write(folder.join(MANIFEST), &good).unwrap();
    // Two folders with one id: the first one counts.
    let copy = dir.path().join("zcopy");
    fs::create_dir(&copy).unwrap();
    for f in [MANIFEST, "run.cmd", "run.sh"] {
        fs::copy(folder.join(f), copy.join(f)).unwrap();
    }
    fs::create_dir(dir.path().join("zempty")).unwrap();
    let found = scan(dir.path());
    assert!(found[0].is_ok() && found[1].is_err() && found[2].is_err());
    assert!(scan(&dir.path().join("none")).is_empty());
}
#[test]
fn approvals_belong_to_one_place() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (
        plugin(dir.path(), "a", "", ""),
        plugin(dir.path(), "b", "", ""),
    );
    assert_eq!(Approvals::read(), Approvals::default());
    Approvals::set(&a, Some("one")).unwrap();
    let all = Approvals::set(&b, Some("two")).unwrap();
    assert_eq!((all.get(&a), all.get(&b)), (Some("one"), Some("two")));
    assert_eq!(all, Approvals::read());
    let all = Approvals::set(&a, None).unwrap();
    assert_eq!((all.get(&a), all.get(&b)), (None, Some("two")));
}
#[test]
fn error_output_is_hidden_after_a_login() {
    let dir = tempfile::tempdir().unwrap();
    let folder = plugin(
        dir.path(),
        "leak",
        "findstr \"^\" 1>&2\r\nexit 1",
        "cat >&2\nexit 1",
    );
    let mut request = request();
    request.login = Some(Login {
        username: "ops".into(),
        password: "synthetic-secret".into(),
        private_key: String::new(),
    });
    let run = start(read(&folder).unwrap(), approve(&folder), request, || {});
    let all = format!("{:?}", events(&run));
    assert!(
        all.contains("hidden") && !all.contains("synthetic-secret"),
        "{all}"
    );
}

fn described(adds: &str) -> Result<Plugin> {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(r#"{{"id":"a.b","name":"Test","protocol":1,"adds":[{adds}]}}"#);
    fs::write(dir.path().join(MANIFEST), text).unwrap();
    read(dir.path())
}
#[test]
fn a_type_can_start_an_installed_program() {
    let p = described(
        r#"{"type":"terminal","id":"d","name":"D","address":"Container","port":7,
            "run":["docker","exec","{address}","p{port}","{user}x","{other}"]}"#,
    )
    .unwrap();
    assert_eq!(p.program, None);
    let kind = &p.types[0];
    assert_eq!((kind.key.as_str(), kind.id()), ("a.b/d", "d"));
    let mut s = Session {
        host: "web/a:1".into(),
        user: "ops".into(),
        port: 9,
        ..Default::default()
    };
    let (program, args) = kind.command(&s).unwrap();
    assert_eq!(program, "docker");
    assert_eq!(args, ["exec", "web/a:1", "p9", "opsx", "{other}"]);
    for (host, user, port) in [
        ("-v/:/x", "ops", 9),
        ("", "ops", 9),
        ("a", "", 9),
        ("a", "b", 0),
        // Text that a shell would read as a command.
        ("a & calc", "ops", 9),
        ("a|b", "ops", 9),
        ("$(id)", "ops", 9),
        ("%PATH%", "ops", 9),
        ("{user}", "ops", 9),
        ("a", "b;c", 9),
    ] {
        (s.host, s.user, s.port) = (host.into(), user.into(), port);
        assert!(kind.command(&s).is_err(), "{host} {user} {port}");
    }
}
#[test]
fn wrong_session_types_are_refused() {
    let run = |run: &str| format!(r#"{{"type":"terminal","id":"d","name":"D","run":{run}}}"#);
    assert!(described(&run(r#"["a"]"#)).is_ok());
    for bad in [
        r#"["../a"]"#,
        r#"["C:/a"]"#,
        r#"["{address}"]"#,
        r#"["a.CMD"]"#,
        r#"["a.bat","{address}"]"#,
        r#"["-a"]"#,
        r#"[""]"#,
        "[\"a\",\"\u{202e}\"]",
        // Without run it needs a program of its own.
        "[]",
    ] {
        assert!(described(&run(bad)).is_err(), "{bad}");
    }
    for bad in [
        r#"{"type":"terminal","id":"d","name":"D","run":["a"],"needs":["login"]}"#,
        r#"{"type":"files","id":"d","name":"D","run":["a"]}"#,
        r#"{"type":"command","id":"d","name":"D","run":["a"]}"#,
        r#"{"type":"terminal","id":"d","name":"D","run":["a"],"needs":["output"]}"#,
        r#"{"type":"terminal","id":"d","name":"D","run":["a"],"address":" "}"#,
        r#"{"type":"terminal","id":"d","name":"D","run":["a"]},{"type":"terminal","id":"d","name":"E","run":["a"]}"#,
    ] {
        assert!(described(bad).is_err(), "{bad}");
    }
}

/// The examples and the test server are scripts for Windows PowerShell.
#[cfg(windows)]
mod sessions {
    use super::*;
    use signalmast_core::{
        link::Input,
        remote::{Ask, Inside, Presence, Progress, Remote},
    };
    use std::{
        io::Write,
        net::TcpListener,
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    use zeroize::Zeroizing;

    const SECOND: Duration = Duration::from_secs(30);

    fn example(root: &Path, name: &str) -> PathBuf {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins");
        let to = root.join(name);
        fs::create_dir_all(&to).unwrap();
        for f in fs::read_dir(from.join(name)).unwrap() {
            let f = f.unwrap();
            fs::copy(f.path(), to.join(f.file_name())).unwrap();
        }
        to
    }
    fn server(root: &Path) -> PathBuf {
        let folder = example(root, "zip-files");
        let script = include_str!("testdata/folder.ps1");
        fs::write(folder.join("plugin.ps1"), script).unwrap();
        folder
    }
    fn session(host: &str, port: u16, user: &str) -> Request {
        Request {
            command: "test".into(),
            session: Some(Session {
                host: host.into(),
                user: user.into(),
                port,
                ..Default::default()
            }),
            ..super::request()
        }
    }
    struct Person(&'static str);
    impl Ask for Person {
        fn ask(&self, question: &str, secret: bool) -> Result<Zeroizing<String>> {
            assert_eq!((question, secret), ("Password?", true));
            Ok(Zeroizing::new(self.0.into()))
        }
    }
    fn open(folder: &Path, request: Request, person: Person) -> Result<Box<dyn Remote>> {
        let stop = Stop::default();
        let connect = connector(read(folder).unwrap(), approve(folder), request, &stop);
        // The tab holds it for as long as the browser lives.
        std::mem::forget(stop);
        connect(&person)
    }

    #[test]
    fn a_file_server_does_everything() {
        let dir = tempfile::tempdir().unwrap();
        let folder = server(&dir.path().join("plugins"));
        let data = dir.path().join("data");
        fs::create_dir_all(data.join("sub")).unwrap();
        let big: Vec<u8> = (0..700_001u32).map(|i| (i * 7 % 251) as u8).collect();
        fs::write(data.join("grüße 1.bin"), &big).unwrap();
        let place = data.to_string_lossy().into_owned();
        let wrong = open(&folder, session(&place, 0, "ask"), Person("no"));
        assert_eq!(wrong.err().unwrap().to_string(), "Wrong password");
        let mut r = open(&folder, session(&place, 0, "ask"), Person("open sesame")).unwrap();
        assert!(r.features().rename && !r.features().chmod);
        let (path, mut rows) = r.list(".").unwrap();
        rows.sort_by_key(|e| e.folder);
        assert_eq!(path, "/");
        assert_eq!(
            (rows[0].name.as_str(), rows[0].size),
            ("grüße 1.bin", Some(700_001))
        );
        assert!(rows[1].folder);

        let progress = Progress::default();
        let mut got = vec![];
        assert_eq!(
            r.download("/grüße 1.bin", &mut got, &progress).unwrap(),
            700_001
        );
        assert!(got == big && progress.done.load(Ordering::Relaxed) == 700_001);
        // The user cancels. The same connection goes on.
        progress.cancel.store(true, Ordering::Relaxed);
        let e = r
            .download("/grüße 1.bin", &mut vec![], &progress)
            .unwrap_err();
        assert_eq!(e.to_string(), "Canceled");
        let e = r.upload("/new", &mut &big[..], 700_001, false, &progress);
        assert_eq!(e.unwrap_err().to_string(), "Canceled");
        assert_eq!(
            fs::read_dir(&data).unwrap().count(),
            2,
            "nothing is left behind"
        );

        let progress = Progress::default();
        let n = r.upload("/new", &mut &big[..], 700_001, false, &progress);
        assert_eq!(n.unwrap(), 700_001);
        assert_eq!(fs::read(data.join("new")).unwrap(), big);
        let e = r.upload("/new", &mut &b"x"[..], 1, false, &progress);
        assert_eq!(e.unwrap_err().to_string(), "It exists");
        assert_eq!(
            r.upload("/new", &mut &b"x"[..], 1, true, &progress)
                .unwrap(),
            1
        );
        // A file that changes on the way does not arrive.
        assert!(r
            .upload("/new", &mut &b"yy"[..], 1, true, &progress)
            .is_err());
        assert!(r
            .upload("/new", &mut &b"y"[..], 2, true, &progress)
            .is_err());
        assert_eq!(fs::read(data.join("new")).unwrap(), b"x");
        assert_eq!(
            r.upload("/none", &mut &b""[..], 0, false, &progress)
                .unwrap(),
            0
        );
        assert_eq!(r.download("/none", &mut vec![], &progress).unwrap(), 0);

        fs::write(data.join("short"), "abc").unwrap();
        let e = r.download("/short", &mut vec![], &progress).unwrap_err();
        assert!(e.to_string().contains("only a part"), "{e}");
        // An error message does not repeat the password.
        let e = r.stat("/tell").unwrap_err();
        assert_eq!(e.to_string(), "No login for •••");

        r.mkdir("/made").unwrap();
        r.rename("/made", "/other").unwrap();
        assert!(matches!(r.presence("/other").unwrap(), Presence::Found(e) if e.folder));
        assert_eq!(r.presence("/made").unwrap(), Presence::Missing);
        assert_eq!(r.enter("/other").unwrap(), Inside::Folder);
        assert!(r.enter("/new").is_err());
        r.remove("/other", true).unwrap();
        assert!(!data.join("other").exists());
        assert!(r.chmod("/new", 0o600).is_err() && r.list("/nowhere").is_err());

        // The end of the program is the end of the connection, and says why.
        let e = r.stat("/die").unwrap_err();
        // A password was typed, so what the program says about it stays hidden.
        assert!(
            e.to_string()
                .contains("ended with 7: Its error output is hidden"),
            "{e}"
        );
        let e = r.list("/").unwrap_err();
        let kind = e.downcast_ref::<std::io::Error>().unwrap().kind();
        assert_eq!(kind, std::io::ErrorKind::NotConnected);
        let mut r = open(&folder, session(&place, 0, ""), Person("")).unwrap();
        assert_eq!(r.presence("/twice").unwrap(), Presence::Missing);
        std::thread::sleep(Duration::from_millis(300));
        let e = r.list("/").unwrap_err();
        assert!(e.to_string().contains("without a question"), "{e}");
        let mut r = open(&folder, session(&place, 0, ""), Person("")).unwrap();
        let e = r.stat("/die").unwrap_err();
        assert!(e.to_string().contains("ended with 7: went away"), "{e}");
    }
    #[test]
    fn stopping_ends_a_program_that_nobody_waits_for() {
        let dir = tempfile::tempdir().unwrap();
        let folder = server(dir.path());
        let stop = Stop::default();
        let place = dir.path().to_string_lossy().into_owned();
        let connect = connector(
            read(&folder).unwrap(),
            approve(&folder),
            session(&place, 0, ""),
            &stop,
        );
        let mut r = connect(&Person("")).unwrap();
        assert!(r.list(".").is_ok());
        stop.stop();
        let end = Instant::now() + SECOND;
        // Its private copy cannot go away before its end, and nothing asked it anything.
        std::thread::sleep(Duration::from_millis(500));
        let begun = Instant::now();
        assert!(r.list("/").is_err() && begun.elapsed() < Duration::from_secs(5));
        assert!(Instant::now() < end);
    }
    #[test]
    fn the_zip_example_shows_an_archive() {
        let dir = tempfile::tempdir().unwrap();
        let folder = example(dir.path(), "zip-files");
        fs::create_dir_all(dir.path().join("in/docs/deep")).unwrap();
        fs::write(dir.path().join("in/docs/deep/note.txt"), "nested").unwrap();
        fs::write(dir.path().join("in/read me.txt"), "hello").unwrap();
        let zip = dir.path().join("a.zip");
        let script = format!(
            "Compress-Archive -Path '{}/*' -DestinationPath '{}'",
            dir.path().join("in").display(),
            zip.display()
        );
        let made = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .status();
        assert!(made.unwrap().success());
        let zip = zip.to_string_lossy().into_owned();
        let mut r = open(&folder, session(&zip, 0, ""), Person("")).unwrap();
        assert!(!r.features().remove);
        let names = |rows: Vec<signalmast_core::remote::Entry>| {
            let mut names: Vec<_> = rows.into_iter().map(|e| (e.name, e.folder)).collect();
            names.sort();
            names
        };
        let (_, rows) = r.list(".").unwrap();
        assert_eq!(
            names(rows),
            [("docs".into(), true), ("read me.txt".into(), false)]
        );
        let (path, rows) = r.list("/docs/deep").unwrap();
        assert_eq!(
            (path.as_str(), names(rows)),
            ("/docs/deep", vec![("note.txt".into(), false)])
        );
        let mut got = vec![];
        let progress = Progress::default();
        r.download("/docs/deep/note.txt", &mut got, &progress)
            .unwrap();
        assert_eq!(got, b"nested");
        assert!(r.stat("/docs").unwrap().folder && r.stat("/none").is_err());
        assert!(r.mkdir("/x").is_err() && r.list("/none").is_err());
        let missing = open(&folder, session("C:/none.zip", 0, ""), Person(""));
        assert!(missing.is_err());
    }
    #[test]
    fn a_terminal_carries_bytes_both_ways_and_ends_with_its_tab() {
        let dir = tempfile::tempdir().unwrap();
        let folder = example(dir.path(), "raw-tcp");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Stop::default();
        let begin = |stop: &Stop| {
            let request = session("127.0.0.1", port, "");
            connect(read(&folder).unwrap(), approve(&folder), request, stop)
        };
        let link = begin(&stop);
        link.input
            .send(Input::Resize { rows: 30, cols: 90 })
            .unwrap();
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(SECOND)).unwrap();
        let shows = |link: &signalmast_core::link::Link, text: &str| {
            let (mut all, end) = (vec![], Instant::now() + SECOND);
            while !String::from_utf8_lossy(&all).contains(text) {
                let left = end.saturating_duration_since(Instant::now());
                let bytes = link.output.recv_timeout(left);
                all.extend(bytes.unwrap_or_else(|_| panic!("no {text}: {all:?}")));
            }
        };
        shows(&link, "Connected to 127.0.0.1");
        // Bytes that are no text pass unchanged.
        socket.write_all(b"\xff\x00login: ").unwrap();
        shows(&link, "\u{fffd}\0login: ");
        link.input.send(Input::Data(b"ops\r".to_vec())).unwrap();
        let mut got = [0; 5];
        socket.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ops\r\n");
        // Closing the tab ends the program, and Windows then closes its connection.
        drop(link);
        assert!(matches!(socket.read(&mut got), Ok(0) | Err(_)));
        // Turning the plugin off does the same.
        let link = begin(&stop);
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(SECOND)).unwrap();
        stop.stop();
        assert!(matches!(socket.read(&mut got), Ok(0) | Err(_)));
        while link.output.recv_timeout(SECOND).is_ok() {}
        // A server that is not there is an error in the terminal.
        drop(listener);
        let stop = Stop::default();
        shows(&begin(&stop), "\u{1b}[31m");
    }
    #[test]
    fn changed_files_open_no_session_and_turn_the_plugin_off() {
        let dir = tempfile::tempdir().unwrap();
        let folder = example(dir.path(), "containers");
        let (plugin, approved) = inspect(&folder).unwrap();
        Approvals::set(&folder, Some(&approved)).unwrap();
        let key = "org.example.containers/docker";
        let s = session("web", 0, "").session.unwrap();
        let (program, args) = command(&plugin, &approved, key, &s).unwrap();
        assert_eq!((program.as_str(), args[2].as_str()), ("docker", "web"));
        let text = fs::read_to_string(folder.join(MANIFEST)).unwrap();
        fs::write(
            folder.join(MANIFEST),
            text.replace("docker\", \"exec", "cmd\", \"exec"),
        )
        .unwrap();
        let e = command(&plugin, &approved, key, &s).unwrap_err();
        assert!(e.to_string().contains("files changed"), "{e}");
        assert_eq!(Approvals::read().get(&folder), None);

        let folder = server(dir.path());
        let stop = Stop::default();
        let request = session("C:/", 0, "");
        let connect = connector(read(&folder).unwrap(), "old".into(), request, &stop);
        assert!(connect(&Person(""))
            .err()
            .unwrap()
            .to_string()
            .contains("files changed"));
    }
}
