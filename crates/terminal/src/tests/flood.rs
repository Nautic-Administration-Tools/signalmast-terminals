use super::*;

/// Run this alone. It prints the numbers for the release notes.
#[test]
#[ignore = "requires a quiet machine, prints timings"]
fn flood() {
    let mut data = String::new();
    for i in 0..200_000 {
        data.push_str(&format!(
            "\x1b[32m{i:>7}\x1b[0m Jan 12 10:24:03 web-01 daemon[{}]: request finished in 12 ms, status 200\r\n",
            i % 9973
        ));
    }
    let times: Vec<_> = (0..5)
        .map(|_| {
            let shared = screen(50, 160, 10_000);
            let start = Instant::now();
            for part in data.as_bytes().chunks(16384) {
                shared.feed(part, |_| {});
            }
            start.elapsed()
        })
        .collect();
    println!("200,000 lines, {} bytes: {times:?}", data.len());

    let mut remote = Remote::new();
    let lines: Vec<&str> = data.lines().collect();
    let mut frames = vec![];
    for part in lines[..15_000].chunks(100) {
        let shared = remote.ui.state().shared.clone();
        shared.feed(part.join("\r\n").as_bytes(), |_| {});
        let start = Instant::now();
        remote.ui.step();
        frames.push(start.elapsed());
    }
    frames.sort();
    println!(
        "frame with new content: median {:?}",
        frames[frames.len() / 2]
    );
}

#[test]
#[ignore = "requires a quiet machine, prints timings"]
fn paint_speed() {
    let log = "\x1b[32m  12345\x1b[0m Jan 12 10:24:03 web-01 daemon[77]: request finished in 12 ms";
    for (name, line) in [("log", log.to_owned()), ("boxes", "│─┼".repeat(80))] {
        let mut remote = Remote::sized(vec2(1900., 1000.), 1.);
        let shared = remote.ui.state().shared.clone();
        let (mut fresh, mut same, mut tessellate, mut shapes) = (vec![], vec![], vec![], 0);
        for k in 0..40 {
            let rows: String = (0..60)
                .map(|r| format!("{:03}{line}\x1b[0m\r\n", (k * 61 + r) % 1000))
                .collect();
            shared.feed(format!("\x1b[H{rows}").as_bytes(), |_| {});
            for times in [&mut fresh, &mut same] {
                let start = Instant::now();
                remote.ui.step();
                times.push(start.elapsed());
            }
            let output = remote.ui.output().shapes.clone();
            shapes = output.len();
            let start = Instant::now();
            let _ = remote.ui.ctx.tessellate(output, 1.);
            tessellate.push(start.elapsed());
        }
        let [fresh, same, tessellate] = [fresh, same, tessellate].map(|mut times| {
            times.sort();
            times[times.len() / 2]
        });
        println!(
            "{name} {:?}: new content {fresh:?}, unchanged {same:?}, tessellation {tessellate:?}, {shapes} shapes",
            remote.ui.state().size
        );
    }
}
