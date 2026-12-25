//! The decoder reads hand-built data. Connection tests use a mock server on this computer.
use super::{
    decode::Decoder,
    keys::*,
    rfb::{cut_text, Queue},
    screen::Screen,
    security::{handshake, response, Init, Login},
    *,
};
use anyhow::Result;
use egui::{Key, Modifiers};
use egui_kittest::{kittest::Queryable, Harness};
use flate2::{Compress, Compression, FlushCompress};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
};

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

fn px(c: [u8; 3]) -> [u8; 4] {
    [c[0], c[1], c[2], 0]
}
fn rect(x: u16, y: u16, w: u16, h: u16, encoding: i32, data: &[u8]) -> Vec<u8> {
    let mut b: Vec<u8> = [x, y, w, h].iter().flat_map(|n| n.to_be_bytes()).collect();
    b.extend(encoding.to_be_bytes());
    b.extend(data);
    b
}
/// A FramebufferUpdate from its padding byte on, as `Decoder::update` reads it.
fn message(rects: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0];
    b.extend((rects.len() as u16).to_be_bytes());
    b.extend(rects.concat());
    b
}
fn wire(rects: &[Vec<u8>]) -> Vec<u8> {
    [vec![0], message(rects)].concat()
}
struct Zlib(Compress);
impl Zlib {
    fn new() -> Self {
        Self(Compress::new(Compression::default(), true))
    }
    fn pack(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 1024);
        self.0
            .compress_vec(data, &mut out, FlushCompress::Sync)
            .unwrap();
        out
    }
    fn zrle(&mut self, data: &[u8]) -> Vec<u8> {
        let z = self.pack(data);
        [&(z.len() as u32).to_be_bytes()[..], &z].concat()
    }
}
struct Client {
    decoder: Decoder,
    screen: Mutex<Screen>,
}
impl Client {
    fn new(w: usize, h: usize) -> Self {
        let mut screen = Screen::default();
        screen.resize(w, h).unwrap();
        screen.take_dirty();
        Self {
            decoder: Decoder::default(),
            screen: Mutex::new(screen),
        }
    }
    fn feed(&mut self, rects: &[Vec<u8>]) -> Result<decode::Update> {
        let data = message(rects);
        let mut r = &data[..];
        let result = self.decoder.update(&mut r, &self.screen, &mut || {})?;
        assert!(r.is_empty(), "{} bytes left", r.len());
        Ok(result)
    }
    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        lock(&self.screen).at(x, y)
    }
}

#[test]
fn vnc_raw_and_copyrect_draw_and_mark_the_change() {
    let mut c = Client::new(8, 8);
    let data = [px(RED), px(GREEN), px(BLUE), px(RED)].concat();
    c.feed(&[rect(2, 3, 2, 2, 0, &data)]).unwrap();
    assert_eq!([c.at(2, 3), c.at(3, 3), c.at(2, 4)], [RED, GREEN, BLUE]);
    assert_eq!(
        lock(&c.screen).take_dirty(),
        [Area::new(2, 3, 2, 2)],
        "only the changed area is uploaded"
    );
    // The source and destination overlap.
    c.feed(&[rect(3, 4, 2, 2, 1, &[0, 2, 0, 3])]).unwrap();
    assert_eq!(
        [c.at(3, 4), c.at(4, 4), c.at(3, 5), c.at(4, 5)],
        [RED, GREEN, BLUE, RED]
    );
    assert_eq!(c.at(2, 4), BLUE);
}

#[test]
fn vnc_rre_and_hextile() {
    let mut c = Client::new(20, 20);
    let mut data = 1u32.to_be_bytes().to_vec();
    data.extend([px(BLUE), px(RED)].concat());
    data.extend([0, 1, 0, 1, 0, 2, 0, 1]);
    c.feed(&[rect(0, 0, 4, 4, 2, &data)]).unwrap();
    assert_eq!([c.at(0, 0), c.at(1, 1), c.at(2, 1), c.at(3, 1)], {
        [BLUE, RED, RED, BLUE]
    });

    // Four tiles: background with a foreground box, kept colors, colored box, raw.
    let mut data = vec![2 | 4 | 8];
    data.extend([px(GREEN), px(RED)].concat());
    data.extend([1, 0x12, 0x10]);
    data.push(0);
    data.push(8 | 16);
    data.push(1);
    data.extend(px(BLUE));
    data.extend([0x00, 0x00]);
    data.push(1);
    data.extend(px(RED).repeat(16));
    c.feed(&[rect(0, 0, 20, 20, 5, &data)]).unwrap();
    assert_eq!([c.at(1, 2), c.at(2, 2), c.at(3, 2)], [RED, RED, GREEN]);
    assert_eq!(c.at(17, 5), GREEN);
    assert_eq!([c.at(0, 16), c.at(1, 16)], [BLUE, GREEN]);
    assert_eq!(c.at(19, 19), RED);
}

#[test]
fn vnc_zrle_tile_types_share_one_stream() {
    let mut c = Client::new(70, 4);
    let mut z = Zlib::new();
    // A solid tile, then a palette tile with two colors and one bit per pixel.
    let mut data = vec![1];
    data.extend(RED);
    data.push(2);
    data.extend([GREEN, BLUE].concat());
    data.extend([0b0101_0000; 4]);
    c.feed(&[rect(0, 0, 70, 4, 16, &z.zrle(&data))]).unwrap();
    assert_eq!([c.at(63, 3), c.at(64, 0), c.at(65, 0)], [RED, GREEN, BLUE]);

    // The next rectangles continue the same zlib stream: raw, plain RLE and palette RLE.
    let raw = [&[0][..], &GREEN.repeat(4)].concat();
    let rle = [&[128][..], &BLUE, &[14], &RED, &[0]].concat();
    let palette = [&[130][..], &RED, &GREEN, &[0x80, 254, 1]].concat();
    c.feed(&[
        rect(0, 0, 2, 2, 16, &z.zrle(&raw)),
        rect(2, 0, 4, 4, 16, &z.zrle(&rle)),
        rect(6, 0, 64, 4, 16, &z.zrle(&palette)),
    ])
    .unwrap();
    assert_eq!([c.at(1, 1), c.at(2, 0), c.at(5, 3)], [GREEN, BLUE, RED]);
    assert_eq!([c.at(68, 3), c.at(69, 3)], [RED, GREEN]);
}

