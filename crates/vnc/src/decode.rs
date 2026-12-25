//! Framebuffer updates. All lengths come from the server and are checked before use.
use super::{
    lock,
    screen::{Area, Cursor, Pixel, Screen},
};
use anyhow::{bail, ensure, Context, Result};
use eframe::egui::{Color32, ColorImage};
use flate2::{Decompress, FlushDecompress};
use image::ImageDecoder;
use std::{
    io::{self, BufReader, Read},
    sync::Mutex,
};

const RAW: i32 = 0;
const COPY_RECT: i32 = 1;
const RRE: i32 = 2;
const HEXTILE: i32 = 5;
const TIGHT: i32 = 7;
const ZRLE: i32 = 16;
const DESKTOP_SIZE: i32 = -223;
const LAST_RECT: i32 = -224;
const CURSOR: i32 = -239;
const DESKTOP_NAME: i32 = -307;
const EXTENDED_DESKTOP_SIZE: i32 = -308;
const EXTENDED_CLIPBOARD: i32 = 0xC0A1_E5CEu32 as i32;
const JPEG_QUALITY_8: i32 = -24;
const COMPRESSION_2: i32 = -254;

/// Preferred first.
pub const ENCODINGS: [i32; 14] = [
    COPY_RECT,
    TIGHT,
    ZRLE,
    HEXTILE,
    RRE,
    RAW,
    JPEG_QUALITY_8,
    COMPRESSION_2,
    CURSOR,
    DESKTOP_SIZE,
    EXTENDED_DESKTOP_SIZE,
    LAST_RECT,
    DESKTOP_NAME,
    EXTENDED_CLIPBOARD,
];
const MAX_CURSOR: usize = 1024;
const MAX_JPEG_PIXELS: usize = 4096 * 4096;
const MAX_NAME: usize = 1 << 20;

pub fn u8(r: &mut impl Read) -> Result<u8> {
    let mut b = [0; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}
pub fn u16(r: &mut impl Read) -> Result<u16> {
    let mut b = [0; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}
pub fn u32(r: &mut impl Read) -> Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}
fn pixel(r: &mut impl Read) -> Result<Pixel> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(b)
}
/// ZRLE and Tight leave out the unused byte.
fn short_pixel(r: &mut impl Read) -> Result<Pixel> {
    let mut b = [0; 4];
    r.read_exact(&mut b[..3])?;
    Ok(b)
}
/// Memory grows with the data that arrives, not with the length the server claims.
pub fn bytes(r: &mut impl Read, len: usize, max: usize) -> Result<Vec<u8>> {
    ensure!(len <= max, "The server sent a block that is too large");
    let mut data = Vec::new();
    r.take(len as u64).read_to_end(&mut data)?;
    if data.len() < len {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    Ok(data)
}
pub fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Reads one compressed block. The stream state lives on for the next block.
struct Inflate<'a> {
    stream: &'a mut Decompress,
    input: &'a [u8],
}
impl Inflate<'_> {
    /// Returns the bytes taken and the bytes made.
    fn step(&mut self, out: &mut [u8]) -> io::Result<(usize, usize)> {
        let (used, made) = (self.stream.total_in(), self.stream.total_out());
        self.stream
            .decompress(self.input, out, FlushDecompress::Sync)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "damaged compressed data"))?;
        let used = (self.stream.total_in() - used) as usize;
        self.input = &self.input[used..];
        Ok((used, (self.stream.total_out() - made) as usize))
    }
    /// Feed the rest, such as flush markers, so the stream is ready for the next block.
    fn finish(mut self) -> Result<()> {
        let mut scratch = [0; 4096];
        let mut extra = 0;
        loop {
            let (used, made) = self.step(&mut scratch)?;
            extra += made;
            ensure!(extra <= 65536, "The server sent too much compressed data");
            if (used, made) == (0, 0) {
                return Ok(());
            }
        }
    }
}
impl Read for Inflate<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            match self.step(out)? {
                (0, 0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "compressed data ended early",
                    ))
                }
                (_, 0) => {}
                (_, made) => return Ok(made),
            }
        }
    }
}

