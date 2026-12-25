//! OpenSSH process, askpass helper and readable connection errors.
use super::{
    client::{Conn, Sftp},
    names,
    worker::{Context as Link, Lanes, Question, Reply, Update},
};
use crate::{
    askpass::{yes_no, Channel, Expected},
    protocol::{command, Kind, Profile},
    remote::Login,
};
use anyhow::{bail, Context, Result};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::Duration,
};

const LIMIT: Duration = Duration::from_secs(45);
/// The program and arguments that open the SFTP subsystem.
pub fn subsystem(p: &Profile) -> Result<(String, Vec<String>)> {
    let mut profile = p.clone();
    profile.kind = Kind::Ssh;
    profile.x11 = false;
    // A startup command would replace the SFTP subsystem.
    profile.startup.clear();
    profile.agent = false;
    if profile.connect_timeout == 0 {
        profile.connect_timeout = 20
    }
    if profile.keepalive == 0 {
        profile.keepalive = 15
    }
    let (program, mut args) = command(&profile)?;
    args.splice(
        0..0,
        ["-T", "-s", "-o", "StrictHostKeyChecking=ask"].map(String::from),
    );
    args.push("sftp".into());
    Ok((program, args))
}
pub fn connect(
    (program, args): (String, Vec<String>),
    login: Login,
    expected: Expected,
    link: &Link,
) -> Result<Lanes> {
    let channel = Channel::open()?;
    let mut password = login.get().1;
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .args(args)
        .envs(channel.env()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not start OpenSSH. Install the OpenSSH client and try again")?;
    let (reader, writer, errors) = (child.stdout.take(), child.stdin.take(), child.stderr.take());
    let child = Mutex::new(child);
    // Questions only come before the login completes.
    let done = Arc::new(AtomicBool::new(false));
    let ended = done.clone();
    let ready = done.clone();
    let stop = Arc::new(move || {
        ended.store(true, Ordering::Relaxed);
        let mut child = child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    });
    let kill = stop.clone();
    link.life.on_end(move || kill());
    let (Some(reader), Some(writer), Some(errors)) = (reader, writer, errors) else {
        bail!("Could not start OpenSSH")
    };
    let conn = Conn::start(reader, writer, LIMIT, move || stop());

    let log = Arc::new(Mutex::new(VecDeque::new()));
    let lines = log.clone();
    let out = link.out.clone();
    let (closed, drained) = mpsc::channel::<()>();
    thread::spawn(move || {
        let _closed = closed;
        each_line(errors, |line| {
            let mut log = lines.lock().unwrap_or_else(|e| e.into_inner());
            if log.len() == 40 {
                log.pop_front();
            }
            log.push_back(line.clone());
            out.send(Update::Log(line));
        })
    });

    let out = link.out.clone();
    let holder = Arc::downgrade(&conn);
    let typed = login.clone();
    thread::spawn(move || {
        while !done.load(Ordering::Relaxed) {
            let Some((prompt, mut socket)) = channel.next() else {
                thread::sleep(Duration::from_millis(60));
                continue;
            };
            let Some(hold) = holder.upgrade().map(|c| c.hold()) else {
                break;
            };
            let own = expected.accepts(&prompt);
            if !password.is_empty() && own {
                let _ = writeln!(socket, "{}", password.as_str());
                password = Default::default();
                continue;
            }
            let secret = !yes_no(&prompt);
            let reply = Reply::Socket(socket, hold);
            if !out.send(Update::Ask(Question {
                prompt,
                secret,
                reply,
                // Codes and passwords of jump hosts are never kept.
                keep: own.then(|| typed.clone()),
            })) {
                break;
            }
        }
    });
    let first = Sftp::handshake(conn.clone()).map_err(|e| {
        // OpenSSH explains the failure on stderr, which may arrive after stdout closes.
        let _ = drained.recv_timeout(Duration::from_millis(500));
        let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
        anyhow::anyhow!(explain(log.make_contiguous(), &format!("{e:#}")))
    })?;
    ready.store(true, Ordering::Relaxed);
    login.prove();
    let second = Sftp::share(&conn);
    Ok(Lanes {
        browse: Box::new(first),
        transfer: Some(Box::new(second)),
        helpers: Sftp::helpers(&conn),
        health: Some(Box::new(move || conn.dead())),
    })
}
// Banners come from the server. Bound the length of each line.
fn each_line(mut from: impl Read, mut emit: impl FnMut(String)) {
    let mut line = Vec::new();
    let mut buffer = [0; 4096];
    let mut flush = |line: &mut Vec<u8>| {
        let text = String::from_utf8_lossy(line).trim().to_owned();
        line.clear();
        if !text.is_empty() {
            emit(names::shown(&text))
        }
    };
    while let Ok(n) = from.read(&mut buffer) {
        if n == 0 {
            break;
        }
        for &b in &buffer[..n] {
            if b == b'\n' {
                flush(&mut line)
            } else if line.len() < 1000 {
                line.push(b)
            }
        }
    }
    flush(&mut line)
}
/// Say what failed and what to do next, followed by the original line.
fn explain(log: &[String], fallback: &str) -> String {
    let hints = [
        ("REMOTE HOST IDENTIFICATION HAS CHANGED", "The server's identity key changed since your last visit. This can be a reinstalled server or an attack. Ask the administrator. If the change is expected, remove the old key with: ssh-keygen -R <host>"),
        ("Host key verification failed", "The server was not trusted, so nothing was sent"),
        ("Permission denied", "The server rejected the login. Check the user name, password and key"),
        ("Too many authentication failures", "The server rejected too many keys. Set an identity file and turn on Use only this identity"),
        ("Could not resolve hostname", "The host name was not found. Check the spelling and your network or VPN"),
        ("Connection refused", "The server refused the connection. Check the port and whether SSH is running"),
        ("timed out", "The server did not answer. Check the address, your network or VPN"),
        ("subsystem request failed", "The server does not offer SFTP. Ask the administrator to turn on the sftp subsystem"),
        ("Connection reset", "The server closed the connection"),
        ("UNPROTECTED PRIVATE KEY", "OpenSSH ignored the key because other users can read it. Restrict the permissions of the key file"),
    ];
    for (needle, hint) in hints {
        if let Some(line) = log.iter().rev().find(|l| l.contains(needle)) {
            let line = line.trim_matches(['@', ' ']);
            return format!("{hint}. OpenSSH: {line}");
        }
    }
    match log.last() {
        Some(line) => format!("{fallback}. OpenSSH: {line}"),
        None => fallback.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explains_openssh_failures() {
        let log = |s: &str| vec!["banner".to_string(), s.to_string()];
        let text = explain(&log("alex@host: Permission denied (publickey)."), "closed");
        assert!(text.starts_with("The server rejected the login"));
        assert!(text.ends_with("(publickey)."));
        assert!(explain(&log("odd"), "closed").contains("closed. OpenSSH: odd"));
        assert_eq!(explain(&[], "closed"), "closed");
        let mut lines = Vec::new();
        let long = "x".repeat(9000);
        each_line(format!("one\r\n\n{long}\ntail").as_bytes(), |l| {
            lines.push(l)
        });
        assert_eq!(lines.len(), 3);
        assert_eq!((lines[0].as_str(), lines[1].len()), ("one", 1000));
    }
    #[test]
    fn subsystem_arguments_keep_the_destination_last() -> Result<()> {
        let p = Profile {
            kind: Kind::Sftp,
            host: "example.invalid".into(),
            user: "alex".into(),
            port: 2222,
            ..Default::default()
        };
        let (_, args) = subsystem(&p)?;
        assert_eq!(&args[args.len() - 2..], ["alex@example.invalid", "sftp"]);
        assert!(args.windows(2).any(|a| a == ["-p", "2222"]));
        assert!(args.iter().any(|a| a == "ServerAliveInterval=15"));
        Ok(())
    }
    #[test]
    fn a_failing_client_process_ends_with_its_own_message() {
        let (tx, rx) = mpsc::channel();
        let link = Link {
            out: super::super::worker::Out {
                tx,
                ctx: Default::default(),
                generation: 1,
            },
            life: Default::default(),
        };
        let text = "echo alex@host: Permission denied 1>&2";
        let program = if cfg!(windows) {
            ("cmd.exe", ["/D", "/C", text])
        } else {
            ("/bin/sh", ["-e", "-c", text])
        };
        let program = (program.0.into(), program.1.map(String::from).to_vec());
        let expected = Expected::new(&Profile::default(), "", &[]);
        let e = connect(program, Default::default(), expected, &link).err();
        let e = e.expect("no server").to_string();
        assert!(e.starts_with("The server rejected the login"), "{e}");
        let logged = rx.try_iter().any(|(_, u)| matches!(u, Update::Log(_)));
        assert!(logged);
        // Ending a connection that is already gone must not hang.
        link.life.end();
    }
}
