//! Search through the screen and its scrollback. Lines that can no longer change are read once.
use super::core::{Core, Point};

/// Lines read per frame while the screen is locked.
const STEP: usize = 1500;
const LIMIT: usize = 100_000;
pub type Span = (Point, Point);

#[derive(Default)]
pub struct Find {
    pub open: bool,
    pub query: String,
    pub case: bool,
    pub focus: bool,
    pub matches: Vec<Span>,
    pub current: Option<Span>,
    applied: (String, bool, bool),
    generation: u64,
    /// Everything before this line has been read and is final.
    settled: u64,
    next: u64,
    done: bool,
    seek: bool,
    stale: bool,
}
impl Find {
    /// Read more lines. Returns true when another call is needed.
    pub fn update(&mut self, core: &mut Core, generation: u64) -> bool {
        let wanted = (
            self.query.clone(),
            self.case,
            core.screen().alternate_screen(),
        );
        let first = core.first();
        if std::mem::take(&mut self.stale) || self.applied != wanted {
            if (&self.applied.0, self.applied.1) != (&wanted.0, wanted.1) {
                self.seek = true;
                self.current = None;
            }
            self.applied = wanted;
            self.matches.clear();
            self.settled = first;
            self.next = first;
            self.done = false;
        } else if self.generation != generation {
            self.done = false;
            self.settled = self.settled.clamp(first, core.top().max(first));
            let gone = self.matches.partition_point(|m| m.0 .0 < first);
            self.matches.drain(..gone);
            let kept = self.matches.partition_point(|m| m.0 .0 < self.settled);
            self.matches.truncate(kept);
            self.next = self.settled;
        }
        self.generation = generation;
        if self.done {
            return false;
        }
        let needle = fold(self.query.chars(), self.case);
        if needle.is_empty() {
            self.done = true;
            return false;
        }
        let end = core.end();
        let budget = self.next + STEP as u64;
        while self.next < end && self.next < budget {
            let line = core.logical(self.next, 100);
            if line.end == self.next {
                break;
            }
            let chars = fold(line.chars.iter().copied(), self.case);
            for i in search(&chars, &needle) {
                if self.matches.len() < LIMIT {
                    self.matches
                        .push((line.at[i], line.at[i + needle.len() - 1]));
                }
            }
            self.next = line.end;
            if self.next <= core.top() {
                self.settled = self.next;
            }
        }
        self.done = self.next >= end;
        if self.done && std::mem::take(&mut self.seek) {
            self.current = self.matches.last().copied();
            self.show(core);
        }
        !self.done
    }
    /// Resizing can join or cut lines, so read everything again.
    pub fn reset(&mut self) {
        self.stale = true;
    }
    pub fn index(&self) -> Option<usize> {
        let current = self.current?;
        self.matches.binary_search(&current).ok()
    }
    pub fn step(&mut self, core: &mut Core, forward: bool) {
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        let i = match self.current {
            None => n - 1,
            Some(current) if forward => self.matches.partition_point(|m| *m <= current) % n,
            Some(current) => (self.matches.partition_point(|m| *m < current) + n - 1) % n,
        };
        self.current = Some(self.matches[i]);
        self.show(core);
    }
    fn show(&self, core: &mut Core) {
        if let Some((start, _)) = self.current {
            core.reveal(start.0);
        }
    }
}
/// One character stays one character, so positions still match the cells.
fn fold(chars: impl Iterator<Item = char>, case: bool) -> Vec<char> {
    chars
        .map(|c| {
            if case {
                c
            } else {
                c.to_lowercase().next().unwrap_or(c)
            }
        })
        .collect()
}
fn search(text: &[char], needle: &[char]) -> Vec<usize> {
    let mut found = vec![];
    let mut i = 0;
    while i + needle.len() <= text.len() {
        if text[i] == needle[0] && text[i..i + needle.len()] == *needle {
            found.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    found
}
