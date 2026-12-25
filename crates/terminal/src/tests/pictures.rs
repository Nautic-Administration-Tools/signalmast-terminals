use super::{super::image::tile, *};
use crate::core::Core;

/// A sixel picture with one color per pixel column, in runs like a real encoder makes.
pub fn sixel(width: usize, height: usize) -> String {
    let mut data = format!("\x1bPq\"1;1;{width};{height}#1;2;100;0;0#2;2;0;0;100");
    for y in (0..height).step_by(6) {
        let bits = (1_u8 << (height - y).min(6)) - 1;
        let full = char::from(bits + b'?');
        let half = width / 2;
        data.push_str(&format!(
            "#1!{half}{full}$#2!{half}?!{}{full}-",
            width - half
        ));
    }
    data + "\x1b\\"
}
fn sized(rows: u16, cols: u16, cell: (u16, u16)) -> Shared {
    let shared = screen(rows, cols, 100);
    shared.view().events().cell = Some(cell);
    shared
}
/// Picture parts on the screen: row, column, and the row and column in the picture.
fn tiles(core: &Core) -> Vec<(u16, u16, u16, u16)> {
    let screen = core.screen();
    let (rows, cols) = (core.rows(), core.cols());
    (0..rows)
        .flat_map(|r| (0..cols).map(move |c| (r, c)))
        .filter_map(|(r, c)| tile(screen.cell(r, c)?).map(|(_, y, x)| (r, c, y, x)))
        .collect()
}

#[test]
fn sixel_moves_the_cursor_like_xterm() {
    // Measured with xterm 403 and cells of 6 by 13 pixels.
    for (height, row) in [(1, 5), (13, 5), (14, 6), (26, 6), (27, 7), (39, 7), (40, 8)] {
        let shared = sized(24, 80, (6, 13));
        let reply = feed(&shared, &format!("\x1b[5;10H{}\x1b[6n", sixel(30, height)));
        assert_eq!(reply, format!("\x1b[{row};10R"), "{height} pixels");
        let core = shared.view();
        let shown = tiles(&core);
        assert_eq!(shown.len(), 5 * height.div_ceil(13));
        assert_eq!(shown[0], (4, 9, 0, 0));
    }
    // At the bottom the picture scrolls the text.
    let shared = sized(24, 80, (6, 13));
    let reply = feed(&shared, &format!("top\x1b[24;10H{}\x1b[6n", sixel(30, 40)));
    assert_eq!(reply, "\x1b[24;10R");
    assert_eq!(shared.view().top(), 3);
    assert_eq!(tiles(&shared.view())[0], (20, 9, 0, 0));

    let shared = sized(24, 80, (6, 13));
    let data = format!("\x1b[?8452h\x1b[5;10H{}\x1b[6n", sixel(30, 13));
    assert_eq!(feed(&shared, &data), "\x1b[5;15R");

    let shared = sized(24, 80, (6, 13));
    let data = format!("\x1b[?80h\x1b[24;10H{}\x1b[6n", sixel(30, 40));
    assert_eq!(feed(&shared, &data), "\x1b[24;10R");
    assert_eq!(tiles(&shared.view())[0], (0, 0, 0, 0));
    assert_eq!(shared.view().top(), 0);

    // The style of later text stays.
    let shared = sized(24, 80, (6, 13));
    feed(&shared, &format!("\x1b[1;31m{}\r\nred", sixel(30, 13)));
    let core = shared.view();
    let cell = core.screen().cell(1, 0).unwrap();
    assert!(cell.bold() && cell.fgcolor() == vt100::Color::Idx(1));
}

#[test]
fn sixel_pixels_survive_any_chunks() {
    let data = format!("before{}after", sixel(20, 11));
    let mut reference = None;
    for size in [data.len(), 1, 2, 3, 7, 16] {
        let shared = sized(24, 80, (10, 20));
        for part in data.as_bytes().chunks(size) {
            shared.feed(part, |_| {});
        }
        let core = shared.view();
        assert_eq!(core.screen().contents().lines().count(), 1);
        let picture = core.pictures.get(1).expect("a picture");
        assert_eq!(picture.pixels.size, [20, 11]);
        let pixels = &picture.pixels.pixels;
        for (i, p) in pixels.iter().enumerate() {
            let expected = if i % 20 < 10 {
                Color32::RED
            } else {
                Color32::BLUE
            };
            assert_eq!(*p, expected, "pixel {i}");
        }
        let shown = tiles(&core);
        assert_eq!(*reference.get_or_insert_with(|| shown.clone()), shown);
    }
}

