//! Real server programs for the ignored tests. `SIGNALMAST_CYGWIN` names the folder of a Cygwin with
//! tigervnc-server, xterm, xclock, inetutils-server, rsh-server and python39-imaging.
//! All servers listen on 127.0.0.1 only.
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// Ends the program with the test.
pub struct Program(pub Child);
impl Drop for Program {
    fn drop(&mut self) {
        // Closing the input stops the Python servers together with their children.
        drop(self.0.stdin.take());
        std::thread::sleep(Duration::from_millis(50));
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub fn root() -> PathBuf {
    PathBuf::from(std::env::var_os("SIGNALMAST_CYGWIN").expect("set SIGNALMAST_CYGWIN"))
}
/// `C:\a b` becomes `/cygdrive/c/a b`.
pub fn path(p: &Path) -> String {
    let p = p.to_str().unwrap().replace('\\', "/");
    format!("/cygdrive/{}{}", p[..1].to_lowercase(), &p[2..])
}
pub fn lab(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/lab")
        .join(name)
}
pub fn program(name: &str) -> Command {
    let root = root();
    let mut c = Command::new(root.join("bin").join(format!("{name}.exe")));
    c.env("PATH", format!(r"{0}\bin;{0}\usr\sbin", root.display()))
        .env("HOME", "/tmp")
        .env("SHELL", "/bin/bash")
        .env("LANG", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}
/// Start a server that prints its port on the first line.
pub fn listening(mut c: Command) -> (Program, BufReader<std::process::ChildStdout>, String) {
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    (Program(child), out, line)
}
/// Hand every connection to a server that normally runs from inetd.
pub fn inetd(args: &[&str]) -> (Program, u16) {
    let mut c = program("python3.9");
    c.arg(path(&lab("inetd.py"))).args(args);
    let (child, _, port) = listening(c);
    (child, port.trim().parse().expect("inetd.py did not start"))
}

/// Text of a session until it contains `needle`. Starting programs takes seconds in Cygwin.
pub fn shown(link: &crate::link::Link, needle: &str) -> String {
    let mut text = String::new();
    let end = Instant::now() + Duration::from_secs(30);
    while !text.contains(needle) {
        match link
            .output
            .recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            Ok(b) => text.push_str(&String::from_utf8_lossy(&b)),
            Err(e) => panic!("{e}: waiting for {needle:?}, got {text:?}"),
        }
    }
    println!("{text}");
    text
}
pub fn send(link: &crate::link::Link, text: &str) {
    link.input
        .send(crate::link::Input::Data(text.into()))
        .unwrap();
}
/// Checks an interactive shell: size, a new size, Ctrl+C, 8 bit text and the end.
pub fn shell(link: &crate::link::Link) {
    // The answer differs from the echo of the command.
    send(link, "stty size | tr ' ' 'x'\r");
    shown(link, "30x100");
    link.input
        .send(crate::link::Input::Resize { rows: 41, cols: 97 })
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    send(link, "stty size | tr ' ' 'x'\r");
    shown(link, "41x97");
    send(link, "echo T=$TERM\r");
    shown(link, "T=xterm-256color");
    send(link, "printf 'n\\303\\251\\377\\377|%s\\n' $((40+2))\r");
    shown(link, "n\u{e9}\u{fffd}\u{fffd}|42");
    // Ctrl+C reaches the program, and the text after it arrives complete.
    send(link, "sleep 60\r");
    std::thread::sleep(Duration::from_millis(1000));
    let start = Instant::now();
    send(link, "\x03");
    std::thread::sleep(Duration::from_millis(500));
    send(link, "echo after-$((1+1))\r");
    shown(link, "after-2");
    assert!(start.elapsed() < Duration::from_secs(20));
    // A long output, to see that nothing is lost.
    send(link, "seq 1 3000 | tail -n +1; echo end-$((3+4))\r");
    let text = shown(link, "end-7");
    for n in [1, 999, 1500, 2999, 3000] {
        assert!(
            text.split(['\r', '\n']).any(|line| line == n.to_string()),
            "line {n}"
        );
    }
    send(link, "exit\r");
    shown(link, "Connection closed by remote host.");
}
