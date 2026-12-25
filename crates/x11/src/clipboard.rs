//! Selections, and the exchange of text with the clipboard of this computer. A program gets
//! local text only while one of the X windows has the keyboard.
use super::{atoms::*, model::*, server::*, wire::*};
use std::time::Duration;

#[derive(Default)]
pub struct Clip {
    /// Text of this computer, while programs may read it.
    local: Option<String>,
    /// Text that a program put on the clipboard, so it does not come back as new.
    sent: Option<String>,
    fetch: Option<Fetch>,
    /// Selected text also goes to the clipboard.
    pub primary: bool,
}
struct Fetch {
    selection: u32,
    target: u32,
    data: Option<Vec<u8>>,
}
const MOST: usize = 16 << 20;

impl Clip {
    pub fn new(primary: bool) -> Self {
        Self {
            primary,
            ..Default::default()
        }
    }
}

impl Server {
    pub fn local_clipboard(&mut self, text: Option<String>) {
        let text = text.filter(|t| !t.is_empty() && t.len() <= MOST);
        if text.is_some() && text != self.clip.sent {
            // New text of this computer replaces what a program had copied.
            self.own(CLIPBOARD, HELPER, 0, self.now());
            self.clip.sent = None
        }
        self.clip.local = text
    }
    fn active(&self) -> bool {
        // A copy can finish just after the user went to another window.
        let left = |t: std::time::Instant| t.elapsed() < Duration::from_secs(2);
        self.rooted || self.wm.active != 0 || self.wm.left.is_some_and(left)
    }
    fn own(&mut self, atom: u32, window: u32, client: u32, time: u32) {
        let old = self.selections.get(&atom).copied();
        if let Some(o) = old.filter(|o| o.client != client || o.window != window) {
            let e = Ev::new(29, 0, &[F::L(time), F::L(o.window), F::L(atom)]);
            self.send(o.client, &e)
        }
        let s = Selection {
            window,
            client,
            time,
        };
        if window == 0 {
            self.selections.remove(&atom);
        } else {
            self.selections.insert(atom, s);
        }
        self.tell_selection(atom, 0, window, time)
    }
    fn tell_selection(&mut self, atom: u32, kind: u8, window: u32, time: u32) {
        let now = self.now();
        let to: Vec<(u32, u32)> = self
            .clients
            .iter()
            .flat_map(|(id, c)| c.selection_watch.iter().map(move |w| (*id, *w)))
            .filter(|(_, w)| w.1 == atom && w.2 & (1 << kind) != 0)
            .map(|(id, w)| (id, w.0))
            .collect();
        for (c, w) in to {
            let e = Ev::new(
                EXTENSIONS[3].1,
                kind,
                &[F::L(w), F::L(window), F::L(atom), F::L(now), F::L(time)],
            );
            self.send(c, &e)
        }
    }
    pub fn lose_selection(&mut self, atom: u32, kind: u8) {
        self.selections.remove(&atom);
        let now = self.now();
        self.tell_selection(atom, kind, 0, now)
    }