#[derive(Default)]
pub struct Update {
    pub resized: bool,
    pub name: Option<String>,
    /// The status code of a size request that failed.
    pub refused: Option<u16>,
}

pub struct Decoder {
    zrle: Decompress,
    tight: [Decompress; 4],
}
impl Default for Decoder {
    fn default() -> Self {
        Self {
            zrle: Decompress::new(true),
            tight: std::array::from_fn(|_| Decompress::new(true)),
        }
    }
}
impl Decoder {
    /// Decode one FramebufferUpdate after its message type byte. `tick` runs per rectangle.
    pub fn update(
        &mut self,
        r: &mut impl Read,
        screen: &Mutex<Screen>,
        tick: &mut dyn FnMut(),
    ) -> Result<Update> {
        let mut result = Update::default();
        u8(r)?;
        let count = u16(r)?;
        let mut done = 0;
        // 65535 means that a LastRect marker ends the update.
        while count == u16::MAX || done < count {
            done = done.wrapping_add(1);
            let [x, y, w, h] = [u16(r)?, u16(r)?, u16(r)?, u16(r)?].map(usize::from);
            let encoding = u32(r)? as i32;
            #[cfg(test)]
            lock(screen).used.insert(encoding);
            match encoding {
                LAST_RECT => break,
                DESKTOP_SIZE => {
                    lock(screen).resize(w, h)?;
                    result.resized = true;
                }
                EXTENDED_DESKTOP_SIZE => {
                    let screens = u8(r)? as usize;
                    let layout = bytes(r, 3 + 16 * screens, 4096)?;
                    let mut s = lock(screen);
                    // Only servers that can change their size send this.
                    s.first = Some(layout[3..].first_chunk().copied().unwrap_or_default());
                    if x == 1 && y != 0 {
                        result.refused = Some(y as u16);
                    }
                    // Reason 1 with a status answers a resize request that failed.
                    if (x != 1 || y == 0) && (w, h) != (s.w, s.h) {
                        s.resize(w, h)?;
                        result.resized = true;
                    }
                }
                DESKTOP_NAME => {
                    let len = u32(r)? as usize;
                    result.name = Some(text(&bytes(r, len, MAX_NAME)?));
                }
                CURSOR => cursor(r, screen, [x, y], w, h)?,
                _ => {
                    let area = lock(screen).check(x, y, w, h)?;
                    match encoding {
                        RAW => raw(r, screen, area),
                        COPY_RECT => copy_rect(r, screen, area),
                        RRE => rre(r, screen, area),
                        HEXTILE => hextile(r, screen, area),
                        TIGHT => self.tight(r, screen, area),
                        ZRLE => self.zrle(r, screen, area),
                        _ => bail!("The server used the unsupported encoding {encoding}"),
                    }
                    .context("Could not read the remote picture")?;
                }
            }
            tick();
        }
        Ok(result)
    }

