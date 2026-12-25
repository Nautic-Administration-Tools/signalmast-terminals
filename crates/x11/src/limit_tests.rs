//! Programs that ask for too much, or in an unusual order.
use super::{
    model::*,
    region::Rect,
    server::lock,
    tests::{bench, Client},
    wire::*,
};
use std::time::{Duration, Instant};

fn pause() {
    std::thread::sleep(Duration::from_millis(150))
}
fn property(c: &mut Client, op: u8, w: u32, atom: u32, ty: u32, format: u8, data: &[u8]) {
    let head = [
        w,
        atom,
        ty,
        format as u32,
        (data.len() * 8 / format as usize) as u32,
    ];
    let mut b: Vec<u8> = head.iter().flat_map(|v| v.to_le_bytes()).collect();
    b.extend(data);
    c.ask_bytes(op, 0, &b)
}

#[test]
fn x11_requests_keep_their_order_when_the_display_was_grabbed() {
    let b = bench(false);
    let [mut one, mut two, mut three] = [0; 3].map(|_| Client::new(&b));
    let w = two.window(ROOT, Rect::new(0, 0, 9, 9), &[]);
    two.sync();
    one.ask(36, 0, &[]);
    one.sync();
    // Both wait for the first program. The second one sends its requests in two parts.
    two.ask(36, 0, &[]);
    two.ask(37, 0, &[]);
    property(&mut two, 18, w, 39, 31, 8, b"old!");
    pause();
    property(&mut two, 18, w, 39, 31, 8, b"new!");
    three.ask(36, 0, &[]);
    three.ask(37, 0, &[]);
    pause();
    one.ask(37, 0, &[]);
    two.ask(20, 0, &[w, 39, 31, 0, 1]);
    assert_eq!(&two.reply()[32..], b"new!");
    three.sync();
    one.sync()
}

#[test]
fn x11_windows_cannot_be_nested_without_end() {
    let b = bench(false);
    let mut c = Client::new(&b);
    let mut bottom = ROOT;
    let mut refused = false;
    for _ in 0..20 {
        let top = c.window(ROOT, Rect::new(0, 0, 9, 9), &[]);
        let mut at = top;
        for _ in 0..480 {
            at = c.window(at, Rect::new(0, 0, 9, 9), &[])
        }
        c.sync();
        if bottom != ROOT {
            c.ask(7, 0, &[top, bottom, 0]);
            c.ask(43, 0, &[]);
            let r = c.reply_or_error();
            if r[0] == 0 {
                assert_eq!(r[1], BAD_ALLOC);
                c.reply();
                refused = true
            }
        }
        bottom = at
    }
    assert!(refused);
    // Map, move and remove everything.
    c.ask(9, 0, &[ROOT]);
    c.sync();
    drop(c);
    Client::new(&b).sync()
}

/// The parent shows little of such a window, so the window itself needs no memory.
#[test]
fn x11_pictures_of_huge_windows_are_refused() {
    let b = bench(false);
    let mut c = Client::new(&b);
    let top = c.window(ROOT, Rect::new(0, 0, 50, 50), &[]);
    let huge = c.window(top, Rect::new(0, 0, 65535, 65535), &[]);
    c.ask(9, 0, &[top]);
    c.ask(8, 0, &[top]);
    c.sync();
    c.ask(73, 2, &[huge, 0, 0xffff_ffff, !0]);
    let r = c.reply();
    assert_eq!((r[0], r[1]), (0, BAD_ALLOC));
    // RENDER: pictures of the window and of a pixmap, then Composite.
    let (map, from, to) = (c.id(), c.id(), c.id());
    c.ask(53, 24, &[map, ROOT, 9 | (9 << 16)]);
    c.ask(132, 4, &[from, huge, 2, 0]);
    c.ask(132, 4, &[to, map, 2, 0]);
    c.ask(132, 8, &[1, from, 0, to, 0, 0, 0, 9 | (9 << 16)]);
    let r = c.reply();
    assert_eq!((r[0], r[1]), (0, BAD_ALLOC));
    c.sync()
}