fn compact(n: usize) -> Vec<u8> {
    match n {
        0..=127 => vec![n as u8],
        128..=16383 => vec![n as u8 | 128, (n >> 7) as u8],
        _ => vec![n as u8 | 128, (n >> 7) as u8 | 128, (n >> 14) as u8],
    }
}

#[test]
fn vnc_tight_filters_fill_and_jpeg() {
    let mut c = Client::new(32, 32);
    c.feed(&[rect(0, 0, 32, 32, 7, &[&[0x80][..], &GREEN].concat())])
        .unwrap();
    assert_eq!(c.at(31, 31), GREEN);

    // Copy filter below 12 bytes is not compressed.
    c.feed(&[rect(0, 0, 1, 1, 7, &[&[0][..], &RED].concat())])
        .unwrap();
    assert_eq!(c.at(0, 0), RED);

    // Two rectangles on stream 1 share its history. The third resets it.
    let mut z = Zlib::new();
    let body = |control: u8, extra: &[u8], packed: Vec<u8>| {
        [&[control][..], extra, &compact(packed.len()), &packed].concat()
    };
    let blue = BLUE.repeat(16);
    let first = body(0x10, &[], z.pack(&blue));
    let second = body(0x10, &[], z.pack(&blue));
    let third = body(0x12, &[], Zlib::new().pack(&blue));
    c.feed(&[
        rect(0, 0, 4, 4, 7, &first),
        rect(4, 0, 4, 4, 7, &second),
        rect(8, 0, 4, 4, 7, &third),
    ])
    .unwrap();
    assert_eq!([c.at(3, 3), c.at(7, 3), c.at(11, 3)], [BLUE; 3]);

    // Two colors use one bit per pixel. More colors use one byte.
    let mono = [&[0x40, 1, 1][..], &RED, &BLUE, &[0b1000_0000, 0b0100_0000]].concat();
    c.feed(&[rect(0, 0, 2, 2, 7, &mono)]).unwrap();
    assert_eq!([c.at(0, 0), c.at(1, 0)], [BLUE, RED]);
    assert_eq!([c.at(0, 1), c.at(1, 1)], [RED, BLUE]);
    let colors = [&[1, 2][..], &RED, &GREEN, &BLUE].concat();
    let packed = Zlib::new().pack(&[0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 2]);
    c.feed(&[rect(0, 0, 4, 4, 7, &body(0x60, &colors, packed))])
        .unwrap();
    assert_eq!([c.at(0, 0), c.at(1, 0), c.at(3, 3)], [RED, GREEN, BLUE]);

    // Gradient: each value adds left + above - corner, clamped to a byte.
    let deltas: Vec<u8> = [[10, 0, 250], [5, 0, 10], [1, 2, 3], [0, 0, 0]].concat();
    let packed = Zlib::new().pack(&deltas);
    c.feed(&[rect(0, 0, 2, 2, 7, &body(0x70, &[2], packed))])
        .unwrap();
    assert_eq!([c.at(0, 0), c.at(1, 0)], [[10, 0, 250], [15, 0, 4]]);
    assert_eq!([c.at(0, 1), c.at(1, 1)], [[11, 2, 253], [16, 2, 7]]);

    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 100)
        .encode(&RED.repeat(256), 16, 16, image::ColorType::Rgb8.into())
        .unwrap();
    let data = body(0x90, &[], jpeg);
    c.feed(&[rect(16, 16, 16, 16, 7, &data)]).unwrap();
    let [r, g, b] = c.at(20, 20);
    assert!(r > 245 && g < 10 && b < 10);
    // A picture that does not match its rectangle is refused.
    assert!(c.feed(&[rect(0, 0, 8, 8, 7, &data)]).is_err());
}

/// Pictures larger than one block of 64 KB.
#[test]
fn vnc_large_pictures_are_whole_and_damaged_ones_fail() {
    const W: usize = 200;
    const H: usize = 300;
    let color = |x: usize, y: usize| [x as u8, y as u8, (x * y) as u8];
    let size = (W as u16, H as u16);
    let plain: Vec<u8> = (0..H)
        .flat_map(|y| (0..W).flat_map(move |x| color(x, y)))
        .collect();
    // The gradient filter guesses from the pixels to the left, above and between them.
    let at = |x: usize, y: usize, c: usize| match (x, y) {
        (0, _) | (_, 0) => 0,
        _ => i16::from(color(x - 1, y - 1)[c]),
    };
    let gradient: Vec<u8> = (0..H * W * 3)
        .map(|i| {
            let (x, y, c) = (i / 3 % W, i / 3 / W, i % 3);
            let guess = at(x, y + 1, c) + at(x + 1, y, c) - at(x, y, c);
            color(x, y)[c].wrapping_sub(guess.clamp(0, 255) as u8)
        })
        .collect();
    let tiles: Vec<u8> = (0..H)
        .step_by(64)
        .flat_map(|y| (0..W).step_by(64).map(move |x| (x, y)))
        .flat_map(|(x0, y0)| {
            let rows = (y0..(y0 + 64).min(H))
                .flat_map(move |y| (x0..(x0 + 64).min(W)).flat_map(move |x| color(x, y)));
            [0].into_iter().chain(rows)
        })
        .collect();
    let tight = |start: &[u8], data: &[u8]| {
        let z = Zlib::new().pack(data);
        rect(
            0,
            0,
            size.0,
            size.1,
            7,
            &[start, &compact(z.len()), &z].concat(),
        )
    };
    let zrle = |data: &[u8]| rect(0, 0, size.0, size.1, 16, &Zlib::new().zrle(data));
    let pictures = [
        tight(&[0], &plain),
        tight(&[0x40, 2], &gradient),
        zrle(&tiles),
    ];
    for (i, picture) in pictures.iter().enumerate() {
        let mut c = Client::new(W, H);
        c.feed(std::slice::from_ref(picture)).unwrap();
        for (x, y) in [
            (0, 0),
            (199, 0),
            (0, 108),
            (77, 109),
            (128, 218),
            (199, 299),
        ] {
            assert_eq!(c.at(x, y), color(x, y), "picture {i} at {x}, {y}");
        }
    }
    let short = plain.len() - 1;
    let palette = [&[0x40, 1, 2, 0, 0, 0, 1, 1, 1, 2, 2, 2][..]].concat();
    let mut index = vec![1; W * H];
    index[W * H - 1] = 3;
    for bad in [
        tight(&[0], &plain[..short]),
        tight(&[0x40, 2], &gradient[..short]),
        tight(&palette, &index),
        zrle(&tiles[..tiles.len() - 1]),
        // A megabyte more than the picture needs.
        tight(&[0], &[&plain[..], &vec![0; 1 << 20]].concat()),
    ] {
        assert!(Client::new(W, H).feed(&[bad]).is_err());
    }
}

