use super::{
    core::{folder, Filter, Shared},
    keys::{mouse, sequence, Mouse},
    mouse::web_address,
    session::Refused,
    *,
};
use egui::{
    pos2, vec2, Color32, Event, ImeEvent, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2,
};
use egui_kittest::{kittest::Queryable, Harness};
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

#[cfg(windows)]
mod console;
mod flood;
mod grid;
mod keyboard;
mod pictures;
mod resize;

const ALT_CTRL: Modifiers = Modifiers {
    alt: true,
    ctrl: true,
    shift: false,
    mac_cmd: false,
    command: true,
};

fn screen(rows: u16, cols: u16, scrollback: usize) -> Shared {
    Shared::new(rows, cols, scrollback)
}
fn feed(shared: &Shared, data: &str) -> String {
    let replies = std::cell::RefCell::new(vec![]);
    shared.feed(data.as_bytes(), |r| replies.borrow_mut().extend(r));
    String::from_utf8(replies.into_inner()).unwrap()
}
fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}
#[track_caller]
fn wait(mut done: impl FnMut() -> bool) {
    // Starting a console takes many seconds while other tests keep all processors busy.
    const LIMIT: Duration = Duration::from_secs(60);
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < LIMIT, "Timed out");
        thread::sleep(Duration::from_millis(5));
    }
}

/// A terminal on a built-in link, with the test in the role of the remote side.
struct Remote {
    ui: Harness<'static, Terminal>,
    input: Receiver<Input>,
    output: SyncSender<Vec<u8>>,
}
impl Remote {
    fn new() -> Self {
        Self::with_step(0.25)
    }
    fn with_step(seconds: f32) -> Self {
        Self::build(seconds, vec2(800., 500.), 1.)
    }
    fn sized(size: egui::Vec2, scale: f32) -> Self {
        Self::build(0.25, size, scale)
    }
    /// Size of a cell and the corner of the first one, in points.
    fn grid(&self) -> (egui::Vec2, Pos2) {
        let scale = self.ui.ctx.pixels_per_point();
        let (w, h) = self.ui.state().shared.view().events().cell.unwrap();
        let bounds = self
            .ui
            .get_by_label("Terminal screen")
            .raw_bounds()
            .unwrap();
        let snap = |v: f64, add: f32| ((v as f32 + add) * scale).round() / scale;
        (
            vec2(f32::from(w), f32::from(h)) / scale,
            pos2(snap(bounds.x0, 6.), snap(bounds.y0, 4.)),
        )
    }
    fn build(seconds: f32, size: egui::Vec2, scale: f32) -> Self {
        let (tx, input) = mpsc::channel();
        let (output, rx) = mpsc::sync_channel(64);
        let terminal = Terminal::from_link(Link {
            input: tx,
            output: rx,
        });
        let mut ui = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(scale)
            .with_step_dt(seconds)
            .build_ui_state(|ui, t: &mut Terminal| t.show(ui), terminal);
        ui.run();
        let mut remote = Self { ui, input, output };
        remote.sent();
        remote
    }
    fn say(&mut self, text: &str) {
        let before = self.generation();
        self.output.send(text.as_bytes().to_vec()).unwrap();
        wait(|| self.generation() > before);
        // Taking the lock proves that the reader finished this message.
        thread::sleep(Duration::from_millis(20));
        self.ui.run();
    }
    fn generation(&self) -> u64 {
        self.ui.state().shared.generation.load(Ordering::Acquire)
    }
    fn sent(&mut self) -> String {
        let mut bytes = vec![];
        while let Ok(input) = self.input.recv_timeout(Duration::from_millis(5)) {
            if let Input::Data(data) = input {
                bytes.extend(data);
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
    fn events(&mut self, modifiers: Modifiers, events: Vec<Event>) {
        self.ui.input_mut().modifiers = modifiers;
        self.ui.input_mut().events.extend(events);
        self.ui.run();
        self.ui.input_mut().modifiers = Modifiers::NONE;
    }
    fn key(&mut self, key: Key, modifiers: Modifiers, text: Option<&str>) {
        let mut events = vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }];
        events.extend(text.map(|t| Event::Text(t.into())));
        self.events(modifiers, events);
    }
    /// Center of a cell on screen.
    fn at(&self, row: u16, col: u16) -> Pos2 {
        let font = egui::FontId::monospace(self.ui.state().font_size);
        let (w, h) = self
            .ui
            .ctx
            .fonts(|f| (f.glyph_width(&font, 'M').round(), f.row_height(&font)));
        let bounds = self
            .ui
            .get_by_label("Terminal screen")
            .raw_bounds()
            .unwrap();
        pos2(bounds.x0 as f32 + 6., bounds.y0 as f32 + 4.)
            + vec2(
                (f32::from(col) + 0.5) * w,
                (f32::from(row) + 0.5) * (h.ceil() + 1.),
            )
    }
    fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) {
        self.events(
            modifiers,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                },
            ],
        );
    }
    fn click(&mut self, row: u16, col: u16, modifiers: Modifiers) {
        let pos = self.at(row, col);
        self.button(pos, PointerButton::Primary, true, modifiers);
        self.button(pos, PointerButton::Primary, false, modifiers);
    }
    fn drag(&mut self, from: (u16, u16), to: (u16, u16), modifiers: Modifiers) {
        let (a, b) = (self.at(from.0, from.1), self.at(to.0, to.1));
        self.button(a, PointerButton::Primary, true, modifiers);
        self.events(modifiers, vec![Event::PointerMoved(b)]);
        self.button(b, PointerButton::Primary, false, modifiers);
    }
    fn selection(&self) -> String {
        let t = self.ui.state();
        let (a, b) = t.selected().expect("a selection");
        t.shared.view().text_between(a, b)
    }
}

