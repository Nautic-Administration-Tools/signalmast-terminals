//! Answers the questions of OpenSSH through this program, without secrets in arguments or files.
use crate::protocol::Profile;
use anyhow::{ensure, Context, Result};
use std::{
    env,
    io::{BufRead, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub const ASK: &str = "SIGNALMAST_SFTP_ASKPASS";
/// Set when OpenSSH runs in a terminal, where the helper can pass a question on to the user.
const ASK_TERMINAL: &str = "SIGNALMAST_ASK_TERMINAL";
/// OpenSSH starts this program for each question.
pub fn program() -> Result<String> {
    // A test executable cannot answer, so the live tests name a built one.
    #[cfg(any(test, feature = "testing"))]
    if let Some(path) = crate::testing::var("SIGNALMAST_TEST_ASKPASS") {
        return Ok(path);
    }
    Ok(env::current_exe()?.display().to_string())
}
/// Time for a helper to send its question.
const ANSWER: Duration = Duration::from_secs(2);
/// Reading the OpenSSH settings takes a moment, or much longer on a busy computer. Giving up
/// early asks the user for a password that is saved. Servers wait two minutes for a login.
const SETTINGS: Duration = Duration::from_secs(90);

// OpenSSH invokes this executable separately for each question. Only the child
// inherits the capability. Never send replies on the command line or to logs.
pub fn askpass() {
    let Ok(value) = env::var(ASK) else { return };
    let question = env::args().nth(1).unwrap_or_default();
    let answer = (|| -> Result<Zeroizing<Vec<u8>>> {
        let (port, token) = value.split_once('/').context("Missing channel")?;
        let mut sock = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port.parse::<u16>()?))?;
        sock.write_all(token.as_bytes())?;
        sock.write_all(question.as_bytes())?;
        sock.shutdown(std::net::Shutdown::Write)?;
        let mut reply = Zeroizing::new(Vec::new());
        sock.take(8192).read_to_end(&mut reply)?;
        ensure!(reply.ends_with(b"\n"), "Canceled");
        Ok(reply)
    })();
    // The vault only answers for its own server. Host keys, codes and a second try go to the user.
    let answer = match answer {
        Err(_) if env::var_os(ASK_TERMINAL).is_some() => ask_in_terminal(&question),
        other => other,
    };
    let sent = answer.and_then(|reply| {
        std::io::stdout().write_all(&reply)?;
        Ok(std::io::stdout().flush()?)
    });
    std::process::exit(if sent.is_ok() { 0 } else { 1 })
}
/// Ask in the terminal OpenSSH runs in. Standard input and output belong to OpenSSH here.
fn ask_in_terminal(question: &str) -> Result<Zeroizing<Vec<u8>>> {
    #[cfg(windows)]
    let (input, output) = {
        use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        // The desktop program starts without a console. This fails when there already is one.
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
        ("CONIN$", "CONOUT$")
    };
    #[cfg(not(windows))]
    let (input, output) = ("/dev/tty", "/dev/tty");
    if !yes_no(question) {
        let secret = Zeroizing::new(rpassword::prompt_password(question)?);
        return Ok(Zeroizing::new(
            format!("{}\n", secret.as_str()).into_bytes(),
        ));
    }
    let open = |path| {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).open(path)
    };
    let mut screen = open(output)?;
    write!(screen, "{} ", question.trim_end())?;
    screen.flush()?;
    let mut line = String::new();
    std::io::BufReader::new(open(input)?.take(1024)).read_line(&mut line)?;
    ensure!(!line.trim().is_empty(), "Canceled");
    Ok(Zeroizing::new(format!("{}\n", line.trim()).into_bytes()))
}