    fn zrle(&mut self, r: &mut impl Read, screen: &Mutex<Screen>, area: Area) -> Result<()> {
        let len = u32(r)? as usize;
        let data = bytes(r, len, area.w * area.h * 5 + (1 << 20))?;
        let mut z = BufReader::with_capacity(
            8192,
            Inflate {
                stream: &mut self.zrle,
                input: &data,
            },
        );
        let mut tile = [[0; 4]; 64 * 64];
        let mut row = [0; 32];
        let mut raw = [0; 64 * 64 * 3];
        for t in tiles(area, 64) {
            let tile = &mut tile[..t.w * t.h];
            let kind = u8(&mut z)?;
            let mut palette = [[0; 4]; 128];
            let colors = match kind {
                1 => 1,
                2..=16 => kind as usize,
                130..=255 => kind as usize - 128,
                _ => 0,
            };
            for color in &mut palette[..colors] {
                *color = short_pixel(&mut z)?;
            }
            match kind {
                0 => {
                    let raw = &mut raw[..tile.len() * 3];
                    z.read_exact(raw)?;
                    for (p, d) in tile.iter_mut().zip(raw.chunks_exact(3)) {
                        *p = [d[0], d[1], d[2], 0];
                    }
                }
                1 => tile.fill(palette[0]),
                2..=16 => {
                    let bits = match colors {
                        2 => 1,
                        3..=4 => 2,
                        _ => 4,
                    };
                    let row = &mut row[..(t.w * bits).div_ceil(8)];
                    for line in tile.chunks_exact_mut(t.w) {
                        z.read_exact(row)?;
                        for (i, p) in line.iter_mut().enumerate() {
                            let at = i * bits;
                            let index =
                                row[at / 8] >> (8 - bits - at % 8) & ((1u16 << bits) - 1) as u8;
                            ensure!((index as usize) < colors, "Invalid palette color");
                            *p = palette[index as usize];
                        }
                    }
                }
                128 | 130..=255 => {
                    let mut at = 0;
                    while at < tile.len() {
                        let (color, run) = if kind == 128 {
                            (short_pixel(&mut z)?, true)
                        } else {
                            let index = u8(&mut z)?;
                            let color = (index & 127) as usize;
                            ensure!(color < colors, "Invalid palette color");
                            (palette[color], index & 128 != 0)
                        };
                        let mut len = 1;
                        if run {
                            loop {
                                let n = u8(&mut z)? as usize;
                                len += n;
                                ensure!(len <= tile.len() - at, "Invalid run length");
                                if n < 255 {
                                    break;
                                }
                            }
                        }
                        tile[at..at + len].fill(color);
                        at += len;
                    }
                }
                _ => bail!("Invalid ZRLE tile"),
            }
            let mut s = lock(screen);
            s.put(t, tile);
            if t.x + t.w == area.x + area.w {
                s.mark(Area::new(area.x, t.y, area.w, t.h));
            }
        }
        z.into_inner().finish()
    }

    fn tight(&mut self, r: &mut impl Read, screen: &Mutex<Screen>, area: Area) -> Result<()> {
        let control = u8(r)?;
        for (i, stream) in self.tight.iter_mut().enumerate() {
            if control & (1 << i) != 0 {
                stream.reset(true);
            }
        }
        match control >> 4 {
            8 => {
                let color = short_pixel(r)?;
                let mut s = lock(screen);
                s.fill(area, color);
                s.mark(area);
                return Ok(());
            }
            9 => {
                let len = compact(r)?;
                let data = bytes(r, len, 1 << 22)?;
                return jpeg(&data, screen, area);
            }
            0..=7 => {}
            _ => bail!("Unsupported Tight compression"),
        }
        let filter = if control & 0x40 != 0 { u8(r)? } else { 0 };
        let mut palette = Vec::new();
        match filter {
            0 | 2 => {}
            1 => {
                for _ in 0..=u8(r)? {
                    palette.push(short_pixel(r)?);
                }
            }
            _ => bail!("Unsupported Tight filter"),
        }
        let row = match palette.len() {
            0 => area.w * 3,
            1..=2 => area.w.div_ceil(8),
            _ => area.w,
        };
        if row * area.h < 12 {
            return tight_rows(r, screen, area, &palette, filter == 2, row);
        }
        let len = compact(r)?;
        let data = bytes(r, len, 1 << 22)?;
        let mut z = Inflate {
            stream: &mut self.tight[(control >> 4 & 3) as usize],
            input: &data,
        };
        tight_rows(&mut z, screen, area, &palette, filter == 2, row)?;
        z.finish()
    }
}

fn tiles(area: Area, side: usize) -> impl Iterator<Item = Area> {
    (0..area.h).step_by(side).flat_map(move |y| {
        (0..area.w).step_by(side).map(move |x| {
            Area::new(
                area.x + x,
                area.y + y,
                side.min(area.w - x),
                side.min(area.h - y),
            )
        })
    })
}