    /// Selection requests: 22 to 24.
    pub fn selection_request(&mut self, client: u32, op: u8, r: &mut R) -> Done {
        match op {
            22 => {
                let (window, atom, time) = (r.u32()?, r.u32()?, r.u32()?);
                self.atom(atom)?;
                if window != 0 {
                    self.window(window)?;
                }
                let now = self.now();
                let time = if time == 0 { now } else { time };
                let last = self.selections.get(&atom).map_or(0, |s| s.time);
                let managed = atom == WM_S0 && !self.rooted;
                if managed
                    || (now.wrapping_sub(time) as i32) < 0
                    || last != 0 && (time.wrapping_sub(last) as i32) < 0
                {
                    return Ok(());
                }
                self.own(atom, window, client, time);
                if window != 0 && (atom == CLIPBOARD || atom == PRIMARY && self.clip.primary) {
                    self.ask(atom, UTF8_STRING)
                }
            }
            23 => {
                let atom = r.u32()?;
                self.atom(atom)?;
                let w = self.selections.get(&atom).map_or(0, |s| s.window);
                self.reply(client, 0, |b| {
                    b.u32(w);
                })
            }
            _ => {
                let (to, atom, target) = (r.u32()?, r.u32()?, r.u32()?);
                let (property, time) = (r.u32()?, r.u32()?);
                self.window(to)?;
                self.atom(atom)?;
                self.atom(target)?;
                let owner = self.selections.get(&atom).copied();
                match owner {
                    Some(o) if o.client != 0 => {
                        let f = [time, o.window, to, atom, target, property].map(F::L);
                        self.send(o.client, &Ev::new(30, 0, &f))
                    }
                    _ => {
                        let ours = owner.is_some_and(|o| o.client == 0 && atom == CLIPBOARD)
                            || owner.is_none() && atom == PRIMARY;
                        let property = if property == 0 { target } else { property };
                        let done = ours && self.answer(to, target, property, owner);
                        let property = if done { property } else { 0 };
                        let f = [time, to, atom, target, property].map(F::L);
                        self.send(client, &Ev::new(31, 0, &f))
                    }
                }
            }
        }
        Ok(())
    }
    /// Give text of this computer to a program.
    fn answer(&mut self, to: u32, target: u32, property: u32, owner: Option<Selection>) -> bool {
        if !self.active() {
            return false;
        }
        let Some(text) = self.clip.local.clone() else {
            return false;
        };
        match target {
            TARGETS => {
                let list = [TARGETS, TIMESTAMP, UTF8_STRING, TEXT_PLAIN, STRING, TEXT];
                self.put_longs(to, property, ATOM, &list)
            }
            TIMESTAMP => {
                let t = owner.map_or(0, |o| o.time);
                self.put_longs(to, property, INTEGER, &[t])
            }
            UTF8_STRING | TEXT_PLAIN => {
                self.put(to, property, target, 8, text.replace("\r\n", "\n").into())
            }
            STRING | TEXT => {
                let b = text
                    .replace("\r\n", "\n")
                    .chars()
                    .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
                    .collect();
                self.put(to, property, STRING, 8, b)
            }
            _ => return false,
        }
        true
    }

    /// Ask the owner of a selection for its text.
    fn ask(&mut self, selection: u32, target: u32) {
        let Some(o) = self.selections.get(&selection).copied() else {
            return;
        };
        self.clip.fetch = Some(Fetch {
            selection,
            target,
            data: None,
        });
        let f = [o.time, o.window, HELPER, selection, target, CLIP_DATA].map(F::L);
        self.send(o.client, &Ev::new(30, 0, &f))
    }
    /// The owner answered with an event to the helper window.
    pub fn selection_answer(&mut self, selection: u32, property: u32) {
        let Some(f) = &mut self.clip.fetch else {
            return;
        };
        if f.selection != selection {
            return;
        }
        if property == 0 {
            if f.target == UTF8_STRING {
                self.ask(selection, STRING)
            } else {
                self.clip.fetch = None
            }
            return;
        }
        let Some(p) = self.take_answer() else { return };
        if p.ty == INCR {
            // Large text comes in pieces, each time the property is gone.
            if let Some(f) = &mut self.clip.fetch {
                f.data = Some(vec![])
            }
        } else {
            self.finish(p.data)
        }
    }
    fn take_answer(&mut self) -> Option<Prop> {
        let w = self.windows.get_mut(&HELPER)?;
        let i = w.props.iter().position(|p| p.0 == CLIP_DATA)?;
        let p = w.props.remove(i).1;
        self.props = self.props.saturating_sub(p.data.len());
        self.property_event(HELPER, CLIP_DATA, true);
        Some(p)
    }
    /// A program wrote to the helper window: the next piece of a long text.
    pub fn helper_written(&mut self) {
        if !self.clip.fetch.as_ref().is_some_and(|f| f.data.is_some()) {
            return;
        }
        let Some(p) = self.take_answer() else { return };
        let Some(data) = self.clip.fetch.as_mut().and_then(|f| f.data.as_mut()) else {
            return;
        };
        if p.data.is_empty() {
            let all = std::mem::take(data);
            return self.finish(all);
        }
        data.extend(p.data);
        if data.len() > MOST {
            self.clip.fetch = None
        }
    }
    fn finish(&mut self, data: Vec<u8>) {
        let Some(f) = self.clip.fetch.take() else {
            return;
        };
        if data.len() > MOST || !self.active() {
            return;
        }
        let text = if f.target == STRING {
            data.iter().map(|b| *b as char).collect()
        } else {
            String::from_utf8_lossy(&data).into_owned()
        };
        let text = text.trim_end_matches('\0').to_owned();
        if text.is_empty() {
            return;
        }
        self.clip.sent = Some(text.clone());
        self.host.run(Cmd::Clipboard(text))
    }
}
