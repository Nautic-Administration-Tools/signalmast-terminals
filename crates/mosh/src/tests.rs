//! A small server and a simulated bad network. The tests in `live` use the real mosh-server.
use super::{
    login::{self, Scanner},
    predict::Predict,
    screen::{Painter, View},
    sync::{Session, Time},
    wire::{self, Action, Assembly, Crypt, Host, Instruction},
};
use crate::protocol::{Kind, Profile};
use std::sync::Arc;

mod live;

const KEY: &str = "AAECAwQFBgcICQoLDA0ODw";

/// A repeatable random source.
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}
fn crypt() -> Arc<Crypt> {
    Arc::new(Crypt::new(KEY).unwrap())
}
fn text(view: &View) -> String {
    let screen = view.screen.contents();
    screen.trim_end().to_owned()
}

#[test]
fn ocb_matches_rfc_7253() {
    use ocb3::aead::{Aead, KeyInit, Payload};
    let hex = |s: &str| -> Vec<u8> {
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    };
    let key = hex("000102030405060708090A0B0C0D0E0F");
    let cipher = ocb3::Ocb3::<aes::Aes128, ocb3::aead::consts::U12>::new_from_slice(&key).unwrap();
    for (nonce, aad, msg, want) in [
        ("00", "", "", "785407BFFFC8AD9EDCC5520AC9111EE6"),
        (
            "01",
            "0001020304050607",
            "0001020304050607",
            "6820B3657B6F615A5725BDA0D3B4EB3A257C9AF1F8F03009",
        ),
        (
            "03",
            "",
            "0001020304050607",
            "45DD69F8F5AAE72414054CD1F35D82760B2CD00D2F99BFA9",
        ),
    ] {
        let nonce: [u8; 12] = hex(&format!("BBAA9988776655443322 11{nonce}").replace(' ', ""))
            .try_into()
            .unwrap();
        let (msg, aad) = (hex(msg), hex(aad));
        let payload = Payload {
            msg: &msg,
            aad: &aad,
        };
        assert_eq!(cipher.encrypt(&nonce.into(), payload).unwrap(), hex(want));
    }
    // The base64 key is the same one.
    let packet = crypt().seal(5, b"hello");
    let mut nonce = [0u8; 12];
    nonce[11] = 5;
    assert_eq!(packet[..8], nonce[4..]);
    assert_eq!(
        cipher.decrypt(&nonce.into(), &packet[8..]).unwrap(),
        b"hello"
    );
}

#[test]
fn only_authentic_packets_of_the_server_open() {
    let c = crypt();
    let packet = c.server_seal(7, b"data");
    assert_eq!(c.open(&packet), Some((7, b"data".to_vec())));
    // A packet of the client that comes back, a changed one and every short one.
    assert_eq!(c.open(&c.seal(7, b"data")), None);
    for i in 0..packet.len() {
        let mut bad = packet.clone();
        bad[i] ^= 1;
        assert_eq!(c.open(&bad), None);
        assert_eq!(c.open(&packet[..i]), None);
    }
    for key in [
        "",
        "short",
        "AAECAwQFBgcICQoLDA0OD!",
        "AAECAwQFBgcICQoLDA0ODx",
        "AAECAwQFBgcICQoLDA0ODw==",
    ] {
        assert!(Crypt::new(key).is_err(), "{key}");
    }
}