fn raw(r: &mut impl Read, screen: &Mutex<Screen>, area: Area) -> Result<()> {
    if area.w == 0 {
        return Ok(());
    }
    let rows = (65536 / (area.w * 4)).clamp(1, area.h.max(1));
    let mut data = vec![0; rows * area.w * 4];
    let mut pixels = Vec::with_capacity(rows * area.w);
    for y in (0..area.h).step_by(rows) {
        let part = Area::new(area.x, area.y + y, area.w, rows.min(area.h - y));
        let data = &mut data[..part.w * part.h * 4];
        r.read_exact(data)?;
        pixels.clear();
        pixels.extend(data.chunks_exact(4).map(|p| [p[0], p[1], p[2], 0]));
        let mut s = lock(screen);
        s.put(part, &pixels);
        s.mark(part);
    }
    Ok(())
}

fn copy_rect(r: &mut impl Read, screen: &Mutex<Screen>, area: Area) -> Result<()> {
    let (x, y) = (u16(r)? as usize, u16(r)? as usize);
    let mut s = lock(screen);
    let from = s.check(x, y, area.w, area.h)?;
    s.copy(from, area);
    s.mark(area);
    Ok(())
}

fn rre(r: &mut impl Read, screen: &Mutex<Screen>, area: Area) -> Result<()> {
    let count = u32(r)? as usize;
    ensure!(count <= area.w * area.h, "Too many RRE rectangles");
    let background = pixel(r)?;
    lock(screen).fill(area, background);
    for _ in 0..count {
        let color = pixel(r)?;
        let [x, y, w, h] = [u16(r)?, u16(r)?, u16(r)?, u16(r)?].map(usize::from);
        ensure!(x + w <= area.w && y + h <= area.h, "Invalid RRE rectangle");
        lock(screen).fill(Area::new(area.x + x, area.y + y, w, h), color);
    }
    lock(screen).mark(area);
    Ok(())
}

fn hextile(r: &mut impl Read, screen: &Mutex<Screen>, area: Area) -> Result<()> {
    let mut background = [0; 4];
    let mut foreground = [0; 4];
    let mut tile = [[0; 4]; 256];
    for t in tiles(area, 16) {
        let tile = &mut tile[..t.w * t.h];
        let kind = u8(r)?;
        if kind & 1 != 0 {
            for p in tile.iter_mut() {
                *p = pixel(r)?;
            }
        } else {
            if kind & 2 != 0 {
                background = pixel(r)?;
            }
            if kind & 4 != 0 {
                foreground = pixel(r)?;
            }
            tile.fill(background);
            let count = if kind & 8 != 0 { u8(r)? } else { 0 };
            for _ in 0..count {
                let color = if kind & 16 != 0 {
                    pixel(r)?
                } else {
                    foreground
                };
                let (at, size) = (u8(r)? as usize, u8(r)? as usize);
                let (x, y, w, h) = (at >> 4, at & 15, (size >> 4) + 1, (size & 15) + 1);
                ensure!(x + w <= t.w && y + h <= t.h, "Invalid Hextile rectangle");
                for line in tile.chunks_exact_mut(t.w).skip(y).take(h) {
                    line[x..x + w].fill(color);
                }
            }
        }
        let mut s = lock(screen);
        s.put(t, tile);
        if t.x + t.w == area.x + area.w {
            s.mark(Area::new(area.x, t.y, area.w, t.h));
        }
    }
    Ok(())
}

/// Tight lengths use one to three bytes.
fn compact(r: &mut impl Read) -> Result<usize> {
    let mut len = 0;
    for shift in [0, 7, 14] {
        let b = u8(r)? as usize;
        if shift == 14 {
            return Ok(len | b << 14);
        }
        len |= (b & 127) << shift;
        if b & 128 == 0 {
            break;
        }
    }
    Ok(len)
}