#[test]
fn shell_round_trip() -> Result<()> {
    #[cfg(windows)]
    let (shell, args, input) = ("cmd.exe", vec!["/D".into()], "set /a 12345+6789\rexit\r");
    #[cfg(unix)]
    let (shell, args, input) = ("/bin/sh", vec![], "echo $((12345+6789))\rexit\r");
    let mut tab = Terminal::spawn(shell, &args)?;
    #[cfg(windows)]
    wait(|| !tab.text().is_empty());
    tab.send(input);
    wait(|| tab.exited() && tab.text().contains("19134"));
    Ok(())
}
#[cfg(windows)]
#[test]
fn console_keeps_its_place_when_the_window_grows() -> Result<()> {
    let mut tab = Terminal::spawn("cmd.exe", &["/D".into(), "/Q".into()])?;
    wait(|| tab.text().contains('>'));
    tab.send("for /L %i in (1,1,60) do @echo row %i\r");
    wait(|| tab.text().contains("row 60\n\n"));
    // As in the window, the next resize waits for the redraw of this one. The new prompt may
    // still be on its way.
    let redrawn = |tab: &Terminal| wait(|| tab.shared.view().resized.is_none());
    tab.resize(45, 100, vec2(800., 900.));
    redrawn(&tab);
    tab.send("echo grown\r");
    wait(|| tab.text().contains("\ngrown"));
    tab.resize(20, 100, vec2(800., 400.));
    redrawn(&tab);
    tab.send("echo smaller\r");
    wait(|| tab.text().contains("\nsmaller"));
    let text = tab.text();
    for i in 1..=60 {
        let row = format!("row {i}");
        assert_eq!(text.lines().filter(|l| *l == row).count(), 1, "{text}");
    }
    let order = ["row 60", "grown", "smaller"].map(|s| text.lines().position(|l| l == s));
    assert!(order.is_sorted() && order[0].is_some(), "{text}");
    Ok(())
}

