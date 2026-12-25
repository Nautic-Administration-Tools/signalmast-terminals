//! Built-in Mosh client: a terminal that survives roaming, sleep and bad networks.
//! `login` starts mosh-server over SSH, `wire` has the packet format, `sync` keeps both sides
//! equal, `screen` holds the states of the server and `predict` shows typed text early.
mod login;
mod predict;
mod screen;
mod sync;
#[cfg(test)]
mod tests;
mod wire;
use signalmast_core::{askpass, link, net, protocol};
use signalmast_terminal as terminal;

use crate::{
    link::{Input, Link, Worker},
    protocol::Profile,
};
use anyhow::{bail, Result};
use login::{Found, Scanner, Ssh};
use predict::Predict;
use screen::{Painter, View};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    io::ErrorKind,
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use sync::{Session, Time};
use wire::Crypt;
use zeroize::Zeroizing;

/// The server reports at least every 3 seconds. Longer silence is shown.
const QUIET: Time = 6500;
/// Try another local port after this silence, in case a router forgot the old one.
const HOP: Time = 10_000;
/// How often to look for a changed network.
const ROUTE: Time = 2000;
/// mosh-server gives up after one minute without a client.
const NO_ANSWER: Time = 60_000;
const CLOSING: Time = 3000;
/// Silence after the end of ssh that means that its output is complete.
const DRAIN: Duration = Duration::from_millis(1500);

/// Sessions that still have to tell their server that they end.
static OPEN: AtomicUsize = AtomicUsize::new(0);