/// A loopback listener and the capability that authorizes one askpass child.
pub struct Channel {
    listener: TcpListener,
    token: Zeroizing<String>,
}
impl Channel {
    pub fn open() -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let mut key = [0; 32];
        getrandom::fill(&mut key).map_err(|e| anyhow::anyhow!("{e}"))?;
        let token = Zeroizing::new(key.iter().map(|b| format!("{b:02x}")).collect());
        Ok(Self { listener, token })
    }
    /// What the helper finds in the variable `ASK`.
    pub fn value(&self) -> Result<String> {
        let port = self.listener.local_addr()?.port();
        Ok(format!("{port}/{}", self.token.as_str()))
    }
    pub fn env(&self) -> Result<Vec<(String, String)>> {
        Ok(vec![
            ("SSH_ASKPASS".into(), program()?),
            ("SSH_ASKPASS_REQUIRE".into(), "force".into()),
            ("DISPLAY".into(), env::var("DISPLAY").unwrap_or(":0".into())),
            (ASK.into(), self.value()?),
        ])
    }
    /// The next question of a program that knows the token.
    pub fn next(&self) -> Option<(String, TcpStream)> {
        self.accept(16384)?.ok()
    }
    /// Waits for the next caller, on a thread that has nothing else to do.
    pub fn wait(&self, limit: u64) -> Result<(String, TcpStream)> {
        self.listener.set_nonblocking(false)?;
        prompt(self.listener.accept()?.0, &self.token, limit, ANSWER)
    }
    /// Empty when nobody is waiting, an error when the caller may not ask.
    pub fn accept(&self, limit: u64) -> Option<Result<(String, TcpStream)>> {
        let (socket, _) = self.listener.accept().ok()?;
        Some(prompt(socket, &self.token, limit, ANSWER))
    }
}
/// Reads until one moment for the whole question. A time limit per read would let any local
/// program hold up the login by sending a byte now and then.
struct Until<'a>(&'a TcpStream, Instant);
impl Read for Until<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.1.saturating_duration_since(Instant::now());
        // Whole milliseconds, so that the last wait is not an endless poll of zero.
        if left.as_millis() == 0 || !crate::net::ready(self.0, false, left) {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.0.read(buf)
    }
}
fn prompt(
    socket: TcpStream,
    token: &str,
    limit: u64,
    time: Duration,
) -> Result<(String, TcpStream)> {
    // Windows sockets inherit the listener's nonblocking mode.
    socket.set_nonblocking(false)?;
    let mut from = Until(&socket, Instant::now() + time);
    let mut tag = [0; 64];
    from.read_exact(&mut tag)?;
    ensure!(
        bool::from(subtle::ConstantTimeEq::ct_eq(&tag[..], token.as_bytes())),
        "Invalid channel"
    );
    let mut prompt = String::new();
    from.take(limit).read_to_string(&mut prompt)?;
    Ok((prompt, socket))
}

/// The environment that lets OpenSSH ask for the password of this profile only.
pub fn password_env_for(
    p: &Profile,
    program: &str,
    args: &[String],
    password: Zeroizing<String>,
) -> Result<Vec<(String, String)>> {
    let expected = Expected::new(p, program, args);
    answer_env(password, move |q| expected.accepts(q))
}
fn answer_env(
    password: Zeroizing<String>,
    accepts: impl Fn(&str) -> bool + Send + 'static,
) -> Result<Vec<(String, String)>> {
    if password.is_empty() {
        return Ok(vec![]);
    }
    let channel = Channel::open()?;
    let mut vars = channel.env()?;
    vars.push((ASK_TERMINAL.into(), "1".into()));
    thread::spawn(move || {
        // Servers usually end a login after two minutes.
        let end = Instant::now() + Duration::from_secs(120);
        while Instant::now() < end {
            if let Some((question, mut socket)) = channel.next() {
                if accepts(&question) {
                    let _ = writeln!(socket, "{}", password.as_str());
                    break;
                }
            }
            thread::sleep(Duration::from_millis(50))
        }
    });
    Ok(vars)
}
fn password_prompt(q: &str, key_prompt: bool) -> bool {
    let text = q.trim().to_ascii_lowercase();
    if key_prompt {
        text.starts_with("enter passphrase for key ")
    } else {
        text.ends_with("password:")
    }
}

/// Decides which question may receive the password of a profile. Jump hosts in the user's
/// OpenSSH configuration ask through the same helper and must not get it.
#[derive(Clone)]
pub struct Expected {
    host: String,
    key_prompt: bool,
    program: String,
    args: Vec<String>,
}
impl Expected {
    pub fn new(p: &Profile, program: &str, args: &[String]) -> Self {
        Self {
            host: p.host.trim().trim_matches(['[', ']']).into(),
            key_prompt: !p.identity.trim().is_empty(),
            program: program.into(),
            args: args.into(),
        }
    }
    pub fn accepts(&self, q: &str) -> bool {
        password_prompt(q, self.key_prompt)
            && (self.key_prompt
                || from_destination(q, &self.host, || resolved(&self.program, &self.args)))
    }
}
/// `config` returns the output of `ssh -G`. It is only read when the prompt does not name `host`.
fn from_destination(q: &str, host: &str, config: impl FnOnce() -> Option<String>) -> bool {
    let named = prompt_host(q);
    // OpenSSH cuts long host names in its prompts.
    let same = |h: &str| {
        named.is_some_and(|n| n.eq_ignore_ascii_case(h.get(..n.len().max(128)).unwrap_or(h)))
    };
    if same(host) {
        return true;
    }
    let Some(config) = config() else { return false };
    let value = |key: &str| {
        config.lines().find_map(|l| {
            let (k, v) = l.trim().split_once(' ')?;
            (k == key && v != "none").then_some(v)
        })
    };
    match named {
        Some(_) => value("hostkeyalias")
            .or(value("hostname"))
            .is_some_and(same),
        // Older clients show the bare text of the server. Any host on the way can send that.
        None => value("proxyjump").or(value("proxycommand")).is_none(),
    }
}
/// The host in `user@host's password:` or `(user@host) text from the server`.
fn prompt_host(q: &str) -> Option<&str> {
    let q = q.trim();
    let login = match q.strip_prefix('(') {
        Some(rest) => rest.split_once(") ")?.0,
        None => q.strip_suffix("'s password:")?,
    };
    Some(login.rsplit_once('@')?.1)
}
/// The settings OpenSSH uses for these arguments. This does not connect.
fn resolved(program: &str, args: &[String]) -> Option<String> {
    let stem = std::path::Path::new(program).file_stem()?;
    if !stem.eq_ignore_ascii_case("ssh") {
        return None;
    }
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .arg("-G")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        let read = out.take(1 << 20).read_to_string(&mut text);
        let _ = tx.send(read.ok().map(|_| text));
    });
    let text = rx.recv_timeout(SETTINGS).ok().flatten();
    let _ = child.kill();
    let _ = child.wait();
    text.filter(|t| !t.is_empty())
}

