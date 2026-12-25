use super::{keys, listen, password, ports, wol, Tool, Toolbox};
use eframe::egui;
use egui_kittest::{kittest::Queryable, Harness};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket},
    thread,
    time::{Duration, Instant},
};

#[test]
fn port_lists_are_parsed_and_bounded() {
    assert_eq!(
        ports::parse_ports(" 443, 22,80-82,81,").unwrap(),
        [22, 80, 81, 82, 443]
    );
    assert_eq!(ports::parse_ports("1-4096").unwrap().len(), 4096);
    for bad in [
        "",
        "0",
        "65536",
        "80-79",
        "a",
        "1-",
        "-5",
        "1-4097",
        "1-4096,5000",
        "1-65535",
    ] {
        assert!(ports::parse_ports(bad).is_err(), "{bad}");
    }
}

#[test]
fn only_one_plain_host_is_accepted() {
    for good in ["localhost", "db-1.example.org", "::1", "[fe80::1]"] {
        assert!(super::job::host(good).is_ok(), "{good}");
    }
    for bad in ["", "-t", "a b", "a,b", "10.0.0.0/24", "host:22", "a;b"] {
        assert!(super::job::host(bad).is_err(), "{bad}");
        assert!(super::ping::args(bad, false).is_err(), "{bad}");
    }
}

#[test]
fn port_check_finds_a_local_listener() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let open = listener.local_addr().unwrap().port();
    let mut check = ports::PortCheck {
        host: "localhost".into(),
        ports: format!("{open},1"),
        timeout_ms: 500,
        ..Default::default()
    };
    check.start(&egui::Context::default());
    let started = Instant::now();
    while check.running() && started.elapsed() < Duration::from_secs(8) {
        thread::sleep(Duration::from_millis(10));
        check.poll();
    }
    assert!(!check.running());
    assert_eq!(check.open, [open]);
}

#[test]
fn mac_addresses_and_magic_packet() {
    let mac = [0, 0x11, 0x22, 0xaa, 0xbb, 0xcc];
    for text in [
        "00:11:22:aa:bb:cc",
        "00-11-22-AA-BB-CC",
        "0011.22aa.bbcc",
        " 001122AABBCC ",
    ] {
        assert_eq!(wol::parse_mac(text).unwrap(), mac, "{text}");
    }
    for bad in [
        "",
        "00:11:22:aa:bb",
        "00:11:22:aa:bb:cg",
        "00:11-22:aa:bb:cc",
        "0:11:22:aa:bb:cc",
        "0011\u{e9}2aabbcc",
    ] {
        assert!(wol::parse_mac(bad).is_err(), "{bad}");
    }
    let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    wol::send(
        mac,
        Ipv4Addr::LOCALHOST,
        receiver.local_addr().unwrap().port(),
    )
    .unwrap();
    let mut got = [0; 200];
    let n = receiver.recv(&mut got).unwrap();
    assert_eq!(n, 102);
    assert_eq!(got[..6], [255; 6]);
    assert!(got[6..n].chunks(6).all(|c| c == mac));
}

#[test]
fn generated_passwords_keep_their_rules() {
    let mut seen = std::collections::HashSet::new();
    for _ in 0..200 {
        let p = password::generate(8, [true; 4], true).unwrap();
        assert_eq!(p.len(), 8);
        assert!(p.chars().any(|c| c.is_ascii_lowercase()));
        assert!(p.chars().any(|c| c.is_ascii_uppercase()));
        assert!(p.chars().any(|c| c.is_ascii_digit()));
        assert!(p.chars().any(|c| c.is_ascii_punctuation()));
        assert!(!p.contains(['I', 'l', '1', 'O', '0', 'o', '|']));
        seen.insert(p.to_string());
    }
    assert_eq!(seen.len(), 200);
    // Every digit shows up, so the alphabet is not truncated by the rejection step.
    let digits = password::generate(128, [false, false, true, false], false).unwrap();
    assert!(digits.chars().all(|c| c.is_ascii_digit()));
    assert!(('0'..='9').all(|d| digits.contains(d)));
    assert!(password::generate(7, [true; 4], false).is_err());
    assert!(password::generate(20, [false; 4], false).is_err());
}