#[test]
fn pictures_scroll_and_clear_with_the_text() {
    let shared = sized(10, 40, (10, 20));
    feed(&shared, &format!("one\r\n{}\r\ntwo\r\n", sixel(40, 40)));
    assert_eq!(tiles(&shared.view()).len(), 8);
    assert_eq!(shared.view().text(), "one\n\n\ntwo");
    let all = shared.view().text_between((0, 0), (3, 39));
    assert_eq!(all, "one\n\n\ntwo");
    feed(&shared, &"\r\n".repeat(20));
    assert_eq!(tiles(&shared.view()).len(), 0);
    let mut core = shared.view();
    core.reveal(1);
    assert_eq!(tiles(&core).len(), 8, "The scrollback has the picture");
    core.scroll(i64::MIN / 2);
    drop(core);

    feed(&shared, &format!("\x1b[H{}\x1b[H12", sixel(40, 20)));
    assert_eq!(tiles(&shared.view()).len(), 2, "Text replaces two parts");
    feed(&shared, "\x1b[2J");
    assert_eq!(tiles(&shared.view()).len(), 0);
}

#[test]
fn hostile_pictures_are_bounded() {
    let shared = sized(24, 80, (2, 4));
    for data in [
        "\x1bPq!4294967295~".to_owned() + &"-!99999~".repeat(5000) + "\x1b\\",
        "\x1bPq\"1;1;4000000000;4000000000~\x1b\\".into(),
        "\x1bPq\"1000000;1;4096;4096~\x1b\\".into(),
        "\x1bPq#99999999;2;900;900;900~#1;1;9999;999;999~#;;;;;;;;;;~\x1b\\".into(),
        "\x1bPq$$$---!!!###\"\"\"\x1b\\".into(),
        "\x1bPq\x1b\\".into(),
        "\x1bPq~~~\x18".into(),
        "\x1bPq~~~\x1b[31m".into(),
        "\x1b]1337;File=inline=1:AAAA\x07".into(),
        "\x1b]1337;File=inline=1;width=99999999;height=1:!!\x1b\\".into(),
        "\x1b]1337;File=inline=1:\x1b\\".into(),
        "\x1b]1337;SetMark\x07".into(),
    ] {
        feed(&shared, &data);
        assert_eq!(feed(&shared, "\x1b[5n"), "\x1b[0n", "{:.40?}", data);
    }
    // Memory has a limit, and the oldest pictures go.
    for _ in 0..12 {
        feed(&shared, "\x1bPq\"1;1;2048;2048~\x1b\\");
    }
    let core = shared.view();
    let (count, bytes) = core.pictures.usage();
    assert!(count > 1 && bytes <= 64 << 20, "{count} {bytes}");
    drop(core);
    // Data without an end is dropped as it comes.
    let start = Instant::now();
    feed(&shared, "\x1bPq");
    for _ in 0..100 {
        feed(&shared, &"!4000~-".repeat(2000));
    }
    feed(&shared, "\x1b\\ok");
    assert!(start.elapsed() < Duration::from_secs(30));

    let shared = sized(24, 80, (8, 16));
    let mut seed = 7_u64;
    let parts = [
        "\x1bPq",
        "\x1b\\",
        "~",
        "!30~",
        "#2",
        ";2;9;9;9",
        "-",
        "$",
        "\"1;1;30;30",
        "\x1b]1337;File=",
        "inline=1:",
        "iVBOR",
        "\x07",
        "\x1b",
        "\x18",
        "text",
        "\r\n",
        "\x1b[H",
        "\x1b[?80h",
        "\x1b[?1049h",
        "\x1b[?1049l",
        "é",
        "\x1b[3;9r",
        "\x1bc",
    ];
    for _ in 0..3000 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        feed(&shared, parts[(seed >> 33) as usize % parts.len()]);
    }
    feed(&shared, "\x18\x1b[2J\x1b[Hfine");
    assert!(shared.view().text().ends_with("fine"));
}