/// Reads and draws about 64 KB at a time.
fn tight_rows(
    r: &mut impl Read,
    screen: &Mutex<Screen>,
    area: Area,
    palette: &[Pixel],
    gradient: bool,
    row: usize,
) -> Result<()> {
    if area.w == 0 || area.h == 0 {
        return Ok(());
    }
    let rows = (65536 / row).clamp(1, area.h);
    let mut data = vec![0; rows * row];
    let mut pixels: Vec<Pixel> = Vec::with_capacity(rows * area.w);
    let mut line = vec![[0; 4]; area.w];
    for y in (0..area.h).step_by(rows) {
        let part = Area::new(area.x, area.y + y, area.w, rows.min(area.h - y));
        let data = &mut data[..part.h * row];
        r.read_exact(data)?;
        pixels.clear();
        match palette.len() {
            0 if gradient => {
                for row in data.chunks_exact(row) {
                    undo_gradient(row, &mut line);
                    pixels.extend(&line);
                }
            }
            0 => pixels.extend(data.chunks_exact(3).map(|d| [d[0], d[1], d[2], 0])),
            colors => {
                for row in data.chunks_exact(row) {
                    for x in 0..area.w {
                        let index = if colors <= 2 {
                            row[x / 8] >> (7 - x % 8) & 1
                        } else {
                            row[x]
                        };
                        let color = palette.get(index as usize);
                        pixels.push(*color.context("Invalid palette color")?);
                    }
                }
            }
        }
        let mut s = lock(screen);
        s.put(part, &pixels);
        s.mark(part);
    }
    Ok(())
}
/// The data holds differences from a guess. `line` holds the row above, and then the new row.
fn undo_gradient(data: &[u8], line: &mut [Pixel]) {
    let mut left = [0; 4];
    let mut corner = [0; 4];
    for (p, d) in line.iter_mut().zip(data.chunks_exact(3)) {
        let above = *p;
        for c in 0..3 {
            let guess = left[c] as i16 + above[c] as i16 - corner[c] as i16;
            p[c] = d[c].wrapping_add(guess.clamp(0, 255) as u8);
        }
        corner = above;
        left = *p;
    }
}

fn jpeg(data: &[u8], screen: &Mutex<Screen>, area: Area) -> Result<()> {
    ensure!(area.w * area.h <= MAX_JPEG_PIXELS, "JPEG area is too large");
    let mut decoder = image::codecs::jpeg::JpegDecoder::new(io::Cursor::new(data))?;
    ensure!(
        decoder.dimensions() == (area.w as u32, area.h as u32),
        "JPEG size does not match"
    );
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 << 20);
    decoder.set_limits(limits)?;
    let image = image::DynamicImage::from_decoder(decoder)?.into_rgb8();
    let pixels: Vec<Pixel> = image.pixels().map(|p| [p[0], p[1], p[2], 0]).collect();
    let mut s = lock(screen);
    s.put(area, &pixels);
    s.mark(area);
    Ok(())
}

fn cursor(
    r: &mut impl Read,
    screen: &Mutex<Screen>,
    hot: [usize; 2],
    w: usize,
    h: usize,
) -> Result<()> {
    ensure!(
        w <= MAX_CURSOR && h <= MAX_CURSOR,
        "The remote mouse pointer is too large"
    );
    let stride = w.div_ceil(8);
    let colors = bytes(r, w * h * 4, usize::MAX)?;
    let mask = bytes(r, stride * h, usize::MAX)?;
    let pixels: Vec<_> = colors
        .chunks_exact(4)
        .enumerate()
        .map(|(i, p)| {
            let (x, y) = (i % w, i / w);
            if mask[y * stride + x / 8] >> (7 - x % 8) & 1 != 0 {
                Color32::from_rgb(p[0], p[1], p[2])
            } else {
                Color32::TRANSPARENT
            }
        })
        .collect();
    let mut s = lock(screen);
    // An empty pointer falls back to the local one, so the user never loses it.
    s.cursor = pixels
        .iter()
        .any(|p| *p != Color32::TRANSPARENT)
        .then(|| Cursor {
            hot: [hot[0].min(w - 1), hot[1].min(h - 1)],
            image: ColorImage {
                size: [w, h],
                pixels,
            },
        });
    s.cursor_epoch += 1;
    Ok(())
}
