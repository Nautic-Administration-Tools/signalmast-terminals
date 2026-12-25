//! The picture: four colored quarters, a grid, the size in figures, and a mark for every click
//! and key, so that a capture of the client proves the whole round trip.
use crate::Log;
use ironrdp_displaycontrol::pdu::DisplayControlMonitorLayout;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_server::{
    BitmapUpdate, DesktopSize, DisplayContext, DisplayUpdate, PixelFormat, RdpServerDisplay,
    RdpServerDisplayUpdates, ServerResult,
};
use serde_json::json;
use std::{
    num::{NonZeroU16, NonZeroUsize},
    sync::{Arc, Mutex},
};
use tokio::sync::Notify;

/// Figures 0 to 9 and x in 3 by 5 dots.
const FIGURES: [u16; 11] = [
    0o75557, 0o26227, 0o71747, 0o71717, 0o55711, 0o74717, 0o74757, 0o71111, 0o75757, 0o75717,
    0o05250,
];

struct State {
    size: DesktopSize,
    resize: bool,
    full: bool,
    clicks: Vec<(u16, u16)>,
    keys: Vec<u8>,
}
pub struct Screen {
    log: Log,
    state: Mutex<State>,
    changed: Notify,
}
impl Screen {
    pub fn new(log: Log) -> Self {
        Self {
            log,
            state: Mutex::new(State {
                size: DesktopSize {
                    width: 1024,
                    height: 768,
                },
                resize: false,
                full: true,
                clicks: vec![],
                keys: vec![],
            }),
            changed: Notify::new(),
        }
    }
    fn change(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
        self.changed.notify_one()
    }
    pub fn click(&self, x: u16, y: u16) {
        self.change(|s| {
            s.clicks.push((x, y));
            s.full = true
        })
    }
    pub fn key(&self, code: u8) {
        self.change(|s| {
            s.keys.push(code);
            s.full = true
        })
    }
}
impl State {
    fn draw(&self) -> DisplayUpdate {
        let (w, h) = (self.size.width as usize, self.size.height as usize);
        let mut data = vec![255u8; w * h * 4];
        let mut fill = |x: usize, y: usize, fw: usize, fh: usize, c: [u8; 3]| {
            for row in y.min(h)..(y + fh).min(h) {
                for col in x.min(w)..(x + fw).min(w) {
                    data[(row * w + col) * 4..][..3].copy_from_slice(&c)
                }
            }
        };
        // Blue, green, red.
        let (mx, my) = (w / 2, h / 2);
        fill(0, 0, mx, my, [60, 60, 190]);
        fill(mx, 0, w - mx, my, [70, 150, 50]);
        fill(0, my, mx, h - my, [190, 100, 40]);
        fill(mx, my, w - mx, h - my, [40, 170, 210]);
        for x in (0..w).step_by(100) {
            fill(x, 0, 1, h, [230; 3])
        }
        for y in (0..h).step_by(100) {
            fill(0, y, w, 1, [230; 3])
        }
        let text = format!("{w}x{h}");
        let (dot, left) = (8, mx.saturating_sub(text.len() * 16));
        for (i, c) in text.chars().enumerate() {
            let f = FIGURES[c.to_digit(10).map_or(10, |d| d as usize)];
            for bit in 0..15 {
                if f >> (14 - bit) & 1 == 1 {
                    let (col, row) = (bit % 3, bit / 3);
                    fill(
                        left + i * 32 + col * dot,
                        my - 20 + row * dot,
                        dot,
                        dot,
                        [255; 3],
                    )
                }
            }
        }
        for &(x, y) in &self.clicks {
            let at = |n: u16| (n as usize).saturating_sub(8);
            fill(at(x), at(y), 16, 16, [255, 0, 255])
        }
        for (i, k) in self.keys.iter().enumerate() {
            fill(10 + i * 14, h - 30, 10, 20, [*k, 255 - *k, 255])
        }
        let size = |n| NonZeroU16::new(n).expect("a size within the limits");
        DisplayUpdate::Bitmap(BitmapUpdate {
            x: 0,
            y: 0,
            width: size(self.size.width),
            height: size(self.size.height),
            format: PixelFormat::BgrA32,
            data: data.into(),
            stride: NonZeroUsize::new(w * 4).expect("a size within the limits"),
        })
    }
}

pub struct Display(pub Arc<Screen>);
struct Updates(Arc<Screen>);
#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Updates {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        loop {
            {
                let mut s = self.0.state.lock().unwrap();
                if std::mem::take(&mut s.resize) {
                    s.full = true;
                    return Ok(Some(DisplayUpdate::Resize(s.size)));
                }
                if std::mem::take(&mut s.full) {
                    return Ok(Some(s.draw()));
                }
            }
            self.0.changed.notified().await
        }
    }
}
#[async_trait::async_trait]
impl RdpServerDisplay for Display {
    async fn size(&mut self) -> DesktopSize {
        self.0.state.lock().unwrap().size
    }
    async fn request_initial_size(&mut self, size: DesktopSize) -> DesktopSize {
        self.0
            .log
            .put("size", json!({ "size": [size.width, size.height] }));
        self.0.change(|s| {
            s.size = size;
            s.resize = false;
            s.clicks.clear();
            s.keys.clear()
        });
        size
    }
    async fn updates(
        &mut self,
        _: DisplayContext,
    ) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        self.0.change(|s| s.full = true);
        self.0.log.put("picture", json!({}));
        Ok(Box::new(Updates(self.0.clone())))
    }
    fn request_layout(&mut self, layout: DisplayControlMonitorLayout) {
        let (w, h) = layout.desktop_size();
        let m = &layout.monitors()[0];
        self.0.log.put(
            "layout",
            json!({
                "size": [w, h],
                "monitors": layout.monitors().len(),
                "desktop_scale": m.desktop_scale_factor(),
                "device_scale": m.device_scale_factor().map(|d| d.value()),
                "millimeters": m.physical_dimensions().map(|(w, h)| [w, h]),
            }),
        );
        if let (Ok(width @ 200..=8192), Ok(height @ 200..=8192)) =
            (u16::try_from(w), u16::try_from(h))
        {
            self.0.change(|s| {
                s.size = DesktopSize { width, height };
                s.resize = true
            })
        }
    }
    fn request_redraw(&mut self, _: InclusiveRectangle) {
        self.0.change(|s| s.full = true)
    }
}
