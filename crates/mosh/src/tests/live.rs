//! The client against the real mosh-server, reached through sshd. Set SIGNALMAST_MOSH_PORT to the
//! port of an sshd on this computer, SIGNALMAST_MOSH_USER and SIGNALMAST_MOSH_KEY to a login with a
//! private key, and SIGNALMAST_TEST_KNOWN_HOSTS to a file for host keys. The login shell must be
//! bash. Run them with `--ignored mosh::tests::live`.
use super::*;
use crate::{
    link::{Input, Link},
    terminal::Terminal,
};
use std::{
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering::SeqCst},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};

fn profile(host: &str) -> Profile {
    let var = |name| std::env::var(name).unwrap_or_else(|_| panic!("Set {name}"));
    Profile {
        kind: Kind::Mosh,
        host: host.into(),
        port: var("SIGNALMAST_MOSH_PORT").parse().unwrap(),
        user: var("SIGNALMAST_MOSH_USER"),
        identity: var("SIGNALMAST_MOSH_KEY"),
        identities_only: true,
        ..Default::default()
    }
}
struct Tab {
    term: Terminal,
    input: std::sync::mpsc::Sender<Input>,
    start: Instant,
}
impl Tab {
    fn new(link: Link) -> Self {
        let input = link.input.clone();
        let term = Terminal::from_link(link).repainted();
        Self {
            term,
            input,
            start: Instant::now(),
        }
    }
    fn open(p: &Profile) -> Self {
        let mut tab = Self::new(crate::connect(p, Default::default()).unwrap());
        tab.log_in();
        tab
    }
    fn log_in(&mut self) {
        let end = Instant::now() + Duration::from_secs(120);
        let mut asked = false;
        loop {
            let text = self.term.text();
            if text.contains("continue connecting") && !asked {
                asked = true;
                self.term.send("yes\r");
            }
            if text.trim_end().ends_with('$') && !text.contains("MOSH") {
                break;
            }
            assert!(
                Instant::now() < end && !self.term.exited(),
                "no prompt\n{text}"
            );
            thread::sleep(Duration::from_millis(20));
        }
        println!("prompt after {:?}", self.start.elapsed());
        self.term.send("PS1='$ '; clear\r");
        self.until("clean prompt", |t| t == "$");
    }
    fn until(&mut self, what: &str, done: impl Fn(&str) -> bool) -> Duration {
        self.within(what, 40, done)
    }
    fn within(&mut self, what: &str, seconds: u64, done: impl Fn(&str) -> bool) -> Duration {
        let start = Instant::now();
        let (mut last, mut moved) = (String::new(), start);
        loop {
            let text = self.term.text();
            if done(text.trim_end()) {
                return start.elapsed();
            }
            // A busy computer is slow. Only a screen that stands still is a failure.
            if text != last {
                (last, moved) = (text, Instant::now());
            }
            let stuck = moved.elapsed().as_secs() >= seconds;
            assert!(!stuck, "no {what} after {:?}\n{last}", start.elapsed());
            thread::sleep(Duration::from_millis(5));
        }
    }
    fn run(&mut self, command: &str, shows: &str) -> Duration {
        self.term.send(&format!("{command}\r"));
        self.until(shows, |t| t.contains(shows))
    }
    fn ended(&mut self) {
        let start = Instant::now();
        while !self.term.exited() {
            assert!(
                start.elapsed().as_secs() < 15,
                "still open\n{}",
                self.term.text()
            );
            thread::sleep(Duration::from_millis(10));
        }
        println!("ended after {:?}", start.elapsed());
    }
}