#[test]
fn vnc_pseudo_encodings_change_size_name_and_pointer() {
    let mut c = Client::new(4, 4);
    let update = c.feed(&[rect(0, 0, 9, 5, -223, &[])]).unwrap();
    assert!(update.resized);
    let size = |c: &Client| {
        let s = lock(&c.screen);
        (s.w, s.h)
    };
    assert_eq!(size(&c), (9, 5));
    let screens = [&[1, 0, 0, 0][..], &[0; 16]].concat();
    assert!(
        c.feed(&[rect(0, 0, 12, 6, -308, &screens)])
            .unwrap()
            .resized
    );
    // Status 1 means the resize was refused.
    assert!(
        !c.feed(&[rect(1, 1, 90, 90, -308, &screens)])
            .unwrap()
            .resized
    );
    assert_eq!(size(&c), (12, 6));

    let name = [&5u32.to_be_bytes()[..], b"Lab\n1"].concat();
    let update = c.feed(&[rect(0, 0, 0, 0, -307, &name)]).unwrap();
    assert_eq!(update.name.unwrap(), "Lab 1");

    let pointer = [&[px(RED), px(BLUE)].concat()[..], &[0b0100_0000]].concat();
    c.feed(&[rect(1, 0, 2, 1, -239, &pointer)]).unwrap();
    {
        let s = lock(&c.screen);
        let cursor = s.cursor.as_ref().unwrap();
        assert_eq!(cursor.hot, [1, 0]);
        assert_eq!(cursor.image.pixels, [Color32::TRANSPARENT, Color32::BLUE]);
    }

    // LastRect ends an update of unknown length.
    let mut data = vec![0, 0xff, 0xff];
    data.extend(rect(0, 0, 1, 1, 0, &px(GREEN)));
    data.extend(rect(0, 0, 0, 0, -224, &[]));
    let mut r = &data[..];
    c.decoder.update(&mut r, &c.screen, &mut || {}).unwrap();
    assert!(r.is_empty());
    assert_eq!(c.at(0, 0), GREEN);
}

#[test]
fn vnc_hostile_updates_fail_cleanly() {
    let bad = |rects: &[Vec<u8>]| assert!(Client::new(64, 64).feed(rects).is_err());
    for encoding in [0, 1, 2, 5, 7, 16] {
        bad(&[rect(60, 0, 5, 1, encoding, &[0; 64])]);
        bad(&[rect(65535, 65535, 65535, 65535, encoding, &[0; 64])]);
    }
    bad(&[rect(0, 0, 65535, 65535, -223, &[])]);
    bad(&[rect(0, 0, 16384, 16384, -223, &[])]);
    bad(&[rect(0, 0, 0, 5, -223, &[])]);
    bad(&[rect(0, 0, 65535, 65535, -239, &[])]);
    bad(&[rect(0, 0, 0, 0, -307, &[0xff; 4])]);
    bad(&[rect(0, 0, 4, 4, 99, &[])]);
    bad(&[rect(0, 0, 4, 4, 1, &[0, 61, 0, 0])]);
    bad(&[rect(0, 0, 4, 4, 2, &[0xff; 20])]);
    bad(&[rect(0, 0, 4, 4, 5, &[8, 1, 0x33, 0x11])]);
    bad(&[rect(0, 0, 4, 4, 16, &[0xff; 4])]);
    bad(&[rect(0, 0, 4, 4, 7, &[0xa0])]);
    // A run and a palette index beyond the limits.
    let run = [&[128][..], &RED, &[200]].concat();
    bad(&[rect(0, 0, 4, 4, 16, &Zlib::new().zrle(&run))]);
    let index = [&[130][..], &RED, &GREEN, &[5]].concat();
    bad(&[rect(0, 0, 4, 4, 16, &Zlib::new().zrle(&index))]);
    // A small block that expands to far more than the rectangle needs.
    let bomb = [&[1][..], &RED, &vec![0; 8 << 20]].concat();
    bad(&[rect(0, 0, 4, 4, 16, &Zlib::new().zrle(&bomb))]);
    // Compressed data that ends before the rectangle is full.
    bad(&[rect(0, 0, 4, 4, 16, &Zlib::new().zrle(&[0, 1, 2]))]);
}