/// Wait shortly for the last messages, so that closing the program leaves no shells behind.
pub fn finish() {
    for _ in 0..75 {
        if OPEN.load(Ordering::Acquire) == 0 {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

enum Event {
    Input(Input),
    /// The tab is gone.
    Closed,
    Login(login::Event),
    Packet(u64, Vec<u8>),
}

pub fn connect(p: &Profile, password: Zeroizing<String>) -> Result<Link> {
    let command = login::command(p)?;
    let env = crate::askpass::password_env_for(p, &command.0, &command.1, password)?;
    Ok(start(p.clone(), command, env, None))
}

/// `route` replaces the server addresses in tests.
fn start(
    p: Profile,
    command: (String, Vec<String>),
    env: Vec<(String, String)>,
    route: Option<fn(u16) -> SocketAddr>,
) -> Link {
    let (input, keys) = mpsc::channel();
    let (events, inbox) = mpsc::sync_channel(256);
    let forward = events.clone();
    // Keys and packets arrive in one queue, so the client can sleep until something happens.
    thread::spawn(move || {
        for input in keys {
            if forward.send(Event::Input(input)).is_err() {
                return;
            }
        }
        let _ = forward.send(Event::Closed);
    });
    let mut link = Link::spawn(move |w| {
        let mut size = (crate::terminal::ROWS, crate::terminal::COLS);
        let Some(mut found) = log_in(w, &p, command, env, &events, &inbox, &mut size)? else {
            return Ok(());
        };
        if let Some(route) = route {
            found.servers = vec![route(found.port)];
        }
        OPEN.fetch_add(1, Ordering::AcqRel);
        let result = talk(w, &found, &p.host, events, &inbox, size);
        OPEN.fetch_sub(1, Ordering::AcqRel);
        result
    });
    link.input = input;
    link
}

/// Returns nothing when the tab was closed.
fn log_in(
    w: &Worker,
    p: &Profile,
    command: (String, Vec<String>),
    env: Vec<(String, String)>,
    events: &SyncSender<Event>,
    inbox: &Receiver<Event>,
    size: &mut (u16, u16),
) -> Result<Option<Found>> {
    let send = events.clone();
    let mut ssh = Ssh::start(command, env, *size, move |e| {
        send.send(Event::Login(e)).is_ok()
    })?;
    let mut scanner = Scanner::default();
    let mut end = None;
    let mut closed = false;
    loop {
        let event = match end {
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            // The last output, with the key, can arrive well after the end of the program.
            Some(_) => inbox.recv_timeout(DRAIN),
        };
        match event {
            Ok(Event::Input(Input::Data(bytes))) => ssh.write(&bytes),
            Ok(Event::Input(Input::Resize { rows, cols })) => {
                *size = (rows, cols);
                ssh.resize(*size)
            }
            Ok(Event::Login(login::Event::Output(bytes))) => {
                let mut show = Vec::with_capacity(bytes.len());
                let answer = scanner.feed(&bytes, &mut show);
                if w.output.send(show).is_err() {
                    return Ok(None);
                }
                if let Some((port, key)) = answer {
                    ssh.detach();
                    return login::found(&scanner, p, port, &key).map(Some);
                }
                if scanner.broken() {
                    bail!("mosh-server sent an unexpected answer. Update mosh on the server.");
                }
            }
            Ok(Event::Login(login::Event::End(code))) => end = Some(code),
            Ok(Event::Packet(..)) => {}
            Err(RecvTimeoutError::Timeout) if !closed => {
                closed = true;
                ssh.close()
            }
            Ok(Event::Login(login::Event::Eof)) if end.is_none() => {}
            Ok(Event::Login(login::Event::Eof)) | Err(RecvTimeoutError::Timeout) => {
                return Err(login::failure(end.unwrap_or(1)))
            }
            Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => return Ok(None),
        }
    }
}

/// The local address that packets to this server leave from. Nothing is sent.
fn local_address(to: SocketAddr) -> std::io::Result<SocketAddr> {
    let probe = Socket::new(Domain::for_address(to), Type::DGRAM, Some(Protocol::UDP))?;
    probe.connect(&to.into())?;
    let local = probe.local_addr()?.as_socket();
    let mut local = local.ok_or(ErrorKind::AddrNotAvailable)?;
    local.set_port(0);
    Ok(local)
}
struct Port {
    to: SocketAddr,
    /// Address of this computer, with port 0.
    local: SocketAddr,
    socket: Arc<UdpSocket>,
    stop: Arc<AtomicBool>,
}
/// Local UDP ports. They use the address of the route and not every address of this computer,
/// because Windows asks about programs that listen everywhere. So a new network needs a new
/// port. Answers to earlier ports still count.
struct Net {
    crypt: Arc<Crypt>,
    events: SyncSender<Event>,
    servers: Vec<SocketAddr>,
    ports: Vec<Port>,
    failed: bool,
}
impl Net {
    fn bind(&mut self, to: SocketAddr, local: SocketAddr) -> std::io::Result<()> {
        let socket = Arc::new(UdpSocket::bind(local)?);
        socket.set_read_timeout(Some(Duration::from_millis(500)))?;
        let stop = Arc::new(AtomicBool::new(false));
        let (reader, ended) = (socket.clone(), stop.clone());
        let (crypt, events) = (self.crypt.clone(), self.events.clone());
        thread::spawn(move || {
            let mut buf = [0; 4096];
            while !ended.load(Ordering::Acquire) {
                match reader.recv_from(&mut buf) {
                    // Strangers can send to this port too. Only authentic packets are queued.
                    Ok((n, _)) => {
                        if let Some((seq, text)) = crypt.open(&buf[..n]) {
                            // The server repeats what does not fit in the queue.
                            if let Err(mpsc::TrySendError::Disconnected(_)) =
                                events.try_send(Event::Packet(seq, text))
                            {
                                return;
                            }
                        }
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                    // Windows reports here that an earlier packet was refused.
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        self.ports.push(Port {
            to,
            local,
            socket,
            stop,
        });
        while self.ports.len() > 3 * self.servers.len() {
            self.ports.remove(0).stop.store(true, Ordering::Release);
        }
        Ok(())
    }
    fn port(&self, to: SocketAddr) -> Option<&Port> {
        self.ports.iter().rev().find(|p| p.to == to)
    }
    /// Follow a changed route. `hop` takes a new port in any case. Returns true for a new port.
    fn route(&mut self, hop: bool) -> bool {
        let mut new = false;
        for to in self.servers.clone() {
            // Without a route the old port stays until there is one.
            let Ok(local) = local_address(to) else {
                continue;
            };
            if hop || self.port(to).is_none_or(|p| p.local != local) {
                new |= self.bind(to, local).is_ok();
            }
        }
        new
    }
    /// Until the first answer every address gets the packet. The server ignores copies.
    fn send(&mut self, packet: &[u8]) {
        let sent = self.servers.iter().filter(|to| {
            self.port(**to)
                .is_some_and(|p| p.socket.send_to(packet, *to).is_ok())
        });
        self.failed = sent.count() == 0;
    }
}
impl Drop for Net {
    fn drop(&mut self) {
        for port in &self.ports {
            port.stop.store(true, Ordering::Release);
        }
    }
}

fn talk(
    w: &Worker,
    found: &Found,
    host: &str,
    events: SyncSender<Event>,
    inbox: &Receiver<Event>,
    size: (u16, u16),
) -> Result<()> {
    let crypt = found.crypt.clone();
    let mut net = Net {
        crypt: crypt.clone(),
        events,
        servers: found.servers.clone(),
        ports: vec![],
        failed: false,
    };
    net.route(false);
    let start = Instant::now();
    let clock = || start.elapsed().as_millis() as Time;
    let (rows, cols) = login::FIRST;
    let mut session = Session::new(crypt, View::new(rows, cols), 0);
    session.resize(size.0, size.1);
    let mut painter = Painter::new(size.0, size.1);
    painter.resize(size.0, size.1, 0);
    let mut predict = Predict::default();
    let (mut hopped, mut routed, mut urged, mut before) = (0, 0, 0, 0);
    let mut notice: Option<String> = None;
    let mut fresh = false;
    let mut closing: Option<Time> = None;
    let mut farewell = 0;
    loop {
        let now = clock();
        // The computer slept. Do not wait for the usual timers.
        let slept = now - before > 5000;
        before = now;
        let silent = now.saturating_sub(session.heard.unwrap_or(0));
        if slept || (silent > HOP && now - hopped > HOP) {
            net.route(true);
            (hopped, routed) = (now, now);
        } else if now - routed > ROUTE {
            routed = now;
            if net.route(false) {
                session.nudge(now);
            }
        }
        if slept || ((net.failed || silent > QUIET) && now - urged > 1000) {
            session.nudge(now);
            urged = now;
        }
        for packet in session.poll(now) {
            net.send(&packet);
            if session.ended() {
                farewell += 1;
            }
        }
        if session.ended() {
            // The confirmation can get lost, and the server waits for it. So repeat it a little.
            if farewell >= 3 {
                w.print("\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?2004l\x1b[?25h\x1b[0m\r\n");
                return Ok(());
            }
            session.nudge(now + 30);
        } else if closing.is_some_and(|since| session.closed() || now - since > CLOSING) {
            return Ok(());
        }
        if session.heard.is_none() && now > NO_ANSWER {
            bail!(
                "No answer from {} on UDP port {}. Allow this port in the firewall of the server and the network, or use an SSH session.",
                crate::net::clean(host),
                found.port
            );
        }

        let text = match session.heard {
            _ if silent <= if session.heard.is_none() { 2000 } else { QUIET } => None,
            None => Some(format!(
                "Waiting for the server on UDP port {}...",
                found.port
            )),
            Some(_) => Some(format!(
                "Last contact {} s ago. Reconnecting...",
                silent / 1000
            )),
        };
        if text != notice {
            notice = text;
            fresh = true;
        }
        predict.pace(session.delay(), now);
        let due = [painter.deadline(), predict.deadline()];
        if closing.is_none() && session.heard.is_some() | notice.is_some() {
            if fresh || due.iter().flatten().any(|t| *t <= now) {
                let out = painter.paint(session.view(), &predict, notice.as_deref(), now);
                fresh = false;
                if !out.is_empty() && w.output.send(out).is_err() {
                    session.close();
                    closing = Some(now);
                }
            }
        }

        let now = clock();
        let mut wake = session.deadline(now).min(now + 1000);
        if closing.is_none() {
            wake = [painter.deadline(), predict.deadline()]
                .into_iter()
                .flatten()
                .fold(wake, Time::min);
        }
        let wait = Duration::from_millis(wake.saturating_sub(now).max(1));
        let mut event = inbox.recv_timeout(wait);
        // Handle what is waiting in one go, but keep acknowledging.
        for _ in 0..64 {
            let now = clock();
            match event {
                Ok(Event::Input(Input::Data(bytes))) => {
                    let end = session.keys(&bytes);
                    predict.key(&bytes, end, &session.view().screen, now);
                    fresh = true;
                }
                Ok(Event::Input(Input::Resize { rows, cols })) => {
                    session.resize(rows, cols);
                    painter.resize(rows, cols, now);
                    fresh = true;
                }
                Ok(Event::Packet(seq, text)) => {
                    if session.receive(seq, &text, now) {
                        predict.update(&session.view().screen, session.echoed());
                        fresh = true;
                    }
                }
                Ok(Event::Closed) => {
                    session.close();
                    closing.get_or_insert(now);
                }
                Ok(Event::Login(_)) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
            event = inbox.try_recv().map_err(|_| RecvTimeoutError::Timeout);
        }
    }
}