#[test]
fn x11_pointers_and_regions_count_as_memory() {
    let b = bench(false);
    let mut c = Client::new(&b);
    let map = c.id();
    c.ask(53, 1, &[map, ROOT, 256 | (256 << 16)]);
    c.sync();
    let make = |c: &mut Client, id: u32| {
        c.ask(93, 0, &[id, map, map, 0, 0xffff_0000, 0xffff_ffff, 0]);
        c.ask(43, 0, &[]);
        let r = c.reply_or_error();
        if r[0] == 0 {
            c.reply();
        }
        r[0] == 1
    };
    let gc = c.id();
    c.ask(55, 0, &[gc, map, 4, 1]);
    c.ask(70, 0, &[map, gc, 0, 256 | (256 << 16)]);
    let ids: Vec<u32> = (0..1000).map(|_| c.id()).collect();
    let made = ids.iter().take_while(|i| make(&mut c, **i)).count();
    assert!((300..1000).contains(&made), "{made}");
    // There is room again after some are gone.
    for i in &ids[..10] {
        c.ask(95, 0, &[*i])
    }
    assert!(make(&mut c, ids[made]))
}

#[test]
fn x11_windows_of_this_computer_are_limited() {
    let b = bench(false);
    let mut c = Client::new(&b);
    let all: Vec<u32> = (0..1010)
        .map(|_| c.window(ROOT, Rect::new(0, 0, 5, 5), &[(0x200, 1)]))
        .collect();
    c.sync();
    for w in &all[..1000] {
        c.ask(8, 0, &[*w])
    }
    c.sync();
    c.ask(8, 0, &[all[1000]]);
    let r = c.reply();
    assert_eq!((r[0], r[1]), (0, BAD_ALLOC));
    c.ask(10, 0, &[all[0]]);
    c.ask(8, 0, &[all[1000]]);
    c.sync()
}

#[test]
fn x11_programs_cannot_move_their_windows_out_of_reach() {
    let b = bench(false);
    let mut c = Client::new(&b);
    let w = c.window(ROOT, Rect::new(100, 100, 200, 100), &[]);
    c.ask(8, 0, &[w]);
    let place = |c: &mut Client, x: i16, y: i16| {
        c.ask(12, 0, &[w, 3, x as u16 as u32, y as u16 as u32]);
        c.sync();
        lock(&b.seen).windows[&w].2
    };
    // Partly outside is normal.
    assert_eq!(place(&mut c, -50, 300), Rect::new(-50, 300, 200, 100));
    for (x, y) in [(-3000, 50), (30000, 30000), (50, -500)] {
        let r = place(&mut c, x, y);
        let screen = Rect::new(0, 0, 1280, 800);
        assert!(screen.has(r.x1, r.y1), "{r:?}")
    }
}

/// Only a program in use may change the clipboard of this computer.
#[test]
fn x11_clipboard_is_closed_to_programs_in_the_background() {
    let b = bench(false);
    let mut c = Client::new(&b);
    let w = c.window(ROOT, Rect::new(100, 100, 200, 100), &[]);
    c.ask(8, 0, &[w]);
    c.sync();
    let atom = |c: &mut Client, name: &[u8]| {
        let mut body = (name.len() as u32).to_le_bytes().to_vec();
        body.extend(name);
        c.ask_bytes(16, 0, &body);
        u32::from_le_bytes(c.reply()[8..12].try_into().unwrap())
    };
    let clipboard = atom(&mut c, b"CLIPBOARD");
    let mut copy = |text: &[u8]| {
        lock(&b.seen).clipboard = None;
        c.events.clear();
        c.ask(22, 0, &[w, clipboard, 0]);
        c.sync();
        let e = c.events.iter().find(|e| e[0] == 30).unwrap().clone();
        let at = |i: usize| u32::from_le_bytes(e[i..i + 4].try_into().unwrap());
        let (to, target, prop) = (at(12), at(20), at(24));
        property(&mut c, 18, to, prop, target, 8, text);
        // A change that the program caused itself is no sign of the user.
        let r = Rect::new(5, 5, 90, 90);
        b.run.send(Input::Placed(w, r));
        pause();
        let answer = [to, 0, 31, 0, to, clipboard, target, prop, 0, 0];
        c.ask(25, 0, &answer);
        c.sync();
        let got = lock(&b.seen).clipboard.clone();
        got
    };
    assert_eq!(copy(b"hidden"), None);
    b.run.send(Input::Focus(w));
    assert_eq!(copy(b"wanted").as_deref(), Some("wanted"));
    b.run.send(Input::Focus(0));
    assert_eq!(copy(b"just after").as_deref(), Some("just after"));
    let end = Instant::now() + Duration::from_millis(2100);
    while Instant::now() < end {
        pause()
    }
    assert_eq!(copy(b"later"), None);
}

#[test]
fn x11_titles_cannot_hide_the_name_of_the_session() {
    let p = Prop {
        ty: 31,
        format: 8,
        data: "Pay\u{202e}pal\u{2066}\n".into(),
    };
    assert_eq!(super::wm::text(&p), "Paypal")
}
