//! Shared framebuffer: the reader thread draws, the UI uploads the changed areas.
use anyhow::{ensure, Result};
use eframe::egui::{Color32, ColorImage};

pub const MAX_SIDE: usize = 16384;
const MAX_BYTES: usize = 512 << 20;
const MAX_DIRTY: usize = 48;

/// Red, green, blue and an unused byte, as requested from the server.
pub type Pixel = [u8; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}
impl Area {
    pub fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Self { x, y, w, h }
    }
    fn right(self) -> usize {
        self.x + self.w
    }
    fn bottom(self) -> usize {
        self.y + self.h
    }
    fn contains(self, other: Self) -> bool {
        self.clip(other) == Some(other)
    }
    pub fn clip(self, other: Self) -> Option<Self> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let (right, bottom) = (
            self.right().min(other.right()),
            self.bottom().min(other.bottom()),
        );
        (x < right && y < bottom).then(|| Self::new(x, y, right - x, bottom - y))
    }
    fn union(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }
}

pub struct Cursor {
    pub hot: [usize; 2],
    pub image: ColorImage,
}

#[derive(Default)]
pub struct Screen {
    pub w: usize,
    pub h: usize,
    px: Vec<Pixel>,
    dirty: Vec<Area>,
    /// Changes with every new size.
    pub epoch: u64,
    /// The first screen as the server described it. Set when the size can be changed.
    pub first: Option<[u8; 16]>,
    pub cursor: Option<Cursor>,
    pub cursor_epoch: u64,
    /// Encodings that the server really used.
    #[cfg(test)]
    pub used: std::collections::BTreeSet<i32>,
}
impl Screen {
    pub fn resize(&mut self, w: usize, h: usize) -> Result<()> {
        ensure!(
            w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE && w * h * 4 <= MAX_BYTES,
            "The server reported an unsupported screen size of {w} x {h}"
        );
        // Zeroed memory is only committed by the system when it is drawn to.
        self.px = Vec::new();
        self.px = vec![[0; 4]; w * h];
        (self.w, self.h) = (w, h);
        self.epoch += 1;
        self.dirty.clear();
        self.mark(Area::new(0, 0, w, h));
        Ok(())
    }
    pub fn check(&self, x: usize, y: usize, w: usize, h: usize) -> Result<Area> {
        ensure!(
            x + w <= self.w && y + h <= self.h,
            "The server sent a picture outside the screen"
        );
        Ok(Area::new(x, y, w, h))
    }
    pub fn mark(&mut self, area: Area) {
        if area.w == 0 || area.h == 0 || self.dirty.iter().any(|a| a.contains(area)) {
            return;
        }
        if let Some(last) = self.dirty.last_mut() {
            if last.x == area.x && last.w == area.w && last.bottom() == area.y {
                last.h += area.h;
                return;
            }
        }
        self.dirty.retain(|a| !area.contains(*a));
        self.dirty.push(area);
        if self.dirty.len() > MAX_DIRTY {
            let all = self.dirty.drain(..).reduce(Area::union);
            self.dirty.extend(all);
        }
    }
    pub fn take_dirty(&mut self) -> Vec<Area> {
        std::mem::take(&mut self.dirty)
    }
    /// `area` must come from `check` and `pixels` must hold exactly its size.
    pub fn put(&mut self, area: Area, pixels: &[Pixel]) {
        if area.w == 0 {
            return;
        }
        for (row, line) in pixels.chunks_exact(area.w).take(area.h).enumerate() {
            let at = (area.y + row) * self.w + area.x;
            self.px[at..at + area.w].copy_from_slice(line);
        }
    }
    pub fn fill(&mut self, area: Area, color: Pixel) {
        for row in area.y..area.bottom() {
            self.px[row * self.w + area.x..][..area.w].fill(color);
        }
    }
    pub fn copy(&mut self, from: Area, to: Area) {
        let mut line = |row: usize| {
            let at = (from.y + row) * self.w + from.x;
            self.px
                .copy_within(at..at + from.w, (to.y + row) * self.w + to.x);
        };
        if to.y > from.y {
            (0..from.h).rev().for_each(&mut line)
        } else {
            (0..from.h).for_each(&mut line)
        }
    }
    pub fn image(&self, area: Area) -> ColorImage {
        let mut pixels = Vec::with_capacity(area.w * area.h);
        for row in area.y..area.bottom() {
            pixels.extend(
                self.px[row * self.w + area.x..][..area.w]
                    .iter()
                    .map(|p| Color32::from_rgb(p[0], p[1], p[2])),
            );
        }
        ColorImage {
            size: [area.w, area.h],
            pixels,
        }
    }
    pub fn rgb(&self) -> Vec<u8> {
        self.px.iter().flat_map(|p| [p[0], p[1], p[2]]).collect()
    }
    #[cfg(test)]
    pub fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let p = self.px[y * self.w + x];
        [p[0], p[1], p[2]]
    }
}
