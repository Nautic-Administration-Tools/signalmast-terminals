//! Extended clipboard: UTF-8 text, sent only when the other side asks for it.
use super::{decode::bytes, rfb::MAX_CLIPBOARD};
use anyhow::{Context, Result};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use std::io::{Read, Write};

const TEXT: u32 = 1;
const CAPS: u32 = 1 << 24;
const REQUEST: u32 = 1 << 25;
const PEEK: u32 = 1 << 26;
pub const NOTIFY: u32 = 1 << 27;
pub const PROVIDE: u32 = 1 << 28;

#[derive(Debug, PartialEq)]
pub enum Message {
    Caps(u32),
    Request,
    Peek,
    /// The server has new clipboard contents, with or without text.
    Notify(bool),
    Text(String),
    Other,
}

pub fn parse(data: &[u8]) -> Result<Message> {
    let (flags, mut rest) = data
        .split_first_chunk()
        .context("The server sent an invalid clipboard")?;
    let flags = u32::from_be_bytes(*flags);
    let text = flags & TEXT != 0;
    Ok(if flags & CAPS != 0 {
        Message::Caps(if text { flags } else { 0 })
    } else if flags & PEEK != 0 {
        Message::Peek
    } else if flags & NOTIFY != 0 {
        Message::Notify(text)
    } else if flags & REQUEST != 0 && text {
        Message::Request
    } else if flags & PROVIDE != 0 && text {
        let mut z = ZlibDecoder::new(&mut rest);
        let mut len = [0; 4];
        z.read_exact(&mut len)
            .context("The server sent a damaged clipboard")?;
        let len = u32::from_be_bytes(len) as usize;
        if len > 2 * MAX_CLIPBOARD {
            return Ok(Message::Other);
        }
        let text = bytes(&mut z, len, len).context("The server sent a damaged clipboard")?;
        let text = String::from_utf8_lossy(&text).replace("\r\n", "\n");
        Message::Text(text.replace('\0', ""))
    } else {
        Message::Other
    })
}

fn message(flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = vec![6, 0, 0, 0];
    // A negative length marks the extended form.
    b.extend((-(body.len() as i32 + 4)).to_be_bytes());
    b.extend(flags.to_be_bytes());
    b.extend(body);
    b
}
/// The size 0 asks the server to announce new text instead of sending it at once.
pub fn caps() -> Vec<u8> {
    message(
        CAPS | REQUEST | PEEK | NOTIFY | PROVIDE | TEXT,
        &0u32.to_be_bytes(),
    )
}
pub fn request() -> Vec<u8> {
    message(REQUEST | TEXT, &[])
}
pub fn notify(text: bool) -> Vec<u8> {
    message(NOTIFY | if text { TEXT } else { 0 }, &[])
}
pub fn provide(text: &str) -> Vec<u8> {
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n") + "\0";
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    // Writing to memory cannot fail.
    let _ = z.write_all(&(text.len() as u32).to_be_bytes());
    let _ = z.write_all(text.as_bytes());
    message(PROVIDE | TEXT, &z.finish().unwrap_or_default())
}