#[test]
fn vnc_truncated_and_random_streams_never_panic() {
    let mut z = Zlib::new();
    let zrle = z.zrle(&[&[1][..], &RED].concat());
    let good = message(&[
        rect(0, 0, 4, 4, 0, &[7; 64]),
        rect(0, 0, 4, 4, 5, &[1 | 2; 65]),
        rect(0, 0, 4, 4, 16, &zrle),
        rect(0, 0, 1, 1, -239, &[1, 2, 3, 0, 128]),
        rect(0, 0, 4, 4, 7, &[0x80, 1, 2, 3]),
    ]);
    let run = |data: &[u8]| {
        let c = &mut Client::new(16, 16);
        c.decoder.update(&mut &data[..], &c.screen, &mut || {})
    };
    run(&good[..]).unwrap();
    for len in 0..good.len() {
        assert!(run(&good[..len]).is_err(), "cut at {len}");
    }
    let mut seed = 7u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as u8
    };
    for round in 0..3000 {
        let encoding = [0, 1, 2, 5, 7, 16, -239, -308][round % 8];
        let noise: Vec<u8> = (0..200).map(|_| next()).collect();
        let _ = run(&message(&[rect(0, 0, 9, 9, encoding, &noise)]));
    }
}

/// Run the client handshake on memory. Returns what the client sent.
fn shake<'a>(server: &'a [u8], password: &str) -> (Result<Init<'a>>, Vec<u8>) {
    let folder = tempfile::tempdir().unwrap();
    let login = Login {
        host: "localhost",
        user: "",
        password,
        key: "vnc localhost:5900",
        known: &folder.path().join("known_servers.json"),
        local: true,
        vencrypt: true,
    };
    let sent = Sent::default();
    let init = handshake(Box::new(server), Box::new(sent.clone()), &login, || Ok(()));
    let sent = lock(&sent.0).clone();
    (init, sent)
}
#[derive(Clone, Default)]
struct Sent(Arc<Mutex<Vec<u8>>>);
impl Write for Sent {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        lock(&self.0).extend(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn init(w: u16, h: u16) -> Vec<u8> {
    let mut b = [w.to_be_bytes(), h.to_be_bytes()].concat();
    b.extend([0; 16]);
    b.extend(3u32.to_be_bytes());
    b.extend(b"Lab");
    b
}

#[test]
fn vnc_handshake_for_each_version() {
    let ok = [0; 4];
    let challenge = [5; 16];
    let answer = response("secret", challenge);
    let cases: [(&[u8], Vec<u8>, &[u8]); 7] = [
        (b"003.003", vec![0, 0, 0, 1], b"003.003"),
        (b"003.005", vec![0, 0, 0, 1], b"003.003"),
        (b"003.007", vec![1, 1], b"003.007"),
        (b"003.008", [&[2, 1, 16][..], &ok].concat(), b"003.008"),
        // Apple.
        (b"003.889", [&[1, 1][..], &ok].concat(), b"003.008"),
        (
            b"003.003",
            [&[0, 0, 0, 2][..], &challenge, &ok].concat(),
            b"003.003",
        ),
        (
            b"003.008",
            [&[2, 16, 2][..], &challenge, &ok].concat(),
            b"003.008",
        ),
    ];
    for (i, (version, security, reply)) in cases.into_iter().enumerate() {
        let server = [b"RFB ", version, b"\n", &security[..], &init(640, 480)].concat();
        let (result, sent) = shake(&server, "secret");
        let result = result.unwrap_or_else(|e| panic!("case {i}: {e:#}"));
        assert_eq!((result.w, result.h, &*result.name), (640, 480, "Lab"));
        assert_eq!(&sent[4..11], reply, "case {i}");
        assert_eq!(sent.last(), Some(&1), "shared session");
        if i >= 5 {
            assert_eq!(sent[sent.len() - 17..sent.len() - 1], answer);
        }
    }
}

#[test]
fn vnc_handshake_errors_help_the_user() {
    let fail = |tail: &[u8], password: &str| {
        let server = [b"RFB 003.008\n", tail].concat();
        let (result, _) = shake(&server, password);
        format!("{:#}", result.err().expect("must fail"))
    };
    let apple = fail(&[2, 33, 35], "x");
    assert!(apple.contains("Apple account (33)") && apple.contains("Mac"));
    assert!(fail(&[1, 113], "x").contains("MS Logon"));
    // Anonymous TLS: the attempt ends without a certificate, and the text says what to change.
    let vencrypt = [&[1, 19, 0, 2, 0, 1][..], &258u32.to_be_bytes(), &[1]].concat();
    for tls in [fail(&[1, 18], "x"), fail(&vencrypt, "x")] {
        assert!(
            tls.contains("X509Vnc") && tls.contains("SSH tunnel"),
            "{tls}"
        );
    }
    let refused = [&[0, 0, 0, 0, 4][..], b"full"].concat();
    assert!(fail(&refused, "").contains("full"));
    let wrong = [&[1, 2][..], &[9; 16], &[0, 0, 0, 1, 0, 0, 0, 2], b"no"].concat();
    let wrong = fail(&wrong, "hunter2");
    assert!(wrong.contains("password: no") && !wrong.contains("hunter2"));
    let (other, _) = shake(b"SSH-2.0-OpenSSH_9.6\r\n", "");
    assert!(other.err().unwrap().to_string().contains("VNC server"));
    for len in 0..12 {
        assert!(shake(&b"RFB 003.008\n"[..len], "").0.is_err());
    }
}

#[test]
fn vnc_password_response_matches_the_published_des_vector() {
    // Key 133457799BBCDFF1 with the bits of each byte reversed, as VNC requires.
    let password: String = [0xc8, 0x2c, 0xea, 0x9e, 0xd9, 0x3d, 0xfb, 0x8f]
        .map(|b: u8| b as char)
        .iter()
        .collect();
    let block = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
    let expected = [0x85, 0xe8, 0x13, 0x54, 0x0f, 0x0a, 0xb4, 0x05];
    let challenge: [u8; 16] = [block, block].concat().try_into().unwrap();
    assert_eq!(
        response(&password, challenge)[..],
        [expected, expected].concat()
    );
    // Only eight characters count.
    assert_eq!(
        response("12345678", challenge),
        response("123456789", challenge)
    );
}

fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    }
}
fn down(sym: u32) -> Action {
    Action::Key(true, sym)
}
fn up(sym: u32) -> Action {
    Action::Key(false, sym)
}