#[test]
fn pictures_are_announced() {
    let shared = sized(24, 80, (9, 18));
    assert_eq!(feed(&shared, "\x1b[c"), "\x1b[?62;4;22c");
    assert_eq!(feed(&shared, "\x1b[14t"), "\x1b[4;432;720t");
    assert_eq!(feed(&shared, "\x1b[16t"), "\x1b[6;18;9t");
    assert_eq!(feed(&shared, "\x1b[?1;1;0S"), "\x1b[?1;0;1024S");
    assert_eq!(feed(&shared, "\x1b[?2;1;0S"), "\x1b[?2;0;720;432S");
}

#[test]
fn inline_images_show_png_and_jpeg() {
    use ::image::{DynamicImage, ImageFormat, RgbImage};
    let source = DynamicImage::from(RgbImage::from_pixel(35, 50, ::image::Rgb([200, 30, 30])));
    for format in [ImageFormat::Png, ImageFormat::Jpeg] {
        let mut file = std::io::Cursor::new(vec![]);
        source.write_to(&mut file, format).unwrap();
        let data = crate::base64(file.get_ref());
        for size in [1, 5, 100_000] {
            let shared = sized(24, 80, (10, 20));
            let text = format!("a\x1b]1337;File=name=eA==;inline=1:{data}\x07b");
            for part in text.as_bytes().chunks(size) {
                shared.feed(part, |_| {});
            }
            let core = shared.view();
            let picture = core.pictures.get(1).expect("a picture");
            assert_eq!(picture.pixels.size, [35, 50]);
            let [r, g, b, _] = picture.pixels.pixels[40].to_array();
            assert!(r > 180 && g < 60 && b < 60, "{r} {g} {b}");
            assert_eq!(tiles(&core).len(), 4 * 3);
            // Text goes on right of the last row.
            assert_eq!(core.screen().cell(2, 5).unwrap().contents(), "b");
        }
        // Eight cells wide with the right proportions, and a download that is not shown.
        let shared = sized(24, 80, (10, 20));
        feed(
            &shared,
            &format!("\x1b]1337;File=inline=1;width=7:{data}\x1b\\"),
        );
        assert_eq!(
            shared.view().pictures.get(1).unwrap().pixels.size,
            [70, 100]
        );
        let shared = sized(24, 80, (10, 20));
        feed(&shared, &format!("\x1b]1337;File=name=eA==:{data}\x1b\\"));
        assert!(shared.view().pictures.get(1).is_none());
    }
}

#[test]
fn pictures_are_drawn_in_their_cells() {
    for scale in [1., 1.5, 2.] {
        let mut remote = Remote::sized(vec2(800., 500.), scale);
        let (w, h) = remote.ui.state().shared.view().events().cell.unwrap();
        let (width, height) = (usize::from(w) * 3 + 2, usize::from(h) * 2);
        remote.say(&format!("\x1b[3;5H{}", sixel(width, height)));
        assert_eq!(remote.ui.state().screen.pictures.len(), 1);
        let mut found = vec![];
        for shape in &remote.ui.output().shapes {
            if let egui::Shape::Mesh(mesh) = &shape.shape {
                found.push(mesh.calc_bounds());
            }
        }
        assert_eq!(found.len(), 2, "One strip for every row");
        let bounds = found[0].union(found[1]);
        let pixels = bounds.size() * scale;
        assert!((pixels.x - width as f32).abs() < 0.01, "{pixels:?}");
        assert!((pixels.y - height as f32).abs() < 0.01, "{pixels:?}");
        let (cell, area) = remote.grid();
        let at = area + vec2(4. * cell.x, 2. * cell.y);
        assert!((bounds.min - at).length() < 0.01, "{bounds:?} {at:?}");
        remote.say("\x1b[2J");
        assert!(remote.ui.state().screen.pictures.is_empty());
    }
}