#[test]
fn messages_keep_the_layout_of_mosh() {
    let actions = [
        Action::Keys(b"a".to_vec()),
        Action::Resize {
            rows: 24,
            cols: 200,
        },
    ];
    let bytes = wire::encode_actions(&actions);
    assert_eq!(
        bytes,
        [
            0x0a, 5, 0x12, 3, 0x22, 1, b'a', // keystroke = 2 { keys = 4 }
            0x0a, 7, 0x1a, 5, 0x28, 0xc8, 1, 0x30, 24, // resize = 3 { width = 5, height = 6 }
        ]
    );
    assert_eq!(wire::decode_actions(&bytes).unwrap(), actions);
    let host = [
        Host::Echo(300),
        Host::Resize { rows: 24, cols: 80 },
        Host::Output(b"hi".to_vec()),
    ];
    assert_eq!(wire::decode_host(&wire::encode_host(&host)).unwrap(), host);
    for size in [0, 1001, u64::MAX] {
        let mut bad = vec![0x28];
        let mut n = size;
        while n >= 0x80 {
            bad.push(n as u8 | 0x80);
            n >>= 7;
        }
        bad.extend([n as u8, 0x30, 24]);
        let mut item = vec![0x1a, bad.len() as u8];
        item.extend(bad);
        let message = [vec![0x0a, item.len() as u8], item].concat();
        assert!(wire::decode_host(&message).is_err());
    }
}

#[test]
fn fragments_join_in_any_order() {
    let mut dice = Dice(1);
    let old = dice.bytes(5000);
    let new = dice.bytes(9000);
    let (old_parts, mut parts) = (wire::split(1, &old), wire::split(2, &new));
    assert!(parts.len() > 8);
    parts.reverse();
    parts.insert(3, parts[2].clone());
    let mut a = Assembly::default();
    assert!(a.add(&old_parts[0]).is_none());
    let last = parts.pop().unwrap();
    for part in &parts {
        assert!(a.add(part).is_none());
        // Late fragments of an older message do not disturb the new one.
        assert!(a.add(&old_parts[1]).is_none());
    }
    assert_eq!(a.add(&last), Some(new));
    // A small message that expands without limit is refused.
    let bomb = wire::split(3, &vec![0; 5 << 20]);
    let mut a = Assembly::default();
    assert!(bomb.iter().all(|part| a.add(part).is_none()));
}

#[test]
fn a_packet_with_endless_changes_is_refused() {
    let resize = || Host::Resize {
        rows: 1000,
        cols: 1000,
    };
    let list = |n: usize| (0..n).map(|_| resize()).collect::<Vec<_>>();
    assert_eq!(
        wire::decode_host(&wire::encode_host(&list(3)))
            .unwrap()
            .len(),
        3
    );
    assert!(wire::decode_host(&wire::encode_host(&list(5000))).is_err());
}

#[test]
fn hostile_packets_never_panic() {
    let mut dice = Dice(42);
    let c = crypt();
    let view = View::new(24, 80);
    let host = wire::encode_host(&[
        Host::Echo(1),
        Host::Resize { rows: 5, cols: 9 },
        Host::Output("\x1b[31mtext \u{4f60}\u{597d}\x1b[2;3r\n\x1b[4X\x1b]0;t\x07".into()),
    ]);
    let good = Instruction {
        version: 2,
        old: 0,
        new: 1,
        ack: 0,
        throwaway: 0,
        diff: host.clone(),
    };
    let mut session = Session::new(c.clone(), view.clone(), 0);
    for round in 0..60_000u64 {
        let n = dice.below(64) as usize;
        let noise = dice.bytes(n);
        assert!(c.open(&noise).is_none());
        let _ = Instruction::decode(&noise);
        let _ = wire::decode_host(&noise);
        // Damage a valid message at a few places.
        let mut damaged = host.clone();
        for _ in 0..=dice.below(4) {
            let at = dice.below(damaged.len() as u64) as usize;
            damaged[at] = dice.next() as u8;
        }
        damaged.truncate(dice.below(damaged.len() as u64 + 40) as usize);
        if let Ok(list) = wire::decode_host(&damaged) {
            if round % 8 == 0 {
                view.apply(list);
            }
        }
        if round % 8 != 0 {
            continue;
        }
        // The same behind valid encryption, through the whole client.
        let mut message = Instruction {
            old: dice.below(3),
            new: [dice.below(9), u64::MAX, u64::MAX - 1][dice.below(3) as usize],
            ack: dice.below(4),
            throwaway: [dice.below(5), dice.next()][dice.below(2) as usize],
            diff: damaged,
            ..good.clone()
        }
        .encode(b"");
        if dice.below(3) == 0 {
            let at = dice.below(message.len() as u64) as usize;
            message[at] ^= dice.next() as u8;
        }
        let mut packet = dice.bytes(4);
        packet.extend(wire::split(dice.below(9), &message).swap_remove(0));
        if dice.below(3) == 0 {
            let at = dice.below(packet.len() as u64) as usize;
            packet[at] = dice.next() as u8;
        }
        session.receive(dice.next() >> 1, &packet, round);
        session.receive(round, &noise, round);
        session.keys(b"x");
        session.poll(round);
        if round % 4000 == 0 {
            session = Session::new(c.clone(), view.clone(), round);
        }
    }
}