#[test]
fn scrolling_past_the_screen_height_is_safe() {
    let shared = screen(3, 10, 100);
    for i in 0..50 {
        feed(&shared, &format!("line {i}\r\n"));
    }
    let mut core = shared.view();
    for offset in [0, 1, 3, 4, 20, 48, 1000] {
        core.parser.screen_mut().set_scrollback(offset);
        let top = core.screen().contents();
        assert!(
            top.starts_with(&format!("line {}", 48 - offset.min(48))),
            "{top}"
        );
    }
}
#[test]
fn queries_are_answered_across_chunks() {
    let shared = screen(24, 80, 100);
    assert_eq!(feed(&shared, "abc\x1b["), "");
    assert_eq!(feed(&shared, "6nxyz\x1b[6n"), "\x1b[1;4R\x1b[1;7R");
    assert_eq!(feed(&shared, "\x1b[c\x1b[5n"), "\x1b[?62;4;22c\x1b[0n");
    shared.view().events().colors = [[1, 2, 3], [255, 0, 16], [0; 3]];
    assert_eq!(
        feed(&shared, "\x1b]11;?\x07"),
        "\x1b]11;rgb:ffff/0000/1010\x1b\\"
    );
    // Clipboard reads stay unanswered.
    assert_eq!(feed(&shared, "\x1b]52;c;?\x07"), "");
    let flood = feed(&shared, &"\x1b[6n".repeat(100_000));
    assert!(flood.len() < 200 * 4096);
}
#[test]
fn title_folder_and_bell() {
    let shared = screen(24, 80, 100);
    feed(&shared, "\x1b]0;build; step\u{202e} 2\x07\x07");
    feed(&shared, "\x1b]7;file://host/srv/my%20files\x1b\\");
    let mut core = shared.view();
    assert_eq!(core.events().title.as_deref(), Some("build; step 2"));
    assert_eq!(core.events().folder.as_deref(), Some("/srv/my files"));
    assert!(shared.bell.load(Ordering::Relaxed));
    drop(core);
    assert_eq!(folder(b"file:///C:/Users/a").as_deref(), Some("C:/Users/a"));
    assert_eq!(folder(b"file://h/a%0Arm"), None);
    assert_eq!(folder(b"file://h/a%zz"), None);
    assert_eq!(folder(b"file://h/a%f"), None);
    assert_eq!(folder(b"file://h/%ff"), None);
    assert_eq!(folder(b"http://h/a"), None);
}
#[test]
fn line_drawing_set_becomes_unicode() {
    let shared = screen(5, 20, 10);
    feed(&shared, "\x1b(0lqk\x1b(Blqk\x1b)0\x0eqx\x0fqx");
    assert_eq!(shared.view().text(), "┌─┐lqk─│qx");
}
#[test]
fn filter_bounds_hostile_sequences() {
    let mut filter = Filter::default();
    let mut out = vec![];
    let title = [b"\x1b]0;".to_vec(), vec![b'a'; 1_000_000]].concat();
    assert_eq!(filter.feed(&title, &mut out), title.len());
    assert!(out.len() < 10_000);
    let shared = screen(24, 80, 1000);
    feed(&shared, &String::from_utf8(title).unwrap());
    feed(&shared, "still hidden\x07shown\x1b[65535bX");
    assert_eq!(shared.view().text(), "shownX");
    assert_eq!(shared.view().events().title, None);
}
#[test]
fn emoji_selector_at_the_edge_is_safe() {
    let shared = screen(3, 4, 10);
    feed(&shared, "abc⚠\u{fe0f}\x1b[Hwxyz\r\n→\u{feff}ﬁ");
    assert_eq!(shared.view().text(), "wxyz\n→\u{feff}ﬁ");
    // The same bytes split over reads.
    let shared = screen(3, 4, 10);
    for byte in "⚠\u{fe0f}é".bytes() {
        shared.feed(&[byte], |_| {});
    }
    assert_eq!(shared.view().text(), "⚠é");
}
#[test]
fn random_output_never_breaks_the_screen() {
    // Small screens and cut sequences reach the most unusual parser states.
    let parts = [
        "\x1b[",
        "\x1b]",
        "\x1b",
        "7",
        "8",
        "M",
        "c",
        "?1049h",
        "?1049l",
        "?6h",
        ";",
        "2",
        "9999",
        "r",
        "H",
        "J",
        "K",
        "L",
        "M",
        "P",
        "@",
        "S",
        "T",
        "b",
        "界",
        "e\u{301}",
        "\u{fe0f}",
        "❤",
        "\n",
        "\r",
        "\t",
        "\x08",
        "long text here",
        "\x07",
        "\x18",
        "m",
        "38;5;1",
    ];
    let mut seed = 7_u64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let shared = screen(2, 3, 20);
    for i in 0..15_000 {
        feed(&shared, parts[next(parts.len())]);
        if i % 40 == 0 {
            let mut core = shared.view();
            let (rows, cols) = (2 + next(6) as u16, 3 + next(12) as u16);
            match next(3) {
                0 => core.reflow(rows, cols),
                kind => core.resize(rows, cols, kind == 1),
            }
            core.scroll(next(30) as i64 - 10);
            let (first, end) = (core.first(), core.end());
            core.text_between((first, 0), (end, 500));
            core.around((end - 1, 0));
        }
        assert!(lock(&shared.warning).is_none(), "The parser failed");
    }
}

#[test]
fn selection_stays_on_its_text() {
    let shared = screen(4, 20, 50);
    for i in 0..20 {
        feed(&shared, &format!("line {i}\r\n"));
    }
    let mut core = shared.view();
    let line = core.first() + 18;
    assert_eq!(
        core.text_between((line, 0), (line + 1, 5)),
        "line 18\nline 1"
    );
    core.scroll(7);
    drop(core);
    for i in 20..60 {
        feed(&shared, &format!("line {i}\r\n"));
    }
    let mut core = shared.view();
    assert_eq!(core.text_between((line, 0), (line, 19)), "line 18");
    // Reading does not move the view, which follows its own text.
    assert_eq!(core.screen().scrollback(), 47);
    drop(core);
    for i in 60..200 {
        feed(&shared, &format!("line {i}\r\n"));
    }
    // Discarded lines are gone, not replaced by others.
    assert_eq!(shared.view().text_between((line, 0), (line, 19)), "");
}
#[test]
fn line_numbers_survive_clearing_and_reset() {
    let shared = screen(4, 20, 50);
    feed(&shared, &"x\r\n".repeat(30));
    let top = shared.view().top();
    feed(&shared, "\x1b[3J");
    assert_eq!(shared.view().top(), top);
    feed(&shared, "\x1b[?1049hfull\x1b[?1049l");
    assert_eq!(shared.view().top(), top);
    feed(&shared, "\x1bc");
    assert!(shared.view().top() >= top);
}
#[test]
fn copy_joins_wrapped_rows() {
    let shared = screen(5, 10, 50);
    feed(&shared, "abcdefghijklmno  \r\nnext 界界 z  \r\n");
    let mut core = shared.view();
    assert_eq!(
        core.text_between((0, 0), (2, 9)),
        "abcdefghijklmno\nnext 界界"
    );
    // Starting on the second half of a wide character takes all of it.
    assert_eq!(core.text_between((2, 6), (2, 8)), "界界");
    let (line, i) = core.around((1, 2));
    assert_eq!((line.at[0], line.chars[i], line.end), ((0, 0), 'm', 2));
}
#[test]
fn scrollback_change_keeps_the_screen() {
    let shared = screen(5, 20, 100);
    for i in 0..60 {
        feed(&shared, &format!("\x1b[3{}mline {i}\r\n", i % 8));
    }
    feed(&shared, "prompt\x1b[2D\x1b[?2004h");
    let mut core = shared.view();
    let (text, visible) = (core.text(), core.screen().contents());
    let (cursor, top) = (core.screen().cursor_position(), core.top());
    assert!(core.set_capacity(500));
    assert_eq!(core.text(), text);
    assert_eq!(core.screen().contents(), visible);
    assert_eq!(core.screen().cursor_position(), cursor);
    assert!(core.screen().bracketed_paste());
    assert_eq!(core.top(), top);
    assert!(core.set_capacity(10));
    assert_eq!(core.top(), top);
    assert_eq!(core.screen().contents(), visible);
    drop(core);
    feed(&shared, "\x1b[?1049h");
    assert!(!shared.view().set_capacity(200));
}

