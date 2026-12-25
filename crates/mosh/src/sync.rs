//! State synchronization. Both sides number their states. A packet moves the other side from a
//! state it is known or expected to have to the newest one, so lost packets are never repeated
//! as such and old ones do no harm. No sockets or clocks here: the caller passes both.
use super::{
    screen::View,
    wire::{self, Action, Assembly, Crypt, Instruction, SHUTDOWN, VERSION},
};
use std::{collections::VecDeque, sync::Arc};

/// Milliseconds since the session started.
pub type Time = u64;

const MIN_INTERVAL: Time = 20;
const MAX_INTERVAL: Time = 250;
const HEARTBEAT: Time = 3000;
const ACK_DELAY: Time = 100;
/// Keys typed together travel together.
const GATHER: Time = 8;
/// Stop repeating data after this silence. Heartbeats carry it until the network is back.
const ACTIVE: Time = 10_000;
const SHUTDOWN_TRIES: u32 = 16;
const MAX_STATES: usize = 32;
/// Unconfirmed input in flight. The rest of a large paste waits.
const WINDOW: usize = 16 * 1024;
const PIECE: usize = 1024;

/// Round trip estimate as in RFC 6298, with the limits of mosh.
pub struct Rtt {
    smooth: f64,
    variation: f64,
    known: bool,
}
impl Rtt {
    fn add(&mut self, sample: f64) {
        if self.known {
            self.variation = 0.75 * self.variation + 0.25 * (self.smooth - sample).abs();
            self.smooth = 0.875 * self.smooth + 0.125 * sample;
        } else {
            (self.smooth, self.variation, self.known) = (sample, sample / 2., true);
        }
    }
    fn timeout(&self) -> Time {
        ((self.smooth + 4. * self.variation).ceil() as Time).clamp(50, 1000)
    }
    fn interval(&self) -> Time {
        ((self.smooth / 2.).ceil() as Time).clamp(MIN_INTERVAL, MAX_INTERVAL)
    }
}

struct Sent {
    num: u64,
    at: Time,
    /// Number of actions in this state, counted from the start of the session.
    end: u64,
}
struct State {
    num: u64,
    view: View,
}

pub struct Session {
    crypt: Arc<Crypt>,
    seq: u64,
    fragment: u64,

    expected: u64,
    /// Timestamp of the server to return, and when it arrived.
    stamp: Option<(u16, Time)>,
    pub rtt: Rtt,
    pub heard: Option<Time>,
    parts: Assembly,

    actions: VecDeque<Action>,
    /// Actions before the first one in `actions`.
    base: u64,
    sent: VecDeque<Sent>,
    /// Which actions each state had, until the server shows their effect.
    history: VecDeque<(u64, u64)>,
    gather: Option<Time>,
    next_ack: Time,
    owes_ack: bool,
    closing: Option<u32>,

    states: Vec<State>,
    ack: u64,
}

impl Session {
    pub fn new(crypt: Arc<Crypt>, view: View, now: Time) -> Self {
        Self {
            crypt,
            seq: 0,
            fragment: 0,
            expected: 0,
            stamp: None,
            rtt: Rtt {
                smooth: 1000.,
                variation: 500.,
                known: false,
            },
            heard: None,
            parts: Assembly::default(),
            actions: VecDeque::new(),
            base: 0,
            sent: [Sent {
                num: 0,
                at: now,
                end: 0,
            }]
            .into(),
            history: VecDeque::new(),
            gather: None,
            next_ack: now,
            owes_ack: false,
            closing: None,
            states: vec![State { num: 0, view }],
            ack: 0,
        }
    }

    /// The newest screen of the server.
    pub fn view(&self) -> &View {
        // There is always at least one state.
        &self.states[self.states.len() - 1].view
    }
    /// Smoothed round trip time in milliseconds, when measured.
    pub fn delay(&self) -> Option<f64> {
        self.rtt.known.then_some(self.rtt.smooth)
    }

