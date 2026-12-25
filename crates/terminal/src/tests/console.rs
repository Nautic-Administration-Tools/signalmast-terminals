//! The console host of Windows, or the one beside the test program when its files are there.
use super::*;

fn bundled() -> bool {
    super::super::console::Host::bundled().is_some()
}
fn shell() -> Terminal {
    let tab = Terminal::spawn("cmd.exe", &["/D".into(), "/Q".into()]).unwrap();
    wait(|| tab.text().contains('>'));
    tab
}

#[test]
fn pictures_pass_the_bundled_console() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.six");
    // Four rows of the 20 pixels that the console host counts with.
    std::fs::write(&file, format!("A{}\r\nafter\r\n", pictures::sixel(40, 80))).unwrap();
    let mut tab = shell();
    tab.shared.view().events().cell = Some((10, 20));
    tab.send(&format!("type \"{}\"\r", file.display()));
    wait(|| tab.text().contains("\nafter"));
    let count = tab.shared.view().pictures.usage().0;
    assert_eq!(count, usize::from(bundled()));
    let text = tab.text();
    let rows: Vec<_> = text.lines().skip_while(|l| *l != "A").collect();
    assert_eq!(rows[if bundled() { 4 } else { 1 }], "after", "{text}");
}

#[test]
fn console_wraps_interrupts_and_exits() {
    let mut tab = shell();
    let long: String = ('a'..='z').cycle().take(230).collect();
    tab.send(&format!("echo {long}\r"));
    wait(|| tab.text().contains(&format!("\n{long}\n")));
    tab.send("ping -t 127.0.0.1\r");
    wait(|| tab.text().matches("127.0.0.1").count() > 2);
    tab.send("\x03");
    wait(|| tab.text().trim_end().ends_with('>'));
    tab.send("echo 日本語 é €\r");
    wait(|| tab.text().contains("\n日本語 é €\n"));
    tab.send("exit\r");
    wait(|| tab.exited());
}

/// Compare the hosts: run this once with the files beside the test program and once without.
#[test]
#[ignore = "requires a quiet machine, prints timings"]
fn console_speed() {
    println!("bundled host: {}", bundled());
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("lines.txt");
    let data: String = (0..200_000)
        .map(|i| {
            format!(
                "{i:>7} Jan 12 10:24:03 web-01 daemon: request finished in 12 ms, status 200\r\n"
            )
        })
        .collect();
    std::fs::write(&lines, data).unwrap();
    let image = dir.path().join("image.txt");
    let png = crate::base64(include_bytes!("../../../../assets/signalmast-term.png"));
    std::fs::write(
        &image,
        format!("\x1b]1337;File=inline=1;height=3:{png}\x07done\r\n"),
    )
    .unwrap();
    for _ in 0..3 {
        let start = Instant::now();
        let mut tab = shell();
        println!("start {:?}", start.elapsed());
        let start = Instant::now();
        tab.send(&format!("type \"{}\"\r", image.display()));
        wait(|| tab.text().contains("done\n"));
        let count = tab.shared.view().pictures.usage().0;
        println!("80 KB inline image {:?}, shown {count}", start.elapsed());
        let start = Instant::now();
        tab.send(&format!("type \"{}\"\r", lines.display()));
        wait(|| {
            let mut core = tab.shared.view();
            let end = core.end();
            core.text_between((end - 5, 0), (end - 1, 99))
                .contains(" 199999 Jan")
        });
        println!("200,000 lines {:?}", start.elapsed());
        let start = Instant::now();
        tab.send("exit\r");
        wait(|| tab.exited());
        println!("exit {:?}", start.elapsed());
    }
}

/// Both hosts and the screen agree on every row, whatever the window does.
#[test]
fn console_text_survives_every_size() {
    let mut tab = shell();
    let long: String = ('a'..='z').cycle().take(230).collect();
    tab.send(&format!("echo {long}\r"));
    wait(|| tab.text().contains(&format!("\n{long}\n")));
    let sizes = [
        (45, 100),
        (20, 100),
        (20, 130),
        (30, 60),
        (12, 90),
        (40, 200),
    ];
    for (i, (rows, cols)) in sizes.into_iter().enumerate() {
        wait(|| tab.text().ends_with('>'));
        tab.resize(rows, cols, vec2(800., 900.));
        wait(|| tab.shared.view().resized.is_none());
        tab.send(&format!("echo step{i}\r"));
        wait(|| tab.text().contains(&format!("\nstep{i}\n")));
    }
    wait(|| tab.text().ends_with('>'));
    let text = tab.text();
    println!("{text}");
    let steps: Vec<_> = text.lines().filter(|l| l.starts_with("step")).collect();
    assert_eq!(
        steps,
        ["step0", "step1", "step2", "step3", "step4", "step5"]
    );
    let typed = text.lines().filter(|l| l.contains(">echo step")).count();
    assert_eq!(typed, sizes.len(), "{text}");
}

/// Start tests/lab/pictures.py. It prints a port. SIGNALMAST_TEST_SSH has the OpenSSH arguments
/// for that port, with `|` between them.
#[test]
#[ignore = "requires tests/lab/pictures.py and SIGNALMAST_TEST_SSH"]
fn pictures_pass_openssh() {
    let args = std::env::var("SIGNALMAST_TEST_SSH").unwrap();
    let args: Vec<String> = args.split('|').map(String::from).collect();
    let mut tab = Terminal::spawn("ssh.exe", &args).unwrap();
    tab.shared.view().events().cell = Some((8, 16));
    wait(|| tab.exited() && tab.text().contains("end"));
    let text = tab.text();
    println!("{text}");
    let row = |name: &str| text.lines().position(|l| l.starts_with(name)).expect(name);
    if bundled() {
        assert_eq!(tab.shared.view().pictures.usage().0, 2);
        assert_eq!(row("after") - row("before"), 6);
        // The server got the answers of this terminal, and the cursor is where it expects.
        assert!(text.contains("answers ?62;4;22c 6;16;8t"), "{text}");
        assert!(text.contains("moved 4"), "{text}");
    } else {
        assert_eq!(row("after") - row("before"), 2);
    }
}

/// A shell that edits its line itself, with a full screen program in between.
#[test]
fn powershell_keeps_its_place() {
    let args = ["-NoLogo", "-NoProfile"].map(String::from);
    let mut tab = Terminal::spawn("powershell.exe", &args).unwrap();
    wait(|| tab.text().ends_with('>'));
    let sizes = [(40, 120), (20, 50), (25, 90)];
    for (i, (rows, cols)) in sizes.into_iter().enumerate() {
        tab.send(&format!("echo {}{i}\r", "x".repeat(70)));
        wait(|| tab.text().contains(&format!("\n{}{i}\n", "x".repeat(70))));
        wait(|| tab.text().ends_with('>'));
        tab.resize(rows, cols, vec2(800., 900.));
        wait(|| tab.shared.view().resized.is_none());
        tab.send(&format!("echo step{i}\r"));
        wait(|| tab.text().contains(&format!("\nstep{i}\n")));
        tab.send("[Console]::Write([char]27+'[?1049hfull'+[char]27+'[?1049l')\r");
        wait(|| tab.text().ends_with('>'));
    }
    let text = tab.text();
    println!("{text}");
    for i in 0..sizes.len() {
        assert_eq!(text.matches(&format!("\nstep{i}\n")).count(), 1, "{text}");
    }
}