#[test]
fn vnc_keys_become_paired_keysyms() {
    let none = Modifiers::NONE;
    let mut k = Keyboard::default();
    // Shift goes up before the letter. The release still names the pressed symbol.
    let events = [
        key(Key::A, true, Modifiers::SHIFT),
        Event::Text("A".into()),
        key(Key::A, false, none),
    ];
    assert_eq!(
        k.handle(&events, none),
        [down(SHIFT), down(0x41), up(0x41), up(SHIFT)]
    );
    // AltGr on a European keyboard: the text counts, not the key below it.
    let events = [
        key(Key::Q, true, none),
        Event::Text("@".into()),
        key(Key::Q, false, none),
    ];
    assert_eq!(k.handle(&events, none), [down(0x40), up(0x40)]);
    // A dead key sends nothing until the composed letter arrives.
    let events = [
        key(Key::Quote, true, none),
        key(Key::Quote, false, none),
        key(Key::E, true, none),
        Event::Text("\u{e9}".into()),
        key(Key::E, false, none),
    ];
    assert_eq!(k.handle(&events, none), [down(0xe9), up(0xe9)]);
    let text = [Event::Text("\u{20ac}\u{3b1}".into())];
    assert_eq!(
        k.handle(&text, none),
        [
            down(0x10020ac),
            up(0x10020ac),
            down(0x10003b1),
            up(0x10003b1)
        ]
    );
    for (name, sym) in [
        (Key::Enter, 0xff0d),
        (Key::Tab, 0xff09),
        (Key::Escape, 0xff1b),
        (Key::ArrowLeft, 0xff51),
        (Key::PageDown, 0xff56),
        (Key::F1, 0xffbe),
        (Key::F12, 0xffc9),
    ] {
        assert_eq!(k.handle(&[key(name, true, none)], none), [down(sym)]);
        assert_eq!(k.handle(&[key(name, false, none)], none), [up(sym)]);
    }
}

#[test]
fn vnc_shortcuts_and_focus_loss_leave_no_key_down() {
    let ctrl = Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    let mut k = Keyboard::default();
    assert_eq!(
        k.handle(&[key(Key::R, true, ctrl)], ctrl),
        [down(CONTROL), down('r' as u32)]
    );
    assert_eq!(k.release_all(), [up('r' as u32), up(CONTROL)]);
    assert!(k.release_all().is_empty());

    if cfg!(target_os = "macos") {
        return;
    }
    // egui replaces the V key press by a paste. The text goes first.
    let events = [Event::Paste("hi".into()), key(Key::V, false, ctrl)];
    let v = 'v' as u32;
    assert_eq!(
        k.handle(&events, ctrl),
        [
            Action::Clipboard("hi".into()),
            down(CONTROL),
            down(v),
            up(v)
        ]
    );
    // An empty clipboard gives only the release.
    assert_eq!(
        k.handle(&[key(Key::V, false, ctrl)], ctrl),
        [down(v), up(v)]
    );
    let c = 'c' as u32;
    assert_eq!(
        k.handle(&[Event::Copy, key(Key::C, false, ctrl)], ctrl),
        [down(c), up(c)]
    );
    assert_eq!(
        k.handle(&[Event::Cut], Modifiers::SHIFT),
        [down(SHIFT), up(CONTROL), down(DELETE), up(DELETE)]
    );
}

#[test]
fn vnc_pointer_moves_merge_but_clicks_stay() {
    let mut q = Queue::default();
    let at = |mask, x| Send::Pointer { mask, x, y: 0 };
    for (mask, x) in [(0, 1), (0, 2), (0, 3), (1, 3), (1, 4), (1, 5), (0, 5)] {
        q.push(at(mask, x));
    }
    assert_eq!(
        q.items(),
        [&at(0, 1), &at(0, 3), &at(1, 3), &at(1, 5), &at(0, 5)]
    );
}

#[test]
fn vnc_clipboard_is_latin1_and_limited() {
    assert_eq!(
        cut_text("\u{e9}\r\n\u{20ac}"),
        [6, 0, 0, 0, 0, 0, 0, 3, 0xe9, b'\n', b'?']
    );
    assert_eq!(cut_text(&"a".repeat(2 << 20)).len(), 8 + (1 << 20));
}

