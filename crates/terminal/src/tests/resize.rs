use super::*;

#[test]
fn copy_joins_lines_after_a_resize() {
    let shared = screen(4, 20, 100);
    let long = "The quick brown fox jumps over the lazy dog again and again.";
    let wide = "一二三四五六七八九十甲乙丙丁";
    feed(
        &shared,
        &format!("{long}\r\nshort\r\nx{wide}\r\nlast\r\nend"),
    );
    let all = format!("{long}\nshort\nx{wide}\nlast\nend");
    let read = |shared: &Shared| {
        let mut core = shared.view();
        let end = (core.end() - 1, core.cols() - 1);
        let first = core.first();
        let copy = core.text_between((first, 0), end);
        assert_eq!(copy.trim_end_matches('\n'), core.text());
        core.text()
    };
    assert_eq!(read(&shared), all);
    // Looking at old rows makes vt100 forget some wraps.
    shared.view().scroll(100);
    assert_eq!(read(&shared), all);
    shared.view().scroll(-100);
    for cols in [40, 100, 33, 120] {
        shared.view().resize(4, cols, false);
        assert_eq!(read(&shared), all, "{cols} columns");
    }
    let mut core = shared.view();
    let (line, _) = core.around((1, 3));
    assert_eq!(line.chars.iter().collect::<String>().trim_end(), long);
    drop(core);

    // A line that a program changes is on its own again.
    let shared = screen(4, 10, 100);
    feed(&shared, "abcdefghijklm");
    shared.view().resize(4, 20, false);
    assert_eq!(read(&shared), "abcdefghijklm");
    feed(&shared, "\x1b[1;1HX");
    assert_eq!(read(&shared), "Xbcdefghij\nklm");
}

#[test]
fn narrower_window_keeps_scrolled_text() {
    let shared = screen(3, 30, 100);
    feed(
        &shared,
        "a line of exactly thirty chars\r\nabcdefghijklmnopqrstuvwxyz\r\n",
    );
    feed(&shared, "1\r\n2\r\n3\r\n4");
    shared.view().resize(3, 12, false);
    let copy = shared.view().text_between((0, 0), (1, 11));
    assert_eq!(
        copy,
        "a line of exactly thirty chars\nabcdefghijklmnopqrstuvwxyz"
    );
}

/// Output that crosses a resize scrolls the console host by another number of rows.
#[test]
fn console_redraw_does_not_overwrite_lines() {
    let shared = screen(10, 40, 100);
    for i in 1..=9 {
        feed(&shared, &format!("row {i}\r\n"));
    }
    // The host already has a prompt in its last row that did not arrive yet.
    shared.view().resize(5, 40, true);
    let rows = |from: i32, to: i32| -> String {
        (from..=to).map(|i| format!("row {i}\x1b[K\r\n")).collect()
    };
    feed(
        &shared,
        &format!("\x1b[?25l\x1b[H{}\x1b[K\r\n>\x1b[K\x1b[?25h", rows(7, 9)),
    );
    let all: Vec<_> = (1..=9).map(|i| format!("row {i}")).collect();
    assert_eq!(shared.view().text(), all.join("\n") + "\n\n>");
    // A redraw of the expected rows moves nothing.
    shared.view().resize(8, 40, true);
    let top = shared.view().top();
    feed(
        &shared,
        &format!(
            "\x1b[?25l\x1b[8;8;40t\x1b[H{}\x1b[K\r\n>\x1b[K\x1b[?25h",
            rows(7, 9)
        ),
    );
    assert_eq!(shared.view().top(), top);
    assert_eq!(shared.view().text(), all.join("\n") + "\n\n>");
}