/// The server half: runs an echo program and keeps the states like mosh-server does.
struct Server {
    crypt: Arc<Crypt>,
    seq: u64,
    fragment: u64,
    parts: Assembly,
    /// States of the client: number and all actions so far.
    clients: Vec<(u64, Vec<Action>)>,
    /// Bytes given to the program.
    typed: Vec<u8>,
    now: View,
    sent: Vec<(u64, View, Time)>,
    last: Time,
    echo: Vec<(Time, u64)>,
    closed: bool,
}
impl Server {
    fn new() -> Self {
        let view = View::new(24, 80);
        Self {
            crypt: crypt(),
            seq: 0,
            fragment: 0,
            parts: Assembly::default(),
            clients: vec![(0, vec![])],
            typed: vec![],
            now: view.clone(),
            sent: vec![(0, view, 0)],
            last: 0,
            echo: vec![],
            closed: false,
        }
    }
    fn receive(&mut self, datagram: &[u8], now: Time) {
        let (_, packet) = self.crypt.server_open(datagram).unwrap();
        let (_, _, part) = wire::stamps(&packet).unwrap();
        let Some(message) = self.parts.add(part) else {
            return;
        };
        let i = Instruction::decode(&message).unwrap();
        assert_eq!(i.version, 2);
        if self.sent.iter().any(|s| s.0 == i.ack) {
            self.sent.retain(|s| s.0 >= i.ack);
        }
        if self.clients.iter().any(|c| c.0 == i.new) {
            return;
        }
        let Some((_, base)) = self.clients.iter().find(|c| c.0 == i.old) else {
            return;
        };
        let mut all = base.clone();
        all.extend(wire::decode_actions(&i.diff).unwrap());
        self.clients.retain(|c| c.0 >= i.throwaway);
        if self.clients.last().is_some_and(|c| c.0 > i.new) {
            return;
        }
        self.closed |= i.new == wire::SHUTDOWN;
        let keys: Vec<u8> = all
            .iter()
            .filter_map(|a| match a {
                Action::Keys(k) => Some(k.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(keys.starts_with(&self.typed), "input changed or got lost");
        let new = keys[self.typed.len()..].to_vec();
        if let Some(Action::Resize { rows, cols }) = all
            .iter()
            .rev()
            .find(|a| matches!(a, Action::Resize { .. }))
        {
            let size = self.now.screen.size();
            if (size.0.get(), size.1.get()) != (*rows, *cols) {
                self.output(Host::Resize {
                    rows: *rows,
                    cols: *cols,
                });
                self.output(Host::Output(b"\x1b[H\x1b[2J".to_vec()));
            }
        }
        self.typed = keys;
        self.output(Host::Output(new));
        self.clients.push((i.new, all));
        self.echo.push((now + 50, i.new));
    }
    fn output(&mut self, host: Host) {
        self.now = self.now.apply(vec![host]);
    }
    fn poll(&mut self, now: Time) -> Vec<Vec<u8>> {
        while self.echo.first().is_some_and(|e| e.0 <= now) {
            let (_, num) = self.echo.remove(0);
            self.output(Host::Echo(num));
        }
        if now < self.last + 25 {
            return vec![];
        }
        self.last = now;
        let (num, view, _) = self.sent.last().unwrap();
        let same =
            view.screen.state_diff(&self.now.screen).is_empty() && view.echo == self.now.echo;
        let num = if same { *num } else { num + 1 };
        // The newest state that may have arrived, confirmed or not.
        let (from, base, _) = self
            .sent
            .iter()
            .rev()
            .find(|s| now < s.2 + 150)
            .unwrap_or(&self.sent[0]);
        let mut diff = vec![];
        let (a, b) = (base.screen.size(), self.now.screen.size());
        if a != b {
            diff.push(Host::Resize {
                rows: b.0.get(),
                cols: b.1.get(),
            });
            diff.push(Host::Output(self.now.screen.state_formatted().into()));
        } else {
            diff.push(Host::Output(
                self.now.screen.state_diff(&base.screen).into(),
            ));
        }
        diff.push(Host::Echo(self.now.echo));
        let message = Instruction {
            version: 2,
            old: *from,
            new: num,
            ack: self.clients.last().unwrap().0,
            throwaway: self.sent[0].0,
            diff: wire::encode_host(&diff),
        }
        .encode(b"chaff");
        if !same {
            self.sent.push((num, self.now.clone(), now));
        }
        self.fragment += 1;
        wire::split(self.fragment, &message)
            .into_iter()
            .map(|part| {
                self.seq += 1;
                let head = [now as u16, now as u16].map(u16::to_be_bytes).concat();
                self.crypt.server_seal(self.seq, &[head, part].concat())
            })
            .collect()
    }
}

/// Loses, repeats, delays and so reorders packets.
struct Network {
    dice: Dice,
    lost: u64,
    delay: (u64, u64),
    queue: Vec<(Time, Vec<u8>)>,
}
impl Network {
    fn new(seed: u64, lost: u64, delay: (u64, u64)) -> Self {
        Self {
            dice: Dice(seed),
            lost,
            delay,
            queue: vec![],
        }
    }
    fn send(&mut self, packets: Vec<Vec<u8>>, now: Time) {
        for packet in packets {
            for _ in 0..=u64::from(self.dice.below(10) == 0) {
                if self.dice.below(100) >= self.lost {
                    let wait = self.delay.0 + self.dice.below(self.delay.1 + 1);
                    self.queue.push((now + wait, packet.clone()));
                }
            }
        }
    }
    fn arrived(&mut self, now: Time) -> Vec<Vec<u8>> {
        let (ready, rest) = self.queue.drain(..).partition(|p: &(Time, _)| p.0 <= now);
        self.queue = rest;
        let ready: Vec<(Time, Vec<u8>)> = ready;
        ready.into_iter().map(|p| p.1).collect()
    }
}

/// The client, the server and a terminal that shows the output of the client.
struct World {
    client: Session,
    server: Server,
    up: Network,
    down: Network,
    painter: Painter,
    predict: Predict,
    terminal: vt100::Parser,
    now: Time,
}
impl World {
    fn new(seed: u64, lost: u64, delay: (u64, u64)) -> Self {
        let mut client = Session::new(crypt(), View::new(24, 80), 0);
        client.resize(20, 60);
        let mut painter = Painter::new(20, 60);
        painter.resize(20, 60, 0);
        Self {
            client,
            server: Server::new(),
            up: Network::new(seed, lost, delay),
            down: Network::new(seed + 1000, lost, delay),
            painter,
            predict: Predict::default(),
            terminal: vt100::Parser::new(20.try_into().unwrap(), 60.try_into().unwrap(), 0),
            now: 0,
        }
    }
    fn step(&mut self) {
        self.now += 1;
        let now = self.now;
        let out = self.client.poll(now);
        self.up.send(out, now);
        for packet in self.up.arrived(now) {
            self.server.receive(&packet, now);
        }
        let out = self.server.poll(now);
        self.down.send(out, now);
        let mut fresh = false;
        for packet in self.down.arrived(now) {
            let (seq, packet) = crypt().open(&packet).unwrap();
            if self.client.receive(seq, &packet, now) {
                let screen = &self.client.view().screen;
                self.predict.update(screen, self.client.echoed());
                fresh = true;
            }
        }
        self.predict.pace(self.client.delay(), now);
        if fresh || self.painter.deadline().is_some_and(|t| t <= now) {
            self.paint()
        }
    }
    fn paint(&mut self) {
        let out = self
            .painter
            .paint(self.client.view(), &self.predict, None, self.now);
        self.terminal.process(&out);
    }
    fn run(&mut self, time: Time) {
        for _ in 0..time {
            self.step();
        }
    }
    fn keys(&mut self, keys: &[u8]) {
        let end = self.client.keys(keys);
        self.predict
            .key(keys, end, &self.client.view().screen, self.now);
        self.paint();
    }
    fn shown(&self) -> String {
        self.terminal.screen().contents().trim_end().to_owned()
    }
}

#[test]
fn both_sides_agree_over_a_terrible_network() {
    for seed in 1..=12 {
        let mut w = World::new(seed, 30, (10, 200));
        let mut sent = Vec::new();
        let mut dice = Dice(seed);
        for i in 0..60 {
            let keys = format!("w{i}{}", if i % 5 == 0 { "\r\n" } else { " " });
            w.keys(keys.as_bytes());
            sent.extend(keys.bytes());
            w.run(dice.below(120));
            if i == 30 {
                w.client.resize(15, 50);
                w.painter.resize(15, 50, w.now);
                let size = |n: u16| n.try_into().unwrap();
                w.terminal.set_size(size(15), size(50));
            }
        }
        w.run(6000);
        assert_eq!(w.server.typed, sent, "seed {seed}");
        assert_eq!(w.client.echoed(), w.client.keys(b""), "seed {seed}");
        assert_eq!(text(w.client.view()), text(&w.server.now), "seed {seed}");
        assert_eq!(w.shown(), text(&w.server.now), "seed {seed}");
        assert!(w.shown().contains("w59"));
        w.client.close();
        w.run(4000);
        assert!(w.server.closed && w.client.closed());
    }
}

#[test]
fn a_long_silence_and_a_large_paste_recover() {
    let mut w = World::new(5, 0, (20, 10));
    w.keys(b"before ");
    w.run(1000);
    (w.up.lost, w.down.lost) = (100, 100);
    w.keys(b"during ");
    w.run(60_000);
    let quiet = w.now - w.client.heard.unwrap();
    assert!(quiet > 59_000);
    // Offline the client only sends heartbeats.
    w.up.lost = 0;
    w.up.queue.clear();
    let before = w.server.clients.last().unwrap().0;
    w.down.lost = 0;
    w.run(3500);
    assert!(w.server.clients.last().unwrap().0 > before);
    assert_eq!(w.shown(), "before during");
    let paste = vec![b'p'; 200_000];
    w.keys(&paste);
    w.run(4000);
    assert_eq!(w.server.typed.len(), 14 + paste.len());
}

#[test]
fn the_round_trip_is_measured() {
    let mut w = World::new(3, 0, (50, 0));
    // The test server returns its own time, so it looks like the way down only.
    w.run(3000);
    let delay = w.client.delay().unwrap();
    assert!((45. ..=60.).contains(&delay), "{delay}");
}

#[test]
fn echo_is_predicted_only_where_the_server_echoes() {
    let mut w = World::new(7, 0, (100, 0));
    w.keys(b"\r\n$ ");
    w.run(1000);
    w.keys(b"l");
    // The first letter of a line is not shown early. It could be a password.
    assert_eq!(w.shown(), "\n$");
    w.run(1000);
    assert_eq!(w.shown(), "\n$ l");
    w.keys(b"s");
    assert_eq!(w.shown(), "\n$ ls");
    w.keys(b"x");
    let screen = w.terminal.screen();
    assert_eq!(screen.cursor_position(), (1, 5));
    assert!(screen.cell(1, 4).unwrap().underline());
    assert!(!screen.cell(1, 2).unwrap().underline());
    w.keys(b"\x7f");
    assert_eq!(w.shown(), "\n$ ls");
    assert_eq!(w.terminal.screen().cursor_position(), (1, 4));
    w.server.typed.clear();
}

/// Screen after `output`, with the echo of user state `echo`.
fn after(view: &View, output: &str) -> View {
    view.apply(vec![Host::Output(output.into())])
}
#[test]
fn wrong_predictions_disappear() {
    let slow = |p: &mut Predict| p.pace(Some(100.), 0);
    let v = after(&View::new(5, 40), "$ ");
    let mut p = Predict::default();
    slow(&mut p);
    p.key(b"a", 1, &v.screen, 0);
    let v = after(&v, "a");
    // The echo is on the screen before it is confirmed: nothing doubles.
    p.update(&v.screen, 0);
    assert!(p.shown(&v.screen).is_none());
    p.update(&v.screen, 1);
    p.key(b"b", 2, &v.screen, 0);
    let g = p.shown(&v.screen).unwrap();
    assert_eq!((g.cells, g.cursor), (vec![(3, 'b')], 4));
    // The program showed something else.
    let other = after(&v, "*");
    p.update(&other.screen, 2);
    p.key(b"c", 3, &other.screen, 0);
    assert!(p.shown(&other.screen).is_none());

    // A new line needs new proof, also when its text happens to match early input.
    let mut p = Predict::default();
    slow(&mut p);
    p.key(b"x", 1, &v.screen, 0);
    let v = after(&v, "x");
    p.update(&v.screen, 1);
    p.key(b"\r", 2, &v.screen, 0);
    p.key(b":", 3, &v.screen, 0);
    let v = after(&v, "\r\nPassword:");
    p.update(&v.screen, 2);
    p.update(&v.screen, 3);
    p.key(b"secret", 4, &v.screen, 0);
    assert!(p.shown(&v.screen).is_none());

    // Arrow keys, pastes and text before other text are left to the server.
    let line = after(&View::new(5, 40), "$ abc\x1b[4G");
    for keys in ["\x1b[D".to_owned(), "y".repeat(65), "z".into()] {
        let mut p = Predict::default();
        slow(&mut p);
        p.key(keys.as_bytes(), 1, &line.screen, 0);
        assert!(p.shown(&line.screen).is_none());
    }
}

#[test]
fn fast_links_show_no_predictions_until_they_hang() {
    let v = after(&View::new(5, 40), "$ ");
    let mut p = Predict::default();
    p.pace(Some(5.), 0);
    p.key(b"a", 1, &v.screen, 0);
    let v = after(&v, "a");
    p.update(&v.screen, 1);
    p.key(b"b", 2, &v.screen, 1000);
    p.pace(Some(5.), 1100);
    assert!(p.shown(&v.screen).is_none());
    assert_eq!(p.deadline(), Some(1250));
    p.pace(Some(5.), 1250);
    assert!(p.shown(&v.screen).unwrap().underline);
}

#[test]
fn the_terminal_follows_titles_bells_modes_and_notices() {
    let mut painter = Painter::new(5, 30);
    let predict = Predict::default();
    let v = View::new(5, 30);
    painter.paint(&v, &predict, None, 0);
    let v = after(
        &v,
        "\x1b]0;my\x01 title\x07\x07\x1b[?2004h\x1b[?1004hone\r\ntwo",
    );
    let out = String::from_utf8(painter.paint(&v, &predict, None, 1)).unwrap();
    for part in ["\x1b]0;my title\x07", "\x1b[?2004h", "\x1b[?1004h", "one"] {
        assert!(out.contains(part), "{part:?} in {out:?}");
    }
    assert!(out.ends_with('\x07'));
    assert_eq!(painter.paint(&v, &predict, None, 2), b"");
    let mut terminal = vt100::Parser::new(5.try_into().unwrap(), 30.try_into().unwrap(), 0);
    terminal.process(out.as_bytes());
    terminal.process(&painter.paint(&v, &predict, Some("Last contact 9 s ago"), 3));
    let shown = terminal.screen().contents();
    assert!(shown.starts_with(" Last contact 9 s ago  ") && shown.contains("\ntwo"));
    assert_eq!(terminal.screen().cursor_position(), (1, 3));
    terminal.process(&painter.paint(&v, &predict, None, 4));
    assert_eq!(terminal.screen().contents().trim_end(), "one\ntwo");
}

#[test]
fn the_key_is_never_shown() {
    let output = format!(
        "user@host's password: \r\n\x1b[2mAuthenticated to web ([10.1.2.3]:2222) using \"publickey\".\x1b[0m\r\nMOSH SSH_CONNECTION 10.0.0.1 5000 192.168.7.8 22\r\n\r\nMOSH \x1b[mCONNECT 60007 {KEY}\r\n\r\nmosh-server"
    );
    for size in [1, 3, 7, 4096] {
        let mut s = Scanner::default();
        let mut show = vec![];
        let mut answer = None;
        for part in output.as_bytes().chunks(size) {
            answer = s.feed(part, &mut show);
            if answer.is_some() {
                break;
            }
        }
        let (port, key) = answer.unwrap();
        assert_eq!((port, key.as_str()), (60007, KEY));
        let show = String::from_utf8(show).unwrap();
        assert!(show.contains("password: ") && show.contains("MOSH"));
        assert!(!show.contains(&KEY[..3]) && !show.contains("60007"));
        assert_eq!(
            s.servers("web", port, false),
            ["10.1.2.3:60007".parse().unwrap()]
        );
    }
    for bad in [
        "MOSH CONNECT 0 ",
        "MOSH CONNECT 99999 ",
        "MOSH CONNECT 60001\r\n",
        "MOSH CONNECT x y z",
    ] {
        let mut s = Scanner::default();
        let mut show = vec![];
        assert!(s
            .feed(format!("{bad}{KEY}{KEY}").as_bytes(), &mut show)
            .is_none());
        assert!(s.broken());
        assert!(!String::from_utf8(show).unwrap().contains(KEY));
    }
}

#[test]
fn server_addresses_include_ipv6_and_jump_hosts() {
    let servers = |line: &str, host: &str| {
        let mut s = Scanner::default();
        s.feed(line.as_bytes(), &mut vec![]);
        s.servers(host, 60001, false)
    };
    let v6 = servers(
        "Authenticated to x ([2001:db8::5]:22) using \"password\".\r\n",
        "x",
    );
    assert_eq!(v6, ["[2001:db8::5]:60001".parse().unwrap()]);
    let zone = servers(
        "Authenticated to x ([fe80::1%7]:22) using \"password\".\r\n",
        "x",
    );
    assert!(matches!(zone[..], [std::net::SocketAddr::V6(a)] if a.scope_id() == 7));
    // Behind a jump host both the name and the view of the server are tried.
    let jump = servers(
        "Authenticated to jump ([10.9.9.9]:22) using \"publickey\".\r\nAuthenticated to 10.0.0.5 (via proxy) using \"publickey\".\r\nMOSH SSH_CONNECTION 10.0.0.1 5000 10.0.0.6 22\r\n",
        "10.0.0.5",
    );
    let want = ["10.0.0.5:60001", "10.0.0.6:60001"].map(|a| a.parse().unwrap());
    assert_eq!(jump, want);
}

#[test]
fn ssh_gets_the_profile_and_one_quoted_command() {
    let mut p = Profile {
        kind: Kind::Mosh,
        host: "web".into(),
        user: "ann".into(),
        port: 2200,
        jump: "gate:23".into(),
        identity: "my key".into(),
        startup: "echo 'hi there'".into(),
        startup_exit: true,
        mosh_port: "60001:60009".into(),
        agent: true,
        ..Default::default()
    };
    let (program, args) = login::command(&p).unwrap();
    assert!(program.contains("ssh"));
    let has = |a: &str, b: &str| args.windows(2).any(|w| w == [a, b]);
    assert!(has("-p", "2200") && has("-J", "gate:23") && has("-i", "my key"));
    assert!(!args.contains(&"-A".into()));
    let command = args.last().unwrap();
    assert_eq!(args[args.len() - 2], "ann@web");
    assert!(command.contains("-p 60001:60009 "));
    assert!(command.ends_with(r"'echo \0047hi there\0047'"), "{command}");
    p.mosh_port = "1; id".into();
    assert!(login::command(&p).is_err());
    // Catalogs of version 0.8 do not have the field.
    let old: Profile = serde_json::from_str(r#"{"kind":"Mosh","host":"web"}"#).unwrap();
    assert_eq!(old.mosh_port, "");
}

/// A port on every address makes the Windows firewall ask the user for permission.
#[test]
fn local_ports_use_one_address() {
    let (events, inbox) = std::sync::mpsc::sync_channel(8);
    let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut net = super::Net {
        crypt: crypt(),
        events,
        servers: vec![server.local_addr().unwrap()],
        ports: vec![],
        failed: false,
    };
    assert!(net.route(false) && !net.route(false));
    assert!(net.route(true));
    for port in &net.ports {
        let local = port.socket.local_addr().unwrap();
        assert!(local.ip().is_loopback() && local.port() != 0);
    }
    // Answers to the earlier port still arrive. Forged ones do not.
    let old = net.ports[0].socket.local_addr().unwrap();
    server.send_to(b"forged packet of a stranger", old).unwrap();
    server
        .send_to(&crypt().server_seal(3, b"late"), old)
        .unwrap();
    let event = inbox.recv_timeout(std::time::Duration::from_secs(5));
    assert!(matches!(event, Ok(super::Event::Packet(3, t)) if t == b"late"));
    net.send(b"x");
    assert!(!net.failed);
}

/// A busy computer delivers the output of ssh long after ssh has ended.
#[test]
fn late_output_still_holds_the_key() {
    use std::{sync::mpsc, thread, time::Duration};
    let (output, shown) = mpsc::sync_channel(64);
    let (_keys, input) = mpsc::channel();
    let worker = crate::link::Worker { input, output };
    let (events, inbox) = mpsc::sync_channel(8);
    let late = events.clone();
    thread::spawn(move || {
        late.send(super::Event::Login(login::Event::End(0)))
            .unwrap();
        thread::sleep(Duration::from_millis(1000));
        let text = format!("Authenticated to x ([127.0.0.1]:22) using\r\nMOSH CONNECT 60001 {KEY}");
        let text = zeroize::Zeroizing::new(text.into_bytes());
        let _ = late.send(super::Event::Login(login::Event::Output(text)));
    });
    let p = Profile {
        host: "127.0.0.1".into(),
        ..Default::default()
    };
    // The program itself does not matter here.
    let program = if cfg!(windows) { "whoami" } else { "true" };
    let command = (program.to_owned(), vec![]);
    let found = super::log_in(&worker, &p, command, vec![], &events, &inbox, &mut (24, 80));
    let found = found.unwrap().unwrap();
    assert_eq!(found.servers, ["127.0.0.1:60001".parse().unwrap()]);
    drop(worker);
    assert!(!String::from_utf8_lossy(&shown.iter().flatten().collect::<Vec<_>>()).contains(KEY));
}