/// Accepts connections and answers like a small VNC 3.8 server with a password.
struct Server {
    port: u16,
    /// Client messages after the handshake, one vector each.
    seen: mpsc::Receiver<Vec<u8>>,
    /// Bytes to send to the connected client. Dropping it closes the connection.
    out: Option<mpsc::Sender<Vec<u8>>>,
}
fn read<const N: usize>(s: &mut TcpStream) -> std::io::Result<[u8; N]> {
    let mut b = [0; N];
    s.read_exact(&mut b)?;
    Ok(b)
}
fn sign_in(s: &mut TcpStream, password: &str) -> std::io::Result<bool> {
    s.write_all(b"RFB 003.008\n")?;
    read::<12>(s)?;
    if password.is_empty() {
        s.write_all(&[1, 1])?;
        read::<1>(s)?;
    } else {
        s.write_all(&[1, 2])?;
        read::<1>(s)?;
        s.write_all(&[3; 16])?;
        if read::<16>(s)? != response(password, [3; 16]) {
            s.write_all(&[0, 0, 0, 1, 0, 0, 0, 5])?;
            s.write_all(b"wrong")?;
            return Ok(false);
        }
    }
    s.write_all(&[0; 4])?;
    read::<1>(s)?;
    s.write_all(&init(40, 30))?;
    Ok(true)
}
fn client_message(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let [kind] = read::<1>(s)?;
    let mut body = vec![
        0;
        match kind {
            0 => 19,
            2 => 3,
            3 => 9,
            4 | 6 => 7,
            5 => 5,
            251 => 7,
            n => panic!("client sent message {n}"),
        }
    ];
    s.read_exact(&mut body)?;
    let more = match kind {
        2 => u16::from_be_bytes([body[1], body[2]]) as usize * 4,
        // A negative length marks the extended clipboard.
        6 => i32::from_be_bytes([body[3], body[4], body[5], body[6]]).unsigned_abs() as usize,
        251 => body[5] as usize * 16,
        _ => 0,
    };
    let mut rest = vec![0; more];
    s.read_exact(&mut rest)?;
    Ok([vec![kind], body, rest].concat())
}
impl Server {
    fn start(password: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, seen) = mpsc::channel();
        let (out, data) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || {
            let mut data = Some(data);
            for stream in listener.incoming() {
                let mut s = stream.unwrap();
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                if !sign_in(&mut s, password).unwrap_or(false) {
                    continue;
                }
                let mut w = s.try_clone().unwrap();
                if let Some(data) = data.take() {
                    thread::spawn(move || {
                        while let Ok(b) = data.recv() {
                            if w.write_all(&b).is_err() {
                                return;
                            }
                        }
                        let _ = w.shutdown(std::net::Shutdown::Both);
                    });
                }
                while let Ok(m) = client_message(&mut s) {
                    if tx.send(m).is_err() {
                        return;
                    }
                }
                let _ = tx.send(Vec::new());
            }
        });
        Self {
            port,
            seen,
            out: Some(out),
        }
    }
    fn send(&self, data: Vec<u8>) {
        self.out.as_ref().unwrap().send(data).unwrap();
    }
    #[track_caller]
    fn wait(&self, want: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let m = self.seen.recv_timeout(left).expect("no such message");
            // An empty message marks the end of the connection.
            assert!(!m.is_empty(), "the viewer disconnected");
            if want(&m) {
                return m;
            }
        }
    }
}
fn viewer(server: &Server) -> Harness<'static, Vnc> {
    let p = Profile {
        name: "Lab".into(),
        host: "127.0.0.1".into(),
        port: server.port,
        connect_timeout: 5,
        ..Default::default()
    };
    Harness::builder().with_size([900., 600.]).build_ui_state(
        |ui, v: &mut Vnc| v.show(ui),
        Vnc::new(&p, Default::default()),
    )
}
fn screen_center(h: &Harness<Vnc>) -> Pos2 {
    let b = h.get_by_label("Remote screen").raw_bounds().unwrap();
    egui::pos2((b.x0 + b.x1) as f32 / 2., (b.y0 + b.y1) as f32 / 2.)
}
fn until(h: &mut Harness<Vnc>, done: impl Fn(&Harness<Vnc>) -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done(h) {
        assert!(Instant::now() < end, "state is {:?}", h.state().state());
        thread::sleep(Duration::from_millis(10));
        h.step();
    }
    h.step();
}

#[test]
fn vnc_viewer_connects_draws_and_sends_input() {
    let mut server = Server::start("");
    let mut h = viewer(&server);
    until(&mut h, |h| h.query_by_label_contains("40 x 30").is_some());
    assert_eq!(server.wait(|m| m[0] == 0)[4..8], [32, 24, 0, 1]);
    assert_eq!(server.wait(|m| m[0] == 3)[1], 0, "first request is full");
    server.send(wire(&[rect(0, 0, 40, 30, 7, &[0x80, 255, 0, 0])]));
    assert_eq!(server.wait(|m| m[0] == 3)[1], 1, "then incremental");
    let screen = |h: &Harness<Vnc>| h.state().session.as_ref().unwrap().shared.clone();
    assert_eq!(lock(&screen(&h).screen).at(39, 29), RED);

    // A new size needs a full picture again.
    server.send(wire(&[rect(0, 0, 50, 20, -223, &[])]));
    assert_eq!(
        server.wait(|m| m[0] == 3 && m[1] == 0),
        [3, 0, 0, 0, 0, 0, 0, 50, 0, 20],
        "full request after a resize"
    );
    until(&mut h, |h| h.query_by_label_contains("50 x 20").is_some());

    h.input_mut().events.extend([
        Event::Text("z".into()),
        key(Key::Tab, true, Modifiers::NONE),
    ]);
    h.step();
    assert_eq!(server.wait(|m| m[0] == 4), [4, 1, 0, 0, 0, 0, 0, b'z']);
    server.wait(|m| m == [4, 1, 0, 0, 0, 0, 0xff, 0x09]);
    h.input_mut().focused = false;
    h.step();
    server.wait(|m| m == [4, 0, 0, 0, 0, 0, 0xff, 0x09]);
    h.input_mut().focused = true;
    h.step();

    // Click the center of the remote screen.
    let center = screen_center(&h);
    h.input_mut().events.push(Event::PointerMoved(center));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.input_mut().events.push(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0., 1.),
        modifiers: Modifiers::NONE,
    });
    h.step();
    let press = server.wait(|m| m[0] == 5 && m[1] == 4);
    assert!((24..=25).contains(&press[3]) && (9..=10).contains(&press[5]));
    server.wait(|m| m[0] == 5 && m[1] == 0);
    server.wait(|m| m[0] == 5 && m[1] == 8);

    h.get_by_label("Ctrl+Alt+Del").click();
    h.step();
    h.step();
    for sym in [CONTROL, ALT, DELETE] {
        server.wait(|m| m[0] == 4 && m[1] == 1 && m[4..] == sym.to_be_bytes());
    }
    server.wait(|m| m[0] == 4 && m[1] == 0 && m[4..] == CONTROL.to_be_bytes());

    // The server's clipboard reaches this computer.
    server.send([&[3, 0, 0, 0, 0, 0, 0, 2][..], b"ok"].concat());
    until(&mut h, |h| {
        let copied =
            |c: &egui::OutputCommand| matches!(c, egui::OutputCommand::CopyText(t) if t == "ok");
        h.output().platform_output.commands.iter().any(copied) || *h.state().clipboard == "ok"
    });

    // After a loss the last picture stays and the user can reconnect.
    server.out = None;
    until(&mut h, |h| {
        h.query_by_label("The VNC session ended").is_some()
    });
    assert!(h.state_mut().exited());
    assert_eq!(h.state().picture.size, [50, 20]);
    h.get_by_label("Connect again").click();
    until(&mut h, |h| h.state().state() == State::Connected);
}