#[test]
fn proc_net_listeners_are_parsed() {
    let text = "  sl  local_address rem_address st tx rx tr when retr uid timeout inode\n\
        0: 0100007F:1F90 00000000:0000 0A 0:0 00:0 0 1000 0 4242 1\n\
        1: 0100007F:1F91 0100007F:0050 01 0:0 00:0 0 1000 0 4243 1\n\
        2: 00000000000000000000000001000000:0016 0:0 0A 0:0 00:0 0 0 0 7 1\n\
        junk\n";
    assert_eq!(
        listen::parse_proc(text),
        [
            ("127.0.0.1".parse().unwrap(), 8080, 4242),
            ("::1".parse().unwrap(), 22, 7),
        ]
    );
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn own_listener_is_listed_with_its_process() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let found = listen::listeners()
        .unwrap()
        .into_iter()
        .find(|l| l.port == port)
        .unwrap();
    assert_eq!(found.pid, std::process::id());
    assert!(found.address.is_loopback());
    assert!(!found.process.is_empty());
}

#[test]
fn askpass_channel_answers_only_passphrase_questions_with_the_token() {
    let channel = crate::askpass::Channel::open().unwrap();
    let value = channel.value().unwrap();
    let (port, token) = value.split_once('/').unwrap();
    let port: u16 = port.parse().unwrap();
    let ask = |token: String, question: &'static str| {
        let client = thread::spawn(move || {
            let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            socket.write_all(token.as_bytes()).unwrap();
            socket.write_all(question.as_bytes()).unwrap();
            socket.shutdown(std::net::Shutdown::Write).unwrap();
            let mut reply = String::new();
            let _ = socket.read_to_string(&mut reply);
            reply
        });
        while !client.is_finished() {
            keys::answer(&channel, "correct horse");
            thread::sleep(Duration::from_millis(5));
        }
        client.join().unwrap()
    };
    assert_eq!(
        ask(token.into(), "Enter same passphrase again: "),
        "correct horse\n"
    );
    assert_eq!(ask(token.into(), "Password:"), "");
    assert_eq!(ask("0".repeat(64), "Enter passphrase: "), "");
}

#[cfg(windows)]
#[test]
fn key_generation_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let none = std::path::Path::new("unused");
    let path = keys::generate(dir, "lab", keys::KeyType::Ed25519, "lab key", "", none).unwrap();
    let private = std::fs::read(&path).unwrap();
    assert!(keys::generate(dir, "lab", keys::KeyType::Ed25519, "", "", none).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), private);
    std::fs::write(dir.join("orphan.pub"), "keep").unwrap();
    assert!(keys::generate(dir, "orphan", keys::KeyType::Ed25519, "", "", none).is_err());
    assert_eq!(std::fs::read(dir.join("orphan.pub")).unwrap(), b"keep");
    assert!(keys::generate(dir, "../up", keys::KeyType::Ed25519, "", "", none).is_err());
    std::fs::remove_file(dir.join("orphan.pub")).unwrap();
    let listed = keys::list(dir).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].fingerprint.contains("SHA256:"));
    assert!(listed[0].fingerprint.contains("lab key"));
    assert!(keys::read_public(&listed[0].path)
        .unwrap()
        .starts_with("ssh-ed25519 "));
    assert!(keys::read_public(&path).is_err());
}

#[test]
fn window_switches_tools_and_closing_forgets_state() {
    // An empty temp folder keeps the key tool away from the real ~/.ssh.
    let dir = tempfile::tempdir().unwrap();
    let mut toolbox = Toolbox {
        open: true,
        ..Default::default()
    };
    toolbox.keys.dir = Some(dir.path().into());
    let mut h = Harness::builder().with_size([900., 600.]).build_state(
        |ctx, t: &mut Toolbox| {
            // Fonts count from the next frame.
            if ctx.cumulative_pass_nr() == 0 {
                return signalmast_core::testing::fonts(ctx);
            }
            if t.open {
                t.show(ctx)
            }
        },
        toolbox,
    );
    h.run();
    assert!(h.query_by_label("Check ports").is_some());
    h.get_by_label("Check ports").click();
    h.run();
    assert!(h
        .query_by_label("Enter one host name or IP address, without a port")
        .is_some());
    h.get_by_label("Password generator").click();
    h.run();
    h.get_by_label("Generate").click();
    h.run();
    assert!(h.query_by_label("Copy password").is_some());
    h.get_by_label("Wake on LAN").click();
    h.run();
    assert!(h.query_by_label("Send wake packet").is_some());
    h.get_by_label("Name lookup").click();
    h.run();
    assert!(h.query_by_label("Look up").is_some());
    h.get_by_label("Ping").click();
    h.run();
    assert!(h.state().tool == Tool::Ping);
    h.get_by_label("SSH keys").click();
    // The worker repaints when done, so wait for it instead of a fixed number of frames.
    let started = Instant::now();
    while h.query_by_label("No keys yet. Create one below.").is_none() {
        assert!(started.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(10));
        h.step();
    }
    h.state_mut().close();
    h.state_mut().open = false;
    h.run();
    assert!(h.query_by_label("SSH keys").is_none());
}