#[test]
fn search_covers_scrollback_and_new_output() {
    let shared = screen(4, 10, 5000);
    for i in 0..4000 {
        feed(&shared, &format!("row {i}\r\n"));
    }
    // This match continues on the next row.
    feed(&shared, "12345 Needle 1\r\n");
    let mut find = find::Find::default();
    find.query = "needle".into();
    let generation = || shared.generation.load(Ordering::Acquire);
    let run = |find: &mut find::Find| {
        let mut rounds = 0;
        while find.update(&mut shared.view(), generation()) {
            rounds += 1;
        }
        rounds
    };
    assert!(run(&mut find) >= 2, "One frame must not read everything");
    assert_eq!(find.matches, [((4000, 6), (4001, 1))]);
    assert_eq!(find.index(), Some(0));
    feed(&shared, "needle\r\n");
    run(&mut find);
    assert_eq!(find.matches.len(), 2);
    find.step(&mut shared.view(), true);
    assert_eq!(find.index(), Some(1));
    find.step(&mut shared.view(), true);
    assert_eq!(find.index(), Some(0));
    find.query = "row 7".into();
    run(&mut find);
    assert_eq!(find.matches.len(), 111);
    while find.index() != Some(0) {
        find.step(&mut shared.view(), false);
    }
    let core = shared.view();
    let view = core.top() - core.screen().scrollback() as u64;
    assert!((view..view + 4).contains(&7));
    drop(core);
    find.query = "needle".into();
    find.case = true;
    run(&mut find);
    assert_eq!(find.matches.len(), 1);
}

#[test]
fn key_sequences() {
    let shift = Modifiers::SHIFT;
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let alt = Modifiers::ALT;
    let none = Modifiers::NONE;
    for (key, m, application, expected) in [
        (Key::ArrowUp, none, false, "\x1b[A"),
        (Key::ArrowUp, none, true, "\x1bOA"),
        (Key::ArrowUp, ctrl, true, "\x1b[1;5A"),
        (Key::ArrowLeft, shift | alt, false, "\x1b[1;4D"),
        (Key::Home, none, true, "\x1bOH"),
        (Key::F1, none, false, "\x1bOP"),
        (Key::F4, shift, false, "\x1b[1;2S"),
        (Key::F5, ctrl, false, "\x1b[15;5~"),
        (Key::Delete, none, false, "\x1b[3~"),
        (Key::PageUp, alt, false, "\x1b[5;3~"),
        (Key::Tab, shift, false, "\x1b[Z"),
        (Key::Backspace, none, false, "\x7f"),
        (Key::Backspace, ctrl, false, "\x08"),
        (Key::Backspace, alt, false, "\x1b\x7f"),
        (Key::Enter, alt, false, "\x1b\r"),
        (Key::C, ctrl, false, "\x03"),
        (Key::Z, ctrl, false, "\x1a"),
        (Key::X, ctrl | alt, false, "\x1b\x18"),
        (Key::Space, ctrl, false, "\0"),
        (Key::OpenBracket, ctrl, false, "\x1b"),
        (Key::Backslash, ctrl, false, "\x1c"),
        (Key::CloseBracket, ctrl, false, "\x1d"),
        (Key::Num6, ctrl, false, "\x1e"),
        (Key::Slash, ctrl, false, "\x1f"),
    ] {
        assert_eq!(
            sequence(key, m, application).as_deref(),
            Some(expected),
            "{key:?} {m:?}"
        );
    }
    assert_eq!(sequence(Key::A, none, false), None);
}
#[test]
fn mouse_reports() {
    use MouseProtocolEncoding as E;
    use MouseProtocolMode as M;
    let report =
        |kind, button, at, mode, encoding| mouse(kind, button, at, Modifiers::NONE, mode, encoding);
    let sgr = |kind, button, mode| {
        report(kind, button, (4, 299), mode, E::Sgr).map(|b| String::from_utf8(b).unwrap())
    };
    let (press, release, moved) = (Mouse::Press, Mouse::Release, Mouse::Move);
    assert_eq!(sgr(press, 0, M::PressRelease).unwrap(), "\x1b[<0;300;5M");
    assert_eq!(sgr(release, 2, M::PressRelease).unwrap(), "\x1b[<2;300;5m");
    assert_eq!(sgr(moved, 0, M::PressRelease), None);
    assert_eq!(sgr(moved, 0, M::ButtonMotion).unwrap(), "\x1b[<32;300;5M");
    assert_eq!(sgr(moved, 3, M::ButtonMotion), None);
    assert_eq!(sgr(moved, 3, M::AnyMotion).unwrap(), "\x1b[<35;300;5M");
    assert_eq!(sgr(release, 0, M::Press), None);
    assert_eq!(sgr(press, 64, M::Press).unwrap(), "\x1b[<64;300;5M");
    assert_eq!(
        report(release, 0, (0, 1), M::PressRelease, E::Default).unwrap(),
        b"\x1b[M#\"!"
    );
    assert_eq!(
        report(press, 0, (0, 222), M::Press, E::Default).unwrap()[4],
        255
    );
    assert_eq!(report(press, 0, (0, 223), M::Press, E::Default), None);
    assert_eq!(
        report(press, 0, (0, 223), M::Press, E::Utf8).unwrap(),
        "\x1b[M \u{100}!".as_bytes()
    );
}