#[test]
fn vnc_asks_for_the_next_picture_while_one_arrives() {
    let server = Server::start("");
    let mut h = viewer(&server);
    until(&mut h, |h| h.state().state() == State::Connected);
    server.wait(|m| m[0] == 3);
    thread::sleep(Duration::from_millis(20));
    let picture = wire(&[rect(0, 0, 40, 30, 7, &[0x80, 255, 0, 0])]);
    server.send(picture[..6].to_vec());
    assert_eq!(server.wait(|m| m[0] == 3)[1], 1, "the picture is not whole");
    server.send(picture[6..].to_vec());
    // The next request belongs to the next picture.
    thread::sleep(Duration::from_millis(50));
    let more = server.seen.try_iter().filter(|m| m[0] == 3).count();
    assert_eq!(more, 0);
}

#[test]
fn vnc_real_size_scrolls_and_maps_the_pointer() {
    let server = Server::start("");
    let mut h = viewer(&server);
    until(&mut h, |h| h.state().state() == State::Connected);
    server.send(wire(&[rect(0, 0, 3000, 1500, -223, &[])]));
    until(&mut h, |h| h.state().picture.size == [3000, 1500]);
    let tiles = &h.state().picture.tiles;
    assert_eq!(tiles.len(), 2, "wider than one texture");
    assert!(tiles.iter().all(Option::is_some));

    h.get_by_label("1:1").click();
    h.step();
    h.step();
    let bounds = h.get_by_label("Remote screen").raw_bounds().unwrap();
    let size = (bounds.x1 - bounds.x0, bounds.y1 - bounds.y0);
    assert_eq!(size, (3000., 1500.), "one point per pixel at this DPI");
    let at = egui::pos2(bounds.x0 as f32 + 300.5, bounds.y0 as f32 + 200.5);
    for event in [
        Event::PointerMoved(at),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0., -1.),
            modifiers: Modifiers::NONE,
        },
    ] {
        h.input_mut().events.push(event);
        h.step();
    }
    let turn = server.wait(|m| m[0] == 5 && m[1] == 16);
    assert_eq!(turn[2..], [1, 44, 0, 200]);
    h.step();
    let after = h.get_by_label("Remote screen").raw_bounds().unwrap();
    assert_eq!(after.y0, bounds.y0, "the wheel does not scroll the tab");
}

#[test]
fn vnc_viewer_asks_again_after_a_wrong_password() {
    let server = Server::start("right");
    let mut h = viewer(&server);
    until(&mut h, |h| {
        h.query_by_label("VNC password for 127.0.0.1").is_some()
    });
    for (password, wrong) in [("bad", true), ("right", false)] {
        h.input_mut().events.push(Event::Text(password.into()));
        h.step();
        h.get_by_label("Connect").click();
        h.step();
        until(&mut h, |h| match h.state().state() {
            State::Login(need) => wrong && need.reason.contains("wrong"),
            state => !wrong && state == State::Connected,
        });
    }
    server.wait(|m| m[0] == 3);
}