#[test]
fn screen_wraps_again_like_the_newer_console_host() {
    let shared = screen(5, 10, 100);
    feed(
        &shared,
        "old1\r\nold2\r\nabcdefghijklmnopqrstuvwxyz\r\n\r\n\x1b[31m$ 你好界w",
    );
    let all = "old1\nold2\nabcdefghijklmnopqrstuvwxyz\n\n$ 你好界w";
    let steps = [
        (5, 20, (3, 9)),
        (5, 6, (4, 3)),
        (3, 10, (2, 9)),
        (8, 40, (2, 9)),
    ];
    for (rows, cols, cursor) in steps {
        let mut core = shared.view();
        core.reflow(rows, cols);
        assert_eq!(core.text(), all, "{cols} columns");
        assert_eq!(core.screen().cursor_position(), cursor, "{cols} columns");
        assert_eq!(core.screen().fgcolor(), vt100::Color::Idx(1));
    }
}

/// Lines of every length and script, sizes at random, and more output in between.
#[test]
fn random_sizes_keep_every_line() {
    for seed in 1..=120_u64 {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut next = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };
        let shared = screen(8, 30, 2000);
        let mut all: Vec<String> = vec![];
        let mut steps = vec![];
        for _ in 0..12 {
            for _ in 0..next(7) {
                let wide = next(4) == 0;
                let mut line = format!("{}:", all.len());
                for i in 0..next(90) {
                    line.push(if wide && next(3) > 0 {
                        '漢'
                    } else {
                        char::from(b'a' + (i % 26) as u8)
                    });
                }
                if next(6) == 0 {
                    line.clear();
                }
                feed(&shared, &format!("{line}\r\n"));
                all.push(line);
            }
            let (rows, mut cols) = (2 + next(14) as u16, 10 + next(60) as u16);
            let kind = if seed % 2 == 0 { "reflow" } else { "resize" };
            if kind == "resize" {
                // Without wrapping again a narrower screen cuts its rows off.
                cols = cols.max(shared.view().cols())
            }
            steps.push(format!("{kind} {rows}x{cols}"));
            let mut core = shared.view();
            if kind == "reflow" {
                core.reflow(rows, cols)
            } else {
                core.resize(rows, cols, false)
            }
            let text = core.text();
            assert_eq!(
                text.trim_end_matches('\n'),
                all.join("\n").trim_end_matches('\n'),
                "seed {seed}: {steps:?}"
            );
        }
    }
}

/// Bash in Cygwin behind telnetd redraws its own prompt after every new size.
#[test]
#[ignore = "requires SIGNALMAST_CYGWIN"]
fn live_shell_keeps_its_lines_when_the_size_changes() {
    let folder = tempfile::tempdir().unwrap();
    let login = folder.path().join("login.sh");
    std::fs::write(
        &login,
        "#!/bin/bash\nPS1='$ ' exec /bin/bash --norc --noprofile -i\n",
    )
    .unwrap();
    let login = crate::cygwin::path(&login);
    let (_server, port) = crate::cygwin::inetd(&["/usr/sbin/telnetd", "-h", "-E", &login]);
    let mut tab = Terminal::from_link(crate::telnet::connect(&crate::protocol::Profile {
        kind: crate::protocol::Kind::Telnet,
        host: "127.0.0.1".into(),
        port,
        ..Default::default()
    }));
    wait(|| tab.text().ends_with("\n$"));
    let long: String = ('a'..='z').cycle().take(230).collect();
    tab.send(&format!("echo {long}\r"));
    wait(|| tab.text().contains(&format!("\n{long}\n$")));
    let sizes = [(45, 100), (20, 60), (30, 140), (8, 45), (40, 200)];
    for (i, (rows, cols)) in sizes.into_iter().enumerate() {
        tab.resize(rows, cols, vec2(800., 900.));
        thread::sleep(Duration::from_millis(700));
        tab.send(&format!("echo step{i}\r"));
        wait(|| tab.text().contains(&format!("\nstep{i}\n$")));
    }
    let text = tab.text();
    println!("{text}");
    assert!(text.contains(&format!("\n{long}\n")));
    assert_eq!(text.matches("$ echo step").count(), sizes.len());
}