#[test]
fn paste_is_sanitized() {
    assert_eq!(paste::clean("a\r\nb\nc\td"), ("a\rb\rc\td".into(), 0));
    let (text, removed) = paste::clean("x\x1b[20\x1b[201~1~rm\x03\u{9b}31m\x7f");
    assert_eq!((text.as_str(), removed), ("xrm31m", 5));
    let pending = paste::Pending::new("ls\u{200b} -l");
    assert!(pending.risky());
    assert_eq!((pending.hidden, pending.lines), (1, 1));
    assert_eq!(pending.preview, ["ls<U+200B> -l"]);
    assert!(!paste::Pending::new("ls -l").risky());
    let long = paste::Pending::new(&"echo\n".repeat(20));
    assert_eq!(long.lines, 20);
    assert_eq!(long.preview.last().unwrap(), "... and 12 more");
}
#[test]
fn web_addresses_are_found_and_limited() {
    let found = |text: &str| -> Vec<String> {
        let text = chars(text);
        paint::urls(&text)
            .into_iter()
            .map(|(a, b)| text[a..b].iter().collect())
            .collect()
    };
    assert_eq!(
        found("see https://example.com/a?b=1&c=(d). And (http://x.org/y)."),
        ["https://example.com/a?b=1&c=(d)", "http://x.org/y"]
    );
    assert_eq!(
        found("<HTTPS://a.b/c>,'http://[::1]:80/'"),
        ["HTTPS://a.b/c", "http://[::1]:80/"]
    );
    assert!(found("file:///etc javascript:alert(1) http:// xhttp://a https://").is_empty());
    assert!(web_address("https://example.com/a").is_some());
    for text in [
        "file:///c:/x.exe",
        "javascript:alert(1)",
        "ms-msdt:/id",
        "http://",
    ] {
        assert_eq!(web_address(text), None);
    }
}
#[test]
fn words_are_highlighted_carefully() {
    let found = |text: &str| -> Vec<(String, usize)> {
        let text = chars(text);
        paint::highlights(&text)
            .into_iter()
            .map(|(a, b, c)| (text[a..b].iter().collect(), c))
            .collect()
    };
    assert_eq!(
        found("[ERROR] Failed: 10.0.0.12:8080 refused. warning, ok"),
        [
            ("ERROR".into(), 1),
            ("Failed".into(), 1),
            ("10.0.0.12:8080".into(), 6),
            ("refused".into(), 1),
            ("warning".into(), 3),
            ("ok".into(), 2)
        ]
    );
    assert!(
        found("cat error.log terror my-error /var/fail/x 1.2.3 300.1.1.1 1.2.3.4.5").is_empty()
    );
}
#[test]
fn schemes_are_known() {
    assert!(SCHEMES.len() >= 6);
    let mut seen = std::collections::HashSet::new();
    for name in SCHEMES {
        assert!(seen.insert(paint::find(name).background), "{name}");
    }
    let default = paint::find("Signalmast").background;
    assert_eq!(paint::find("").background, default);
    assert_eq!(paint::find("missing").background, default);
}