pub fn yes_no(prompt: &str) -> bool {
    prompt.to_ascii_lowercase().contains("yes/no") || prompt.contains("type 'yes'")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Kind;
    use anyhow::bail;
    #[test]
    fn separates_password_and_key_prompts() {
        assert!(!password_prompt("user@host's password:", true));
        assert!(password_prompt("user@host's password:", false));
        assert!(password_prompt("Enter passphrase for key 'file':", true));
        assert!(!password_prompt("Enter passphrase for key 'file':", false));
    }
    #[test]
    fn a_jump_host_never_gets_the_password_of_the_destination() {
        let config = "hostname 10.0.0.5\nproxyjump bastion\n";
        let ok = |q: &str| from_destination(q, "Web", || Some(config.into()));
        assert!(ok("me@web's password: "));
        assert!(ok("(me@web) Password: "));
        // An alias shows the host name it stands for.
        assert!(ok("me@10.0.0.5's password: "));
        assert!(ok("(me@corp@10.0.0.5) Password: "));
        for q in [
            "me@bastion's password: ",
            "(me@bastion) Password: ",
            "(me@bastion) (me@web) Password: ",
            "(me@bastion) me@web's password: ",
            "Password: ",
        ] {
            assert!(!ok(q), "{q}");
        }
        let direct = || Some("hostname web\n".into());
        assert!(from_destination("Password: ", "web", direct));
        assert!(!from_destination("Password: ", "web", || None));
        let alias = || Some("hostname 10.0.0.5\nhostkeyalias prod\n".into());
        assert!(from_destination("me@prod's password: ", "web", alias));
        let long = "a".repeat(200);
        let q = format!("me@{}'s password: ", &long[..128]);
        assert!(from_destination(&q, &long, || None));
        assert!(!from_destination("me@a's password: ", &long, || None));
    }
    #[test]
    fn openssh_resolves_an_alias_without_connecting() -> Result<()> {
        let Ok(ssh) = crate::protocol::installed(Kind::Ssh, "ssh") else {
            return Ok(());
        };
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("config");
        std::fs::write(
            &file,
            "Host web\n HostName server.invalid\n ProxyJump bastion.invalid\n",
        )?;
        let file = file.display().to_string();
        let args = ["-T", "-s", "-F", &file, "me@web", "sftp"].map(String::from);
        let p = Profile {
            host: "web".into(),
            ..Default::default()
        };
        let expected = Expected::new(&p, &ssh, &args);
        assert!(expected.accepts("me@server.invalid's password: "));
        assert!(!expected.accepts("me@bastion.invalid's password: "));
        assert!(!expected.accepts("Password: "));
        Ok(())
    }
    #[test]
    fn askpass_channel_requires_the_token() -> Result<()> {
        let channel = Channel::open()?;
        let port = channel.listener.local_addr()?.port();
        let ask = |token: String| -> Result<TcpStream> {
            let mut s = TcpStream::connect(("127.0.0.1", port))?;
            s.write_all(token.as_bytes())?;
            s.write_all(b"Password:")?;
            s.shutdown(std::net::Shutdown::Write)?;
            Ok(s)
        };
        let next = || {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(2) {
                if let Ok((socket, _)) = channel.listener.accept() {
                    return prompt(socket, &channel.token, 16384, ANSWER);
                }
                thread::sleep(Duration::from_millis(5));
            }
            bail!("No connection")
        };
        let _bad = ask("0".repeat(64))?;
        assert!(next().is_err());
        let _good = ask(channel.token.to_string())?;
        assert_eq!(next()?.0, "Password:");
        Ok(())
    }
    #[test]
    fn a_slow_caller_cannot_hold_up_the_login() -> Result<()> {
        let channel = Channel::open()?;
        let mut slow = TcpStream::connect(channel.listener.local_addr()?)?;
        thread::spawn(move || {
            while slow.write_all(b"0").is_ok() {
                thread::sleep(Duration::from_millis(50))
            }
        });
        let start = Instant::now();
        let socket = loop {
            if let Ok((socket, _)) = channel.listener.accept() {
                break socket;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(5));
        };
        // 64 bytes at this pace take over three seconds.
        let start = Instant::now();
        assert!(prompt(socket, &channel.token, 16384, Duration::from_millis(400)).is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        Ok(())
    }
}