#[test]
fn vnc_view_only_sends_nothing_and_closing_ends_the_connection() {
    let server = Server::start("");
    let mut h = viewer(&server);
    h.state_mut().view_only = true;
    until(&mut h, |h| h.state().state() == State::Connected);
    server.wait(|m| m[0] == 3);
    let center = screen_center(&h);
    h.input_mut()
        .events
        .extend([Event::PointerMoved(center), Event::Text("x".into())]);
    h.step();
    h.step();
    drop(h);
    let mut last = server.seen.recv_timeout(Duration::from_secs(5)).unwrap();
    while !last.is_empty() {
        assert_eq!(last[0], 3, "only update requests may arrive");
        last = server.seen.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

#[test]
fn vnc_matches_the_tab_and_reports_a_refusal() {
    let server = Server::start("");
    let mut h = viewer(&server);
    until(&mut h, |h| h.state().state() == State::Connected);
    // The first screen has the number 7 and the flags 9.
    let first = [
        &[1, 0, 0, 0, 0, 0, 0, 7][..],
        &[0, 0, 0, 0],
        &[0, 40, 0, 30],
        &[0, 0, 0, 9],
    ];
    server.send(wire(&[rect(0, 0, 40, 30, -308, &first.concat())]));
    until(&mut h, |h| h.state().picture.resizable);
    h.get_by_label("Match tab").click();
    h.step();
    let ask = |h: &mut Harness<Vnc>| {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            h.step();
            if let Ok(m) = server.seen.recv_timeout(Duration::from_millis(10)) {
                if m[0] == 251 {
                    return m;
                }
            }
            assert!(Instant::now() < end);
        }
    };
    let m = ask(&mut h);
    let size = &m[2..6];
    let b = h.get_by_label("Remote screen").raw_bounds().unwrap();
    assert_eq!(size[..2], ((b.x1 - b.x0) as u16).to_be_bytes());
    let expected = [
        &[251, 0][..],
        size,
        &[1, 0, 0, 0, 0, 7, 0, 0, 0, 0],
        size,
        &[0, 0, 0, 9],
    ];
    assert_eq!(m, expected.concat());
    // Status 1: not allowed.
    server.send(wire(&[rect(1, 1, 0, 0, -308, &first.concat())]));
    until(&mut h, |h| {
        h.query_by_label_contains("does not allow a new").is_some()
    });
    assert!(!h.state().follow);
    assert_eq!(h.state().picture.size, [40, 30]);
}

#[test]
fn vnc_trust_form_needs_a_confirmation_when_the_server_changed() {
    let server = Server::start("");
    let mut h = viewer(&server);
    until(&mut h, |h| h.state().state() == State::Connected);
    let known = h.state().target.known.clone();
    let key = format!("vnc 127.0.0.1:{}", server.port);
    let seen = |name: &str| crate::trust::Identity::Unknown {
        fingerprint: name.into(),
        why: "Why.".into(),
    };
    let ask = |name: &str| -> Question {
        let e = crate::trust::check(&known, &key, &seen(name)).unwrap_err();
        e.downcast().unwrap()
    };
    ask("AA:11").accept(&known).unwrap();
    let show = |h: &mut Harness<Vnc>, q: Question| {
        let session = h.state().session.as_ref().unwrap().shared.clone();
        session.set_state(State::Trust(q));
        h.step();
        h.step();
    };
    show(&mut h, ask("BB:22"));
    assert!(h.query_by_label("AA:11").is_some() && h.query_by_label("BB:22").is_some());
    h.get_by_label("Trust and connect").click();
    h.step();
    assert!(crate::trust::check(&known, &key, &seen("BB:22")).is_err());
    h.get_by_label("I know why this server changed").click();
    h.step();
    h.step();
    h.get_by_label("Trust and connect").click();
    h.step();
    crate::trust::check(&known, &key, &seen("BB:22")).unwrap();
    // It connects, and this server does not use the encryption that is now expected.
    until(
        &mut h,
        |h| matches!(h.state().state(), State::Trust(q) if q.title.contains("no longer")),
    );
    show(&mut h, ask("CC:33"));
    h.get_by_label("Cancel").click();
    h.step();
    assert!(h.state_mut().exited());
    assert!(crate::trust::check(&known, &key, &seen("CC:33")).is_err());
}

#[test]
fn vnc_viewer_uses_the_extended_clipboard_when_offered() {
    let server = Server::start("");
    let mut h = viewer(&server);
    until(&mut h, |h| h.state().state() == State::Connected);
    let from_server = |mut m: Vec<u8>| {
        m[0] = 3;
        server.send(m);
    };
    from_server(clip::caps());
    let flags = |m: &[u8]| u32::from_be_bytes(m[8..12].try_into().unwrap());
    let next = || server.wait(|m| m[0] == 6);
    assert_eq!(flags(&next()) >> 24, 0x1f, "own capabilities");
    from_server(clip::notify(true));
    assert_eq!(flags(&next()), 0x0200_0001, "asks for the text");
    from_server(clip::provide("\u{20ac}\n\u{65e5}"));
    until(&mut h, |h| *h.state().clipboard == "\u{20ac}\n\u{65e5}");
    // The other way: the server gets a notice first, and the text on request.
    h.state_mut().send_clipboard("\u{1f600}".into());
    assert_eq!(flags(&next()), 0x0800_0001);
    from_server(clip::request());
    let m = next();
    assert_eq!(
        clip::parse(&m[8..]).unwrap(),
        clip::Message::Text("\u{1f600}".into())
    );
}

#[test]
fn vnc_viewer_reports_a_refused_port() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = Server {
        port: listener.local_addr().unwrap().port(),
        seen: mpsc::channel().1,
        out: None,
    };
    drop(listener);
    let mut h = viewer(&server);
    until(&mut h, |h| h.query_by_label("Could not connect").is_some());
    assert!(h.query_by_label_contains("refused port").is_some());
}

#[test]
fn vnc_screenshot_is_a_valid_png() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("screen.png");
    save_png(&path, 2, 1, &[RED, BLUE].concat()).unwrap();
    let image = image::open(&path).unwrap().into_rgb8();
    assert_eq!(image.into_raw(), [RED, BLUE].concat());
}

#[test]
#[ignore = "requires a quiet machine, prints timings"]
fn vnc_decode_speed() {
    const W: usize = 1920;
    const H: usize = 1080;
    let text = |x: usize, y: usize| -> [u8; 3] {
        if y % 18 < 12 && (x * 31 + y * 17 + x * y / 7) % 5 == 0 {
            [20, 20, 30]
        } else {
            [250, 250, 250]
        }
    };
    let area = |x: usize, y: usize, w: usize, h: usize| -> Vec<u8> {
        let right = (x + w).min(W);
        (y..(y + h).min(H))
            .flat_map(|y| (x..right).flat_map(move |x| text(x, y)))
            .collect()
    };
    let report = |name: &str, make: &mut dyn FnMut() -> Vec<Vec<u8>>| {
        let mut client = Client::new(W, H);
        let mut times: Vec<_> = (0..9)
            .map(|_| {
                // The stream goes on, so every picture needs new data.
                let data = message(&make());
                let mut r = std::io::BufReader::with_capacity(1 << 16, &data[..]);
                let start = Instant::now();
                let done = client.decoder.update(&mut r, &client.screen, &mut || {});
                done.unwrap();
                start.elapsed()
            })
            .collect();
        times.sort();
        assert_eq!(client.at(1000, 500), text(1000, 500));
        println!("{name}: {:?} for a full picture", times[4]);
    };
    let mut z = Zlib::new();
    report("Tight", &mut || {
        let strip = |y: usize| {
            let packed = z.pack(&area(0, y, W, 34));
            let data = [&[0][..], &compact(packed.len()), &packed].concat();
            rect(0, y as u16, W as u16, 34.min(H - y) as u16, 7, &data)
        };
        (0..H).step_by(34).map(strip).collect()
    });
    let mut z = Zlib::new();
    report("ZRLE", &mut || {
        let mut data = vec![];
        for y in (0..H).step_by(64) {
            for x in (0..W).step_by(64) {
                data.push(0);
                data.extend(area(x, y, 64, 64));
            }
        }
        vec![rect(0, 0, W as u16, H as u16, 16, &z.zrle(&data))]
    });
}