#[test]
fn log_is_plain_text_and_stays_in_its_folder() {
    assert_eq!(log::safe_name("../../a b:c\\d"), "a_b_c_d");
    assert_eq!(log::safe_name(".."), "terminal");
    assert_eq!(log::stamp(951_782_399), "20000228-235959Z");
    assert_eq!(log::stamp(951_782_400), "20000229-000000Z");
    let folder = tempfile::tempdir().unwrap();
    let (tx, input) = mpsc::channel();
    let (output, rx) = mpsc::sync_channel(64);
    let mut terminal = Terminal::from_link(Link {
        input: tx,
        output: rx,
    });
    terminal.set_name("../lab");
    terminal.configure(&Prefs {
        log_folder: folder.path().join("logs").to_string_lossy().into(),
        ..Default::default()
    });
    let mut expected = String::new();
    for i in 0..800 {
        output
            .send(format!("\x1b[31mline {i}\x1b[0m\r\n").into_bytes())
            .unwrap();
        expected += &format!("line {i}\n");
    }
    output
        .send(b"$ lz\x08s\x1b[?1049hhidden\x1b[?1049l\r\nend".to_vec())
        .unwrap();
    expected += "$ ls\nend\n";
    let read = || {
        let files: Vec<_> = std::fs::read_dir(folder.path().join("logs"))
            .map(|d| d.flatten().collect())
            .unwrap_or_default();
        assert!(files.len() < 2);
        files.first().map_or(String::new(), |f| {
            assert!(f.file_name().to_string_lossy().starts_with("lab-"));
            std::fs::read_to_string(f.path()).unwrap()
        })
    };
    // Written while the session is still open.
    wait(|| read() == expected);
    drop((terminal, input));
}
#[test]
fn a_busy_disk_does_not_end_the_log() {
    let (log, _worker) = log::stalled();
    let start = Instant::now();
    for i in 0..2000 {
        log.write(format!("line {i}\r\n").into_bytes()).unwrap();
    }
    assert!(start.elapsed() < Duration::from_secs(1));
}
/// Virus scanners and editors map files, and Windows then refuses to shorten them.
#[cfg(windows)]
#[test]
fn a_log_that_another_program_reads_goes_on() {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{Foundation::*, System::Memory::*};
    let folder = tempfile::tempdir().unwrap();
    let (tx, _input) = mpsc::channel();
    let (output, rx) = mpsc::sync_channel(64);
    let mut terminal = Terminal::from_link(Link {
        input: tx,
        output: rx,
    });
    terminal.set_name("lab");
    terminal.configure(&Prefs {
        log_folder: folder.path().to_string_lossy().into(),
        ..Default::default()
    });
    let path = || std::fs::read_dir(folder.path()).unwrap().flatten().next();
    let read = || {
        path().map_or(String::new(), |f| {
            std::fs::read_to_string(f.path()).unwrap()
        })
    };
    output.send(b"a long line of text".to_vec()).unwrap();
    wait(|| read() == "a long line of text\n");
    let file = std::fs::File::open(path().unwrap().path()).unwrap();
    // SAFETY: the file is open, and the view is closed below.
    let (map, view) = unsafe {
        let handle = HANDLE(file.as_raw_handle());
        let map = CreateFileMappingW(handle, None, PAGE_READONLY, 0, 0, None).unwrap();
        (map, MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0))
    };
    assert!(!view.Value.is_null());
    output.send(b"\r\x1b[Kshort".to_vec()).unwrap();
    wait(|| read().starts_with("short\n"));
    assert!(terminal.shared.warning.lock().unwrap().is_none());
    // SAFETY: both were made above.
    unsafe {
        UnmapViewOfFile(view).unwrap();
        CloseHandle(map).unwrap();
    }
    drop(file);
    wait(|| read() == "short\n");
}
#[test]
fn log_failure_is_a_warning() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("file");
    std::fs::write(&file, "x").unwrap();
    let mut remote = Remote::new();
    remote.ui.state_mut().configure(&Prefs {
        log_folder: file.to_string_lossy().into(),
        ..Default::default()
    });
    wait(|| lock(&remote.ui.state().shared.warning).is_some());
    remote.say("still working");
    assert!(remote.ui.state().text().contains("still working"));
}