/// Everything a user does in one session.
fn session(tab: &mut Tab) {
    println!("echo: {:?}", tab.run("echo a$((40+2))b", "a42b"));
    println!(
        "text: {:?}",
        tab.run(
            "printf 'caf\\xc3\\xa9 \\xe4\\xbd\\xa0\\xe5\\xa5\\xbd|\\n'",
            "café 你好|"
        )
    );
    // Only typed text can prove that nothing got lost.
    for c in "echo the quick brown fox".chars() {
        tab.term.send(&c.to_string());
        thread::sleep(Duration::from_millis(15));
    }
    tab.run("", "\nthe quick brown fox");
    // The size the server sees. The terminal itself keeps its own size in this test.
    tab.run("clear; stty size", "30 100");
    tab.run(
        "clear; seq 1 500 > /tmp/signalmast-mosh-$$; less /tmp/signalmast-mosh-$$",
        "1\n2\n3",
    );
    tab.term.send(" ");
    tab.until("second page", |t| {
        t.contains("\n58") && !t.contains("\n12\n")
    });
    tab.term.send("G");
    tab.until("last page", |t| t.contains("\n500\n"));
    tab.term.send("q");
    tab.until("prompt", |t| t.ends_with('$'));
    let time = tab.run(
        "rm /tmp/signalmast-mosh-$$; clear; seq 1 200000; echo flood-$((1+1))",
        "flood-2",
    );
    println!("200,000 lines: {time:?}");
    tab.until("whole last screen", |t| {
        t.contains("\n199999\n200000\nflood-2\n$")
    });
}

#[test]
#[ignore = "requires sshd and mosh-server"]
fn real_server() {
    let mut tab = Tab::open(&profile("127.0.0.1"));
    session(&mut tab);
    tab.term.send("exit\r");
    tab.ended();
}

#[test]
#[ignore = "requires sshd and mosh-server"]
fn real_server_resizes() {
    let mut tab = Tab::open(&profile("127.0.0.1"));
    for (rows, cols) in [(40, 120), (10, 40), (50, 200), (30, 100)] {
        tab.input.send(Input::Resize { rows, cols }).unwrap();
        tab.run("clear; stty size", &format!("{rows} {cols}"));
    }
    tab.run("clear; tput cup 29 0; printf bottom", "bottom");
    tab.term.send("\x03");
    // Closing the tab ends the shell on the server.
    let name = format!("/tmp/signalmast-hup-{}", std::process::id());
    tab.run(
        &format!("clear; trap 'touch {name}' HUP; echo s''et"),
        "set",
    );
    drop(tab);
    let mut tab = Tab::open(&profile("127.0.0.1"));
    tab.run(
        &format!("for i in $(seq 50); do [ -f {name} ] && break; sleep .1; done; ls {name} && rm {name}; echo do''ne"),
        &format!("\n{name}\ndone"),
    );
    tab.term.send("exit\r");
    tab.ended();
}

#[test]
#[ignore = "requires sshd and mosh-server"]
fn real_server_startup_command_and_port() {
    let free = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut p = profile("127.0.0.1");
    // The host key question is part of this.
    for command in ["exit\r", "exit\r", ""] {
        let mut tab = Tab::open(&p);
        tab.term.send(command);
        drop(tab);
        // Every server must hear that the session ended, also when it ends by itself just now.
        thread::sleep(Duration::from_millis(100));
        crate::finish();
        assert_eq!(crate::OPEN.load(SeqCst), 0);
    }
    p.startup = "echo \"it's quoted\"; read x".into();
    p.startup_exit = true;
    p.mosh_port = free.to_string();
    let mut tab = Tab::new(crate::connect(&p, Default::default()).unwrap());
    tab.until("startup output", |t| t.trim() == "it's quoted");
    tab.term.send("\r");
    tab.ended();
    p.startup = "echo started".into();
    p.startup_exit = false;
    let mut tab = Tab::new(crate::connect(&p, Default::default()).unwrap());
    tab.until("shell", |t| {
        t.trim_start().starts_with("started\n") && t.ends_with('$')
    });
    tab.term.send("exit\r");
    tab.ended();
}

/// Between client and server: loses, repeats, delays and reorders, and changes the address
/// that the server sees.
static RELAY: AtomicU16 = AtomicU16::new(0);
static SERVER: AtomicU16 = AtomicU16::new(0);
static SILENT: AtomicBool = AtomicBool::new(false);
static MOVES: AtomicU64 = AtomicU64::new(0);
static PACKETS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

