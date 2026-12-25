//! Starts mosh-server through OpenSSH. ssh runs in a terminal of its own, so the user can
//! answer every question in the tab. The key is taken out of the output and never shown.
use super::wire::Crypt;
use crate::protocol::{self, Kind, Profile};
use anyhow::{ensure, Context, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6, ToSocketAddrs},
    sync::{mpsc, Arc},
    thread,
    time::Duration,
};
use zeroize::Zeroizing;

const MARK: &str = "MOSH CONNECT ";
/// Printed by the script below, with the addresses that the server sees.
const PEER: &str = "MOSH SSH_CONNECTION ";
/// A narrower terminal would break the lines above.
const MIN_COLS: u16 = 80;

/// The server script. `$1` is the startup command of the user. The screen size is fixed because
/// the first state of mosh-server has the size of its terminal, and the client must know it.
const SCRIPT: &str = r#"[ -z "$SSH_CONNECTION" ] || echo "MOSH SSH_CONNECTION $SSH_CONNECTION"
PATH="$PATH:/usr/local/bin:/opt/homebrew/bin:/opt/local/bin"
command -v mosh-server >/dev/null 2>&1 || { echo "mosh-server was not found on this server. Install the mosh package there."; exit 127; }
stty rows 24 cols 80 2>/dev/null
l=en_US.UTF-8
case "$(locale -a 2>/dev/null | tr A-Z a-z)" in *en_us.utf*) ;; *c.utf*) l=C.UTF-8 ;; esac
if [ -n "$1" ]; then set -- -- "${SHELL:-/bin/sh}" -c "$1"; else set --; fi
exec mosh-server new -s -c 256 @PORT@ -l LANG=$l "$@""#;
/// Size of the first state, see [`SCRIPT`].
pub const FIRST: (u16, u16) = (24, 80);