#[test]
fn typed_input_is_recorded_and_sent_input_is_not() {
    let mut remote = Remote::new();
    remote.key(Key::A, Modifiers::NONE, Some("a"));
    remote.ui.state_mut().send("macro\r");
    remote.key(Key::Enter, Modifiers::NONE, None);
    assert_eq!(remote.sent(), "amacro\r\r");
    assert_eq!(remote.ui.state_mut().take_typed(), ["a", "\r"]);
    assert!(remote.ui.state_mut().take_typed().is_empty());
    remote.say("output");
    assert!(remote.ui.state_mut().take_activity());
    assert!(!remote.ui.state_mut().take_activity());
}
#[test]
fn alt_and_altgr_type_what_the_user_means() {
    let mut remote = Remote::new();
    // AltGr+Q on a German keyboard.
    remote.key(Key::Q, ALT_CTRL, Some("@"));
    assert_eq!(remote.sent(), "@");
    if !cfg!(target_os = "macos") {
        remote.key(Key::F, Modifiers::ALT, Some("f"));
        assert_eq!(remote.sent(), "\x1bf");
    }
    remote.key(Key::X, ALT_CTRL, None);
    assert_eq!(remote.sent(), "\x1b\x18");
}
#[test]
fn large_input_is_sent_whole_or_not_at_all() {
    let mut remote = Remote::new();
    remote.say("\x1b[?2004h");
    let text = "é".repeat(2_000_000);
    remote.events(Modifiers::NONE, vec![Event::Paste(text.clone())]);
    assert_eq!(remote.sent(), format!("\x1b[200~{text}\x1b[201~"));
    remote.events(
        Modifiers::NONE,
        vec![Event::Paste("x".repeat(MAX_INPUT + 1))],
    );
    assert_eq!(remote.sent(), "");
    assert!(lock(&remote.ui.state().shared.warning).is_some());
    // The queue of a PTY refuses a message that does not fit.
    let (tx, rx) = mpsc::channel();
    let sink = Sink::Pty(tx, Arc::default());
    assert_eq!(sink.send(vec![0; MAX_INPUT - 1]), Ok(()));
    assert_eq!(sink.send(vec![0; 2]), Err(Refused::Busy));
    assert_eq!(sink.send(vec![0; 1]), Ok(()));
    drop(rx);
}
#[test]
fn a_failed_write_is_shown_and_stops_later_input() {
    /// Takes a few bytes and then fails, while the program goes on.
    struct Failing(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Failing {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let mut taken = lock(&self.0);
            if taken.len() == 3 {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            taken.push(buf[0]);
            Ok(1)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let taken = Arc::default();
    let shared = Arc::new(screen(24, 80, 100));
    let sink = session::input(Box::new(Failing(Arc::clone(&taken))), shared.clone());
    let mut terminal = Terminal::build(shared.clone(), Arc::new(sink));
    assert!(terminal.push(b"12".to_vec()));
    assert!(terminal.push(b"34".to_vec()));
    let warning = || lock(&shared.warning).take();
    let mut shown = None;
    wait(|| {
        shown = warning();
        shown.is_some()
    });
    assert!(shown.unwrap().contains("only in part"));
    assert!(!terminal.exited());
    assert!(!terminal.push(b"5".to_vec()));
    assert!(warning().unwrap().contains("nothing more is sent"));
    assert_eq!(terminal.sink.send(vec![b'6']), Err(Refused::Broken));
    assert_eq!(*lock(&taken), b"123");
}
#[test]
fn multiline_paste_waits_for_confirmation() {
    let mut remote = Remote::new();
    remote.events(
        Modifiers::NONE,
        vec![Event::Paste("one\ntwo".into()), Event::Text("x".into())],
    );
    assert_eq!(remote.sent(), "");
    remote.key(Key::Escape, Modifiers::NONE, None);
    assert!(remote.ui.state().paste.is_none());
    assert_eq!(remote.sent(), "");
    remote.events(Modifiers::NONE, vec![Event::Paste("one\ntwo".into())]);
    remote.key(Key::Enter, Modifiers::NONE, None);
    assert_eq!(remote.sent(), "one\rtwo");
    assert_eq!(remote.ui.state_mut().take_typed(), ["one\rtwo"]);
    remote.ui.state_mut().configure(&Prefs {
        confirm_multiline_paste: false,
        ..Default::default()
    });
    remote.events(Modifiers::NONE, vec![Event::Paste("a\nb".into())]);
    assert_eq!(remote.sent(), "a\rb");
}
#[test]
fn copy_key_copies_or_interrupts() {
    let mut remote = Remote::new();
    remote.say("hello brave world");
    let ctrl = Modifiers::CTRL;
    if !cfg!(target_os = "macos") {
        remote.events(ctrl, vec![Event::Copy]);
        assert_eq!(remote.sent(), "\x03");
    }
    remote.events(ctrl | Modifiers::SHIFT, vec![Event::Copy]);
    assert_eq!(remote.sent(), "");
    remote.drag((0, 6), (0, 10), Modifiers::NONE);
    assert_eq!(remote.selection(), "brave");
    remote.events(ctrl, vec![Event::Copy]);
    assert_eq!(remote.sent(), "");
    assert!(remote.ui.state().selection.is_none());
}
#[test]
fn clicks_select_words_and_lines() {
    let mut remote = Remote::with_step(0.01);
    remote.say("cat /var/log/syslog now\r\nsecond");
    remote.click(0, 8, Modifiers::NONE);
    assert!(remote.ui.state().selection.is_none());
    remote.click(0, 8, Modifiers::NONE);
    assert_eq!(remote.selection(), "/var/log/syslog");
    remote.click(0, 8, Modifiers::NONE);
    assert_eq!(remote.selection(), "cat /var/log/syslog now");
    remote.click(1, 2, Modifiers::SHIFT);
    assert_eq!(remote.selection(), "cat /var/log/syslog now\nsec");
}
#[test]
fn programs_get_the_mouse_unless_shift_is_held() {
    let mut remote = Remote::new();
    remote.say("mouse text\x1b[?1000h\x1b[?1006h");
    remote.sent();
    remote.click(0, 2, Modifiers::NONE);
    assert_eq!(remote.sent(), "\x1b[<0;3;1M\x1b[<0;3;1m");
    remote.drag((0, 0), (0, 4), Modifiers::SHIFT);
    assert_eq!(remote.selection(), "mouse");
    assert_eq!(remote.sent(), "");
    let wheel = |delta: f32, modifiers| Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0., delta),
        modifiers,
    };
    remote.events(Modifiers::NONE, vec![wheel(1., Modifiers::NONE)]);
    assert_eq!(remote.sent(), "\x1b[<64;5;1M");
    remote.say("\x1b[?1000l\x1b[?1049h");
    remote.events(Modifiers::NONE, vec![wheel(-1., Modifiers::NONE)]);
    assert_eq!(remote.sent(), "\x1b[B".repeat(3));
    remote.events(Modifiers::CTRL, vec![wheel(1., Modifiers::CTRL)]);
    assert_eq!(remote.ui.state().font_size, 15.);
}
#[test]
fn focus_changes_are_reported_when_asked() {
    let mut remote = Remote::new();
    remote.say("\x1b[?1004h");
    remote.ui.input_mut().focused = false;
    remote.ui.run();
    remote.ui.input_mut().focused = true;
    remote.ui.run();
    assert_eq!(remote.sent(), "\x1b[O\x1b[I");
}
#[test]
fn search_bar_finds_and_returns_focus() {
    let mut remote = Remote::new();
    remote.say(&"alpha\r\nbeta\r\n".repeat(100));
    remote.ui.state_mut().open_find();
    remote.ui.run();
    remote.events(Modifiers::NONE, vec![Event::Text("ALPHA".into())]);
    assert_eq!(remote.sent(), "");
    assert!(remote.ui.query_by_label("100 of 100").is_some());
    remote.key(Key::Enter, Modifiers::NONE, None);
    assert!(remote.ui.query_by_label("99 of 100").is_some());
    remote.ui.get_by_label("Aa").click();
    remote.ui.run();
    assert!(remote.ui.query_by_label("0 found").is_some());
    remote.ui.state_mut().open_find();
    remote.ui.run();
    remote.key(Key::Escape, Modifiers::NONE, None);
    assert!(!remote.ui.state().find.open);
    remote.key(Key::Z, Modifiers::NONE, Some("z"));
    assert_eq!(remote.sent(), "z");
}
#[test]
fn ended_session_stays_readable() {
    let mut remote = Remote::new();
    remote.say(&"kept line\r\n".repeat(80));
    let (closed, _) = mpsc::sync_channel(1);
    drop(std::mem::replace(&mut remote.output, closed));
    wait(|| remote.ui.state_mut().exited());
    remote.ui.run();
    remote.key(Key::PageUp, Modifiers::SHIFT, None);
    assert!(remote.ui.state().shared.view().screen().scrollback() > 0);
    remote.drag((0, 0), (0, 3), Modifiers::NONE);
    assert_eq!(remote.selection(), "kept");
    remote.key(Key::A, Modifiers::NONE, Some("a"));
    assert_eq!(remote.sent(), "");
    assert!(lock(&remote.ui.state().shared.warning).is_none());
}
#[test]
fn closing_the_tab_ends_the_worker() {
    let (done, ended) = mpsc::channel();
    let link = Link::spawn(move |worker| {
        while worker.input.recv().is_ok() {}
        let _ = done.send(());
        Ok(())
    });
    let terminal = Terminal::from_link(link);
    drop(terminal);
    ended.recv_timeout(Duration::from_secs(5)).unwrap();
}
#[test]
fn large_output_leaves_the_window_responsive() {
    let shared = Arc::new(screen(50, 160, 10_000));
    let line = "\x1b[32mok\x1b[0m some ordinary build output with a path /usr/lib/x.so\r\n";
    let data = line.repeat(2_000_000 / line.len());
    let writer = shared.clone();
    let start = Instant::now();
    let reader = thread::spawn(move || writer.feed(data.as_bytes(), |_| {}));
    let mut worst = Duration::ZERO;
    while !reader.is_finished() {
        let asked = Instant::now();
        drop(shared.view());
        worst = worst.max(asked.elapsed());
        thread::sleep(Duration::from_millis(1));
    }
    let total = start.elapsed();
    println!("2 MB in {total:?}, longest wait {worst:?}");
    // Both are far shorter, unless other tests keep all processors busy.
    assert!(total < Duration::from_secs(60), "{total:?}");
    assert!(worst < Duration::from_secs(2), "{worst:?}");
    assert_eq!(shared.view().screen().scrollback_len(), 10_000);
}