    /// Queue input. Returns its position, to compare with [`Session::echoed`].
    pub fn keys(&mut self, bytes: &[u8]) -> u64 {
        for mut piece in bytes.chunks(PIECE) {
            let covered = self.sent.back().map_or(0, |s| s.end);
            if self.end() > covered {
                if let Some(Action::Keys(last)) = self.actions.back_mut() {
                    let room = PIECE.saturating_sub(last.len()).min(piece.len());
                    last.extend_from_slice(&piece[..room]);
                    piece = &piece[room..];
                }
            }
            if !piece.is_empty() {
                self.actions.push_back(Action::Keys(piece.to_vec()));
            }
        }
        self.end()
    }
    pub fn resize(&mut self, rows: u16, cols: u16) {
        let covered = self.sent.back().map_or(0, |s| s.end);
        let new = Action::Resize { rows, cols };
        let unsent = self.end() > covered;
        match self.actions.back_mut() {
            Some(old @ Action::Resize { .. }) if unsent => *old = new,
            _ => self.actions.push_back(new),
        }
    }
    fn len(&self) -> u64 {
        self.actions.len() as u64
    }
    fn end(&self) -> u64 {
        self.base + self.len()
    }
    /// Actions whose effect is on the newest screen.
    pub fn echoed(&self) -> u64 {
        let shown = self.view().echo;
        let last = self.history.iter().rev().find(|(num, _)| *num <= shown);
        last.map_or(0, |(_, end)| *end)
    }

    /// End the session. The server closes its shell.
    pub fn close(&mut self) {
        self.closing.get_or_insert(0);
    }
    /// The server confirmed the end, or never will.
    pub fn closed(&self) -> bool {
        self.sent[0].num == SHUTDOWN || self.closing.is_some_and(|n| n >= SHUTDOWN_TRIES)
    }
    /// The server ended the session.
    pub fn ended(&self) -> bool {
        self.ack == SHUTDOWN
    }
    /// Send something at this time at the latest, for example after the network changed.
    pub fn nudge(&mut self, at: Time) {
        self.next_ack = self.next_ack.min(at);
    }

    /// Position up to which the next packet may carry actions.
    fn goal(&self) -> u64 {
        let mut size = 0;
        let mut goal = self.base;
        for action in &self.actions {
            size += match action {
                Action::Keys(k) => k.len(),
                Action::Resize { .. } => 8,
            };
            if size > WINDOW && goal > self.base {
                break;
            }
            goal += 1;
        }
        goal
    }
    /// The newest state that the server probably has.
    fn assumed(&self, now: Time) -> usize {
        let patience = self.rtt.timeout() + ACK_DELAY;
        let fresh = self.sent.iter().skip(1);
        fresh
            .take_while(|s| now.saturating_sub(s.at) < patience)
            .count()
    }
    fn next_send(&self, now: Time) -> Option<Time> {
        let back = self.sent.back()?;
        let goal = self.goal();
        let active = self.heard.is_none_or(|t| t + ACTIVE > now);
        if self.closing.is_some() {
            Some(back.at + self.rtt.interval()).filter(|_| back.num == SHUTDOWN)
        } else if back.end != goal {
            Some((self.gather.unwrap_or(now) + GATHER).max(back.at + self.rtt.interval()))
        } else if !active {
            None
        } else if self.sent[self.assumed(now)].end != goal {
            Some(back.at + self.rtt.interval())
        } else if self.sent[0].end != goal {
            Some(back.at + self.rtt.timeout() + ACK_DELAY)
        } else {
            None
        }
    }
    /// When [`Session::poll`] must run again.
    pub fn deadline(&self, now: Time) -> Time {
        if self.closing.is_some() && self.sent.back().is_some_and(|s| s.num != SHUTDOWN) {
            return now;
        }
        self.next_send(now).unwrap_or(Time::MAX).min(self.next_ack)
    }