/// One word without line breaks, quotes, backslashes or exclamation marks for `printf %b`. The
/// login shell reads the command first, and csh and fish treat these in their own way.
fn word(text: &str) -> String {
    let mut out = String::from("'");
    for c in text.chars() {
        match c {
            '\n' | '\'' | '\\' | '!' => out.push_str(&format!("\\0{:03o}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}
/// The command for the remote shell.
fn remote(p: &Profile) -> String {
    let port = p.mosh_port.trim();
    let port = match port {
        "" => String::new(),
        port => format!("-p {port}"),
    };
    let script = word(&SCRIPT.replace("@PORT@", &port));
    let startup = protocol::remote_command(p).unwrap_or_default();
    let run = r#"s=$(printf %b "$1"); set -- "$(printf %b "$2")"; eval "$s""#;
    format!("sh -c '{run}' signalmast {script} {}", word(&startup))
}

/// The ssh program and its arguments. `verbose` output names the address it connected to.
pub fn command(p: &Profile) -> Result<(String, Vec<String>)> {
    protocol::validate(p)?;
    let mut ssh = p.clone();
    ssh.kind = Kind::Ssh;
    (ssh.x11, ssh.agent, ssh.compression) = (false, false, false);
    ssh.startup.clear();
    let (program, mut args) = protocol::command(&ssh)?;
    args.splice(
        0..0,
        ["-tt", "-o", "LogLevel=VERBOSE", "-o", "ControlPath=none"].map(String::from),
    );
    args.push(remote(p));
    Ok((program, args))
}

/// What the scanner found.
pub struct Found {
    pub port: u16,
    pub crypt: Arc<Crypt>,
    /// Addresses to try, the best first.
    pub servers: Vec<SocketAddr>,
}

#[derive(Default, PartialEq)]
enum Escape {
    #[default]
    None,
    Start,
    Csi,
    Osc,
}
/// Follows the ssh output without its escape sequences.
#[derive(Default)]
pub struct Scanner {
    escape: Escape,
    text: String,
    /// Characters after the mark. They hold the key.
    secret: Option<Zeroizing<String>>,
    broken: bool,
}
impl Scanner {
    /// Append what may be shown to `show`. Returns port and key when complete.
    pub fn feed(&mut self, bytes: &[u8], show: &mut Vec<u8>) -> Option<(u16, Zeroizing<String>)> {
        for &b in bytes {
            if self.secret.is_none() {
                show.push(b);
            }
            match self.escape {
                Escape::Start => {
                    self.escape = match b {
                        b'[' => Escape::Csi,
                        b']' => Escape::Osc,
                        _ => Escape::None,
                    };
                    continue;
                }
                Escape::Csi => {
                    if (0x40..=0x7e).contains(&b) {
                        self.escape = Escape::None;
                    }
                    continue;
                }
                Escape::Osc if b != 0x1b => {
                    if b == 7 {
                        self.escape = Escape::None;
                    }
                    continue;
                }
                _ => {}
            }
            if b == 0x1b {
                self.escape = Escape::Start;
                continue;
            }
            let Some(secret) = &mut self.secret else {
                if !b.is_ascii_control() {
                    self.text.push(b as char);
                    if self.text.ends_with(MARK) {
                        // The capacity prevents copies of the key that stay in memory.
                        self.secret = Some(Zeroizing::new(String::with_capacity(64)));
                    } else if self.text.len() > 8192 {
                        let tail = self.text.split_off(self.text.floor_char_boundary_at(4096));
                        self.text = tail;
                    }
                }
                continue;
            };
            if self.broken {
                continue;
            }
            if b.is_ascii_control() || secret.len() >= 40 {
                self.broken = true;
                continue;
            }
            secret.push(b as char);
            if let Some((port, key)) = secret.split_once(' ') {
                if key.len() == 22 {
                    let key = Zeroizing::new(key.to_owned());
                    match port.parse() {
                        Ok(port) if port != 0 => return Some((port, key)),
                        _ => self.broken = true,
                    }
                }
            }
        }
        None
    }
    /// mosh-server answered with something else.
    pub fn broken(&self) -> bool {
        self.broken
    }
    /// The address ssh connected to, and the one the server sees.
    fn addresses(&self) -> (Option<Address>, Option<Address>) {
        let direct = self.text.rfind("Authenticated to ").and_then(|at| {
            let line = &self.text[at..];
            let line = &line[..line.find(" using ").unwrap_or(line.len())];
            address(line.split_once("([")?.1.split_once("]:")?.0)
        });
        let seen = self.text.rfind(PEER).and_then(|at| {
            let mut words = self.text[at + PEER.len()..].split(' ');
            address(words.nth(2)?)
        });
        (direct, seen)
    }
    pub fn servers(&self, host: &str, port: u16, ipv4_only: bool) -> Vec<SocketAddr> {
        let (direct, seen) = self.addresses();
        if let Some(a) = direct {
            return vec![a.with(port)];
        }
        // Behind a jump host ssh does not know the address. The name may resolve here, and the
        // server knows its own address. The one that answers wins.
        let named = (host, port).to_socket_addrs().into_iter().flatten();
        let mut list: Vec<SocketAddr> = named.filter(|a| !ipv4_only || a.is_ipv4()).collect();
        list.extend(seen.map(|a| a.with(port)));
        list.dedup();
        list.truncate(8);
        list
    }
}
trait Floor {
    fn floor_char_boundary_at(&self, at: usize) -> usize;
}
impl Floor for String {
    fn floor_char_boundary_at(&self, at: usize) -> usize {
        (at..self.len())
            .find(|i| self.is_char_boundary(*i))
            .unwrap_or(self.len())
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Address(IpAddr, u32);
impl Address {
    fn with(self, port: u16) -> SocketAddr {
        match self.0 {
            IpAddr::V6(ip) => SocketAddrV6::new(ip, port, 0, self.1).into(),
            ip => (ip, port).into(),
        }
    }
}
/// An IP address with an optional interface, such as fe80::1%12.
fn address(text: &str) -> Option<Address> {
    if let Some((ip, zone)) = text.split_once('%') {
        return Some(Address(
            ip.parse::<Ipv6Addr>().ok()?.into(),
            zone.parse().unwrap_or(0),
        ));
    }
    let ip: IpAddr = text.parse().ok()?;
    Some(Address(ip.to_canonical(), 0))
}

pub enum Event {
    Output(Zeroizing<Vec<u8>>),
    /// ssh ended with this exit code. Its last output may still be on the way.
    End(u32),
    /// There is no more output.
    Eof,
}

/// ssh in its own terminal.
pub struct Ssh {
    master: Option<Box<dyn MasterPty + Send>>,
    writer: Option<Box<dyn Write + Send>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    done: Option<mpsc::Receiver<()>>,
}
fn pty_size((rows, cols): (u16, u16)) -> PtySize {
    PtySize {
        rows,
        cols: cols.max(MIN_COLS),
        pixel_width: 0,
        pixel_height: 0,
    }
}
impl Ssh {
    pub fn start(
        (program, args): (String, Vec<String>),
        env: Vec<(String, String)>,
        size: (u16, u16),
        send: impl Fn(Event) -> bool + Send + Clone + 'static,
    ) -> Result<Self> {
        let pty = portable_pty::native_pty_system().openpty(pty_size(size))?;
        let mut cmd = CommandBuilder::new(&program);
        cmd.args(args);
        for (k, v) in env {
            cmd.env(k, v)
        }
        cmd.env("TERM", "xterm-256color");
        let mut reader = pty.master.try_clone_reader()?;
        let writer = pty.master.take_writer()?;
        let mut child = pty
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("Starting {program}"))?;
        drop(pty.slave);
        let killer = child.clone_killer();
        let output = send.clone();
        thread::spawn(move || {
            let mut buf = Zeroizing::new([0; 4096]);
            let mut wanted = true;
            // Closing a Windows console waits until its output has been read.
            while let Ok(n @ 1..) = reader.read(&mut buf[..]) {
                wanted = wanted && output(Event::Output(Zeroizing::new(buf[..n].to_vec())));
            }
            output(Event::Eof);
        });
        let (tx, done) = mpsc::channel();
        thread::spawn(move || {
            let code = child.wait().map_or(1, |s| s.exit_code());
            let _ = tx.send(());
            send(Event::End(code));
        });
        Ok(Self {
            master: Some(pty.master),
            writer: Some(writer),
            killer,
            done: Some(done),
        })
    }
    pub fn write(&mut self, bytes: &[u8]) {
        if let Some(writer) = &mut self.writer {
            let _ = writer.write_all(bytes).and_then(|()| writer.flush());
        }
    }
    pub fn resize(&self, size: (u16, u16)) {
        if let Some(master) = &self.master {
            let _ = master.resize(pty_size(size));
        }
    }
    /// Close the terminal of ssh. What it still holds is read first, up to [`Event::Eof`].
    pub fn close(&mut self) {
        self.writer = None;
        let master = self.master.take();
        // This can wait for the reader, which may wait for this thread.
        thread::spawn(move || drop(master));
    }
    /// Let ssh finish, because mosh-server still has to detach after it printed the key.
    pub fn detach(self) {
        thread::spawn(move || {
            if let Some(done) = &self.done {
                let _ = done.recv_timeout(Duration::from_secs(30));
            }
        });
    }
}
impl Drop for Ssh {
    fn drop(&mut self) {
        let _ = self.killer.kill();
        self.close();
    }
}

/// Why ssh ended without a server.
pub fn failure(code: u32) -> anyhow::Error {
    anyhow::anyhow!(match code {
        127 => "Mosh needs the program mosh-server on the server. Install the mosh package there, or use an SSH session.".to_owned(),
        255 => "The SSH login failed. Mosh uses SSH to start. The lines above say why.".to_owned(),
        _ => format!("mosh-server did not start, and ssh ended with code {code:#x}. Look for a reason in the lines above, or connect again."),
    })
}
pub fn found(scanner: &Scanner, p: &Profile, port: u16, key: &str) -> Result<Found> {
    let servers = scanner.servers(p.host.trim().trim_matches(['[', ']']), port, p.ipv4_only);
    ensure!(
        !servers.is_empty(),
        "The address of the server is unknown. Enter its IP address in the session."
    );
    Ok(Found {
        port,
        crypt: Arc::new(Crypt::new(key)?),
        servers,
    })
}

#[cfg(test)]
mod shells {
    use super::*;
    /// Real login shells read the command. Needs `SIGNALMAST_CYGWIN` with tcsh, fish and dash.
    #[test]
    #[ignore = "requires a Cygwin with tcsh and fish"]
    fn live_every_login_shell_starts_the_server() -> Result<()> {
        let root = std::path::PathBuf::from(std::env::var("SIGNALMAST_CYGWIN")?);
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("mosh-server"),
            "#!/bin/sh\nfor a; do printf '<%s>' \"$a\"; done\n",
        )?;
        let p = Profile {
            kind: Kind::Mosh,
            host: "web".into(),
            mosh_port: "60001:60009".into(),
            startup: r#"echo "it's" \\ $HOME ! 'done'"#.into(),
            ..Default::default()
        };
        let command = remote(&p);
        assert!(!command.contains('\n'));
        let folder = dir.path().display().to_string().replace('\\', "/");
        // Without this mark the real mosh-server would start.
        let mark = std::process::Command::new(root.join("bin/chmod.exe"))
            .args(["755", &format!("{folder}/mosh-server")])
            .status()?;
        assert!(mark.success());
        for shell in ["bash", "dash", "tcsh", "fish"] {
            let out = std::process::Command::new(root.join("bin").join(format!("{shell}.exe")))
                // The settings of fish in Cygwin put its own programs first.
                .args((shell == "fish").then_some("--no-config"))
                .args(["-c", &command])
                .env("PATH", format!("{folder};{}", root.join("bin").display()))
                .env("SHELL", "/bin/bash")
                .env("SSH_CONNECTION", "10.0.0.1 5000 10.0.0.2 22")
                .output()?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let expected = format!(
                "MOSH SSH_CONNECTION 10.0.0.1 5000 10.0.0.2 22\n<new><-s><-c><256><-p><60001:60009><-l><LANG={}><--></bin/bash><-c><{}>",
                if text.contains("en_US") { "en_US.UTF-8" } else { "C.UTF-8" },
                protocol::remote_command(&p).unwrap()
            );
            assert_eq!(
                text,
                expected,
                "{shell}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(())
    }
}