fn relay(lost: u64, delay: (u64, u64), stop: Arc<AtomicBool>) {
    // The client uses IPv6 here, which mosh-server of Cygwin cannot.
    let front = Arc::new(UdpSocket::bind("[::1]:0").unwrap());
    RELAY.store(front.local_addr().unwrap().port(), SeqCst);
    front
        .set_read_timeout(Some(Duration::from_millis(5)))
        .unwrap();
    let client: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
    thread::spawn(move || {
        let mut dice = Dice(99);
        let mut back = Vec::<UdpSocket>::new();
        let mut queue = Vec::<(Instant, bool, Vec<u8>)>::new();
        let mut buf = [0; 4096];
        let mut moved = u64::MAX;
        while !stop.load(SeqCst) {
            if moved != MOVES.load(SeqCst) {
                moved = MOVES.load(SeqCst);
                let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
                socket.set_nonblocking(true).unwrap();
                back.push(socket);
            }
            let mut got = vec![];
            if let Ok((n, from)) = front.recv_from(&mut buf) {
                *client.lock().unwrap() = Some(from);
                got.push((true, buf[..n].to_vec()));
            }
            // After a move, answers to the old address are lost like on a real network.
            while let Ok((n, _)) = back.last().unwrap().recv_from(&mut buf) {
                got.push((false, buf[..n].to_vec()));
            }
            for (up, packet) in got {
                PACKETS[usize::from(up)].fetch_add(1, SeqCst);
                for _ in 0..=u64::from(dice.below(10) == 0) {
                    if dice.below(100) >= lost && !SILENT.load(SeqCst) {
                        let wait = delay.0 + dice.below(delay.1 + 1);
                        queue.push((
                            Instant::now() + Duration::from_millis(wait),
                            up,
                            packet.clone(),
                        ));
                    }
                }
            }
            queue.retain(|(at, up, packet)| {
                if *at > Instant::now() {
                    return true;
                }
                if *up {
                    let to = ("127.0.0.1", SERVER.load(SeqCst));
                    let _ = back.last().unwrap().send_to(packet, to);
                } else if let Some(to) = *client.lock().unwrap() {
                    let _ = front.send_to(packet, to);
                }
                false
            });
        }
    });
}

#[test]
#[ignore = "requires sshd and mosh-server"]
fn real_server_over_a_bad_network() {
    let stop = Arc::new(AtomicBool::new(false));
    relay(20, (20, 120), stop.clone());
    while RELAY.load(SeqCst) == 0 {
        thread::sleep(Duration::from_millis(5));
    }
    let p = profile("127.0.0.1");
    let link = crate::start(
        p.clone(),
        login::command(&p).unwrap(),
        vec![],
        Some(|port| {
            SERVER.store(port, SeqCst);
            (std::net::Ipv6Addr::LOCALHOST, RELAY.load(SeqCst)).into()
        }),
    );
    let mut tab = Tab::new(link);
    tab.log_in();
    session(&mut tab);
    for i in 0..5 {
        MOVES.fetch_add(1, SeqCst);
        let time = tab.run(
            &format!("echo moved-$(({i}+10))"),
            &format!("moved-{}", i + 10),
        );
        println!("answer from a new address after {time:?}");
    }
    SILENT.store(true, SeqCst);
    let start = Instant::now();
    tab.term.send("echo while-$((1+1))-silent\r");
    let time = tab.until("notice", |t| t.contains("Last contact"));
    println!("notice after {time:?}");
    while start.elapsed().as_secs() < 15 {
        thread::sleep(Duration::from_millis(50));
    }
    println!("{}", tab.term.text().lines().next().unwrap_or_default());
    assert!(!tab.term.text().contains("while-2-silent"));
    SILENT.store(false, SeqCst);
    let time = tab.until("late answer", |t| t.contains("while-2-silent"));
    println!("back after {time:?}");
    tab.until("no notice", |t| !t.contains("Last contact"));
    tab.run("clear; echo e''nd", "end");
    tab.term.send("exit\r");
    tab.ended();
    println!("packets down, up: {PACKETS:?}");
    stop.store(true, SeqCst);
}