    /// Datagrams to send now.
    pub fn poll(&mut self, now: Time) -> Vec<Vec<u8>> {
        if self.owes_ack {
            self.next_ack = self.next_ack.min(now + ACK_DELAY);
        }
        let goal = self.goal();
        if self.sent.back().is_some_and(|s| s.end != goal) {
            self.gather.get_or_insert(now);
        }
        if self.deadline(now) > now {
            return vec![];
        }
        let (assumed, back) = (self.assumed(now), self.sent.len() - 1);
        let same = self.sent[back].end == goal;
        let nothing = self.sent[assumed].end == goal;
        let num = match self.closing {
            Some(_) => SHUTDOWN,
            // A heartbeat needs its own number, or the server would not confirm it.
            None if same && !nothing => self.sent[back].num,
            None => self.sent[back].num + 1,
        };
        if let Some(tries) = &mut self.closing {
            *tries += 1;
        }
        if self.sent[back].num == num {
            self.sent[back].at = now;
        } else {
            self.sent.push_back(Sent {
                num,
                at: now,
                end: goal,
            });
            self.history.push_back((num, goal));
        }
        // From a confirmed state the diff always applies, so prefer that when it costs little.
        let mut from = assumed;
        let mut diff = self.diff(from, goal);
        let safe = self.diff(0, goal);
        if safe.len() <= diff.len() + 100 && safe.len() < 1000 {
            (from, diff) = (0, safe);
        }
        let packet = Instruction {
            version: VERSION,
            old: self.sent[from].num,
            new: num,
            ack: self.ack,
            throwaway: self.sent[0].num,
            diff,
        };
        if self.sent.len() > MAX_STATES {
            // The oldest is confirmed, and the newest ones may still be.
            self.sent.remove(MAX_STATES / 2);
        }
        while self.history.len() > 1024 {
            self.history.pop_front();
        }
        self.gather = None;
        self.owes_ack = false;
        self.next_ack = now + HEARTBEAT;
        self.pack(&packet, now)
    }
    fn diff(&self, from: usize, goal: u64) -> Vec<u8> {
        let skip = self.sent[from].end.saturating_sub(self.base) as usize;
        let count = goal.saturating_sub(self.sent[from].end) as usize;
        wire::encode_actions(self.actions.iter().skip(skip).take(count))
    }
    fn pack(&mut self, packet: &Instruction, now: Time) -> Vec<Vec<u8>> {
        let mut random = [0u8; 17];
        let _ = getrandom::fill(&mut random);
        let chaff = usize::from(random[16] % 17);
        self.fragment += 1;
        let parts = wire::split(self.fragment, &packet.encode(&random[..chaff]));
        parts
            .into_iter()
            .map(|part| {
                let reply = match self.stamp.take() {
                    Some((stamp, at)) if now.saturating_sub(at) < 1000 => {
                        stamp.wrapping_add((now - at) as u16)
                    }
                    _ => u16::MAX,
                };
                // The largest value means that there is no timestamp.
                let sent = match now as u16 {
                    u16::MAX => 0,
                    n => n,
                };
                let text = [&sent.to_be_bytes()[..], &reply.to_be_bytes(), &part].concat();
                self.seq += 1;
                self.crypt.seal(self.seq - 1, &text)
            })
            .collect()
    }

    /// Handle a decrypted packet. Returns true when there is a new screen.
    pub fn receive(&mut self, seq: u64, packet: &[u8], now: Time) -> bool {
        let Some((stamp, reply, part)) = wire::stamps(packet) else {
            return false;
        };
        self.heard = Some(now);
        // Late packets still count, but not for timing.
        if seq >= self.expected {
            self.expected = seq + 1;
            if stamp != u16::MAX {
                self.stamp = Some((stamp, now));
            }
            if reply != u16::MAX {
                let sample = (now as u16).wrapping_sub(reply);
                if sample < 5000 {
                    self.rtt.add(f64::from(sample));
                }
            }
        }
        let Some(message) = self.parts.add(part) else {
            return false;
        };
        match Instruction::decode(&message) {
            Ok(i) if i.version == VERSION => self.apply(i),
            _ => false,
        }
    }
    fn apply(&mut self, i: Instruction) -> bool {
        if self.sent.iter().any(|s| s.num == i.ack) {
            while self.sent[0].num < i.ack {
                self.sent.pop_front();
            }
            let confirmed = self.sent[0].end;
            while self.base < confirmed && self.actions.pop_front().is_some() {
                self.base += 1;
            }
        }
        if self.states.iter().any(|s| s.num == i.new) {
            // The server repeats a state when our confirmation was lost.
            self.owes_ack |= !i.diff.is_empty() || i.new == SHUTDOWN;
            return false;
        }
        let Some(base) = self.states.iter().find(|s| s.num == i.old) else {
            return false;
        };
        let view = if i.diff.is_empty() {
            base.view.clone()
        } else {
            match wire::decode_host(&i.diff) {
                Ok(diff) => base.view.apply(diff),
                Err(_) => return false,
            }
        };
        let newest = self.states[self.states.len() - 1].num;
        if self.states.len() >= MAX_STATES && i.new < newest {
            return false;
        }
        self.states.retain(|s| s.num >= i.throwaway);
        if self.states.len() >= MAX_STATES {
            self.states.remove(1);
        }
        let at = self.states.partition_point(|s| s.num < i.new);
        self.states.insert(at, State { num: i.new, view });
        self.owes_ack |= !i.diff.is_empty();
        if at + 1 != self.states.len() {
            return false;
        }
        self.ack = i.new;
        if i.new == SHUTDOWN {
            self.next_ack = 0;
        }
        let shown = self.view().echo;
        while self.history.get(1).is_some_and(|(num, _)| *num <= shown) {
            self.history.pop_front();
        }
        true
    }
}
