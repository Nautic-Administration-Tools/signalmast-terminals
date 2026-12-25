//! Headless UI tests. They use fictional profiles and a locked, empty catalog. Settings go to a
//! temporary folder, so nothing reads or writes the settings, catalog or vault on this machine.
use super::*;
use egui::{accesskit::Role, Event, Key, Modifiers, PointerButton, Pos2};
use egui_kittest::{kittest::Queryable, Harness};
use link::{Input, Link};
use std::sync::mpsc;

fn app() -> App {
    let mut app = App {
        home: true,
        locked: true,
        ..Default::default()
    };
    app.local.hints_seen = true;
    app.set_profiles(
        [
            ("Development/Web server", Kind::Ssh),
            ("Office/Windows desktop", Kind::Rdp),
        ]
        .map(|(name, kind)| Profile {
            name: name.into(),
            kind,
            host: "example.invalid".into(),
            ..Default::default()
        })
        .into(),
    );
    app
}
fn harness() -> Harness<'static, App> {
    paced(0.25)
}
/// `dt` is the time between frames. Double clicks need a short one.
fn paced(dt: f32) -> Harness<'static, App> {
    let mut harness = Harness::builder()
        .with_size([1150., 745.])
        .with_step_dt(dt)
        .build_eframe(|cc| {
            let app = app();
            app.display.apply(&cc.egui_ctx);
            app
        });
    harness.run();
    harness
}
/// A terminal tab without a process. Input arrives in the receiver.
fn tab(app: &mut App, name: &str) -> (u64, mpsc::Receiver<Input>, mpsc::SyncSender<Vec<u8>>) {
    let (input, received) = mpsc::channel();
    let (send, output) = mpsc::sync_channel(8);
    let term = Terminal::from_link(Link { input, output });
    let p = Profile {
        name: name.into(),
        host: "example.invalid".into(),
        ..Default::default()
    };
    let id = app.add_tab(p, View::Shell(term), None, Place::default());
    (id, received, send)
}
fn received(rx: &mpsc::Receiver<Input>) -> String {
    let mut out = Vec::new();
    // The terminal forwards input from its own thread.
    while let Ok(i) = rx.recv_timeout(Duration::from_millis(200)) {
        if let Input::Data(b) = i {
            out.extend(b)
        }
    }
    String::from_utf8(out).unwrap()
}
fn names(app: &App) -> Vec<String> {
    app.tabs.iter().map(Tab::label).collect()
}
fn row(h: &Harness<App>, name: &str) -> bool {
    // Home cards have other names, so a match is a row of the tree.
    h.query_by_role_and_label(Role::Button, name).is_some()
}
fn center(h: &Harness<App>, name: &str) -> Pos2 {
    let r = h
        .get_by_role_and_label(Role::Button, name)
        .raw_bounds()
        .unwrap();
    egui::pos2((r.x0 + r.x1) as f32 / 2., (r.y0 + r.y1) as f32 / 2.)
}
fn press(h: &mut Harness<App>, pos: Pos2, button: PointerButton, pressed: bool) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.input_mut().events.push(Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    });
    h.step();
}
fn click(h: &mut Harness<App>, pos: Pos2, button: PointerButton) {
    press(h, pos, button, true);
    press(h, pos, button, false);
}
fn type_text(h: &mut Harness<App>, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run();
}

#[test]
fn session_tree_follows_the_filter() {
    let mut h = harness();
    assert!(row(&h, "Web server"));
    assert!(row(&h, "Windows desktop"));
    h.state_mut().filter = "web".into();
    h.run();
    assert!(row(&h, "Web server"));
    assert!(!row(&h, "Windows desktop"));
}

#[test]
fn one_click_selects_and_two_connect() {
    let mut h = paced(0.05);
    // A saved login stops before the connection, so the test starts no process.
    h.state_mut().profiles[0].login = "Lab".into();
    let at = center(&h, "Web server");
    click(&mut h, at, PointerButton::Primary);
    assert_eq!(
        h.state().tree.selected,
        Some(workspace::Pick::Item(0)),
        "one click selects"
    );
    assert!(h.state().pending.is_none());
    click(&mut h, at, PointerButton::Primary);
    assert!(h.state().pending.is_some(), "the second click connects");
}

#[test]
fn single_click_setting_connects_at_once() {
    let mut h = harness();
    h.state_mut().profiles[0].login = "Lab".into();
    h.state_mut().display.single_click = true;
    h.run();
    let at = center(&h, "Web server");
    click(&mut h, at, PointerButton::Primary);
    assert!(h.state().pending.is_some());
}

#[test]
fn arrow_down_moves_from_the_filter_to_a_result() {
    let mut h = harness();
    h.state_mut().profiles[1].login = "Lab".into();
    h.press_key_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::F);
    h.run();
    type_text(&mut h, "windows");
    assert_eq!(h.state().filter, "windows");
    h.press_key(Key::ArrowDown);
    h.run();
    assert_eq!(
        h.state().tree.selected,
        Some(workspace::Pick::Item(1)),
        "the folder above the result is skipped"
    );
    h.press_key(Key::Enter);
    h.run();
    assert_eq!(
        h.state().pending.as_ref().unwrap().name,
        "Office/Windows desktop"
    );
}

#[test]
fn open_all_asks_above_five() {
    let mut a = app();
    let p = a.profiles[0].clone();
    a.open_all(vec![p.clone(); 5]);
    assert_eq!((a.queue.len(), a.open_many.len()), (5, 0));
    a.queue.clear();
    a.open_all(vec![p; 6]);
    assert_eq!((a.queue.len(), a.open_many.len()), (0, 6));
    assert!(a.modal());
}

#[test]
fn moving_a_session_saves_it_and_keeps_the_favorite() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = app();
    a.locked = false;
    a.settings.source = dir.path().join("tree.json").to_string_lossy().into_owned();
    let p = a.profiles[0].clone();
    a.toggle_favorite(&p);
    assert!(a.move_to(&p.name, Some(0), "Office"), "{}", a.error);
    assert_eq!(a.profiles[0].name, "Office/Web server");
    a.update_index();
    assert_eq!(a.index.favorites, [0]);
    let saved = catalog::Snapshot::read(&a.settings.source).unwrap();
    assert_eq!(saved.profiles[0].name, "Office/Web server");
    assert_eq!(appearance::Local::read().favorites.len(), 1);
}

#[test]
fn dragging_a_session_to_a_folder_moves_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    h.state_mut().locked = false;
    h.state_mut().settings.source = dir.path().join("tree.json").to_string_lossy().into_owned();
    let from = center(&h, "Web server");
    let r = h.get_by_label("Office").raw_bounds().unwrap();
    let to = egui::pos2(r.x0 as f32 + 60., ((r.y0 + r.y1) / 2.) as f32);
    press(&mut h, from, PointerButton::Primary, true);
    for step in 1..=5 {
        let p = from + (to - from) * (step as f32 / 5.);
        h.input_mut().events.push(Event::PointerMoved(p));
        h.step();
    }
    press(&mut h, to, PointerButton::Primary, false);
    h.run();
    assert_eq!(h.state().profiles[0].name, "Office/Web server");
    assert!(h.state().pending.is_none() && h.state().tabs.is_empty());
}

#[test]
fn split_dividers_move_and_stay_in_range() {
    let mut h = harness();
    let (a, _rx1, _o1) = tab(h.state_mut(), "A");
    let (b, _rx2, _o2) = tab(h.state_mut(), "B");
    h.state_mut().split = Some(split::Layout::new(vec![a, b], 2));
    h.run();
    let r = h.get_by_label("Column divider").raw_bounds().unwrap();
    let from = egui::pos2(((r.x0 + r.x1) / 2.) as f32, ((r.y0 + r.y1) / 2.) as f32);
    press(&mut h, from, PointerButton::Primary, true);
    let to = from + egui::vec2(120., 0.);
    h.input_mut().events.push(Event::PointerMoved(to));
    h.step();
    assert!(h.state().split.as_ref().unwrap().x > 0.55);
    let far = from + egui::vec2(5000., 0.);
    h.input_mut().events.push(Event::PointerMoved(far));
    h.step();
    press(&mut h, far, PointerButton::Primary, false);
    assert_eq!(h.state().split.as_ref().unwrap().x, 0.85);
}

#[test]
fn settings_open_switch_page_and_close() {
    let mut h = harness();
    h.get_by_role_and_label(Role::Button, "Settings").click();
    h.run();
    assert!(h.query_by_label("Server catalog").is_some());
    h.get_by_label("Shortcuts").click();
    h.run();
    assert_eq!(h.state().page, 3);
    assert!(h.query_by_label("Toggle fullscreen").is_some());
    h.get_by_label("Close").click();
    h.run();
    assert!(h.state().config.is_none());
}

#[test]
fn terminal_preferences_are_saved_and_used() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().run(Cmd::Settings(2), &ctx);
    h.run();
    h.get_by_label("Copy text when it is selected").click();
    h.get_by_label("Ask before pasting more than one line")
        .click();
    h.run();
    assert!(
        !h.state().display.terminal.copy_on_select,
        "nothing changes before Apply"
    );
    h.get_by_label("Apply preferences").click();
    h.run();
    assert!(h.state().config.is_none());
    let saved = appearance::Display::read().terminal;
    assert!(saved.copy_on_select && !saved.confirm_multiline_paste);
    assert!(h.state().display.terminal.copy_on_select);
}

#[test]
fn a_missing_log_folder_is_refused() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().run(Cmd::Settings(2), &ctx);
    h.state_mut().draft.terminal.log_folder = "no such folder here".into();
    h.run();
    h.get_by_label("Apply preferences").click();
    h.run();
    assert!(h.state().error.contains("log folder"));
    assert!(h.state().display.terminal.log_folder.is_empty());
}

#[test]
fn new_session_shortcut_opens_the_ssh_editor() {
    let mut h = harness();
    h.press_key_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::N);
    h.run();
    assert_eq!(h.state().edit.as_ref().unwrap().1.kind, Kind::Ssh);
    h.get_by_label("Cancel").click();
    h.run();
    assert!(h.state().edit.is_none());
    assert!(h.state().tabs.is_empty());
}

#[test]
fn locked_catalog_refuses_to_save_a_session() {
    let mut h = harness();
    h.state_mut().edit = Some((
        None,
        Profile {
            name: "Lab".into(),
            host: "example.invalid".into(),
            ..Default::default()
        },
    ));
    h.run();
    h.get_by_label("Save session").click();
    h.run();
    assert_eq!(h.state().profiles.len(), 2);
    assert!(h.state().edit.is_some());
    assert!(h.state().error.contains("Refresh the catalog"));
}

#[test]
fn quick_connect_explains_and_refuses_passwords() {
    let mut h = harness();
    h.press_key_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::Q);
    h.run();
    type_text(&mut h, "ssh al:secret@web01");
    assert!(h
        .query_by_label_contains("Remove the password from the address")
        .is_some());
    h.press_key(Key::Enter);
    h.run();
    assert!(h.state().tabs.is_empty() && h.state().quick_history.is_empty());
    h.state_mut().quick.text = "vnc://desk:1".into();
    h.run();
    assert!(h.query_by_label("VNC   desk   port 5901").is_some());
}

#[test]
fn palette_finds_and_runs_a_command() {
    let mut h = harness();
    h.press_key_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::P);
    h.run();
    assert!(h.state().palette.is_some());
    type_text(&mut h, "shortc");
    h.press_key(Key::Enter);
    h.run();
    assert!(h.state().palette.is_none());
    assert!(h.state().config.is_some());
    assert_eq!(h.state().page, 3);
}

#[test]
fn the_toolbar_button_opens_the_palette() {
    let mut h = harness();
    let r = h.get_by_label("Commands").raw_bounds().unwrap();
    let at = egui::pos2((r.x0 + r.x1) as f32 / 2., (r.y0 + r.y1) as f32 / 2.);
    for pressed in [true, false] {
        h.input_mut().events.extend([
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
        h.step();
    }
    h.run();
    assert!(h.state().palette.is_some());
}

#[test]
fn palette_opens_a_session_and_escape_closes_it() {
    let mut h = harness();
    h.state_mut().profiles[1].login = "Lab".into();
    let ctx = h.ctx.clone();
    h.state_mut().run(Cmd::Palette, &ctx);
    h.run();
    h.press_key(Key::Escape);
    h.run();
    assert!(h.state().palette.is_none());
    h.state_mut().run(Cmd::Palette, &ctx);
    h.run();
    type_text(&mut h, "windesk");
    h.press_key(Key::Enter);
    h.run();
    assert_eq!(h.state().pending.as_ref().unwrap().kind, Kind::Rdp);
}

#[test]
fn moving_and_closing_tabs_keeps_layouts_right() {
    let mut a = app();
    let kept: Vec<_> = ["A", "B", "C", "D"].map(|n| tab(&mut a, n)).into();
    let ids: Vec<_> = kept.iter().map(|t| t.0).collect();
    a.split = Some(split::Layout::new(vec![ids[1], ids[3]], 2));
    a.dock = Some(ids[2]);
    a.activate(3);
    a.move_tab(3, 0);
    assert_eq!(names(&a), ["D", "A", "B", "C"]);
    assert_eq!(a.front_id(), Some(ids[3]), "the same tab stays in front");
    assert!(a.split_visible());
    a.close_now(&[ids[0]]);
    assert_eq!(a.front_id(), Some(ids[3]));
    assert_eq!(a.split.as_ref().unwrap().ids, [ids[1], ids[3]]);
    assert_eq!(a.dock, Some(ids[2]));
    a.close_now(&[ids[3]]);
    assert_eq!(a.front_id(), Some(ids[1]), "the right neighbor takes over");
    assert!(a.split.is_none(), "one terminal is not a split");
    a.close_now(&[ids[2]]);
    assert_eq!(a.dock, None);
    a.close_now(&[ids[1]]);
    assert!(a.home && a.tabs.is_empty() && a.active == 0);
    assert_eq!(a.closed.len(), 4);
}

#[test]
fn close_choices_and_companion_files() {
    let mut a = app();
    let kept: Vec<_> = ["A", "B", "C", "A files"].map(|n| tab(&mut a, n)).into();
    let ids: Vec<_> = kept.iter().map(|t| t.0).collect();
    a.tabs[3].owner = Some(ids[0]);
    assert_eq!(
        a.strip_order(),
        [0, 1, 2],
        "companions are not in the strip"
    );
    assert_eq!(a.to_right(ids[0]), [ids[1], ids[2]]);
    assert_eq!(a.others(ids[1]), [ids[0], ids[2]]);
    a.activate(2);
    a.cycle(true);
    assert_eq!(a.active, 0);
    a.close(vec![ids[0]]);
    assert_eq!(a.closing, [ids[0]], "a running session asks first");
    a.close_now(&[ids[0]]);
    assert_eq!(names(&a), ["B", "C"]);
    assert!(a.closing.is_empty());
}

#[test]
fn reconnecting_keeps_position_name_and_layout() {
    let mut a = app();
    let kept: Vec<_> = ["A", "B", "C"].map(|n| tab(&mut a, n)).into();
    let ids: Vec<_> = kept.iter().map(|t| t.0).collect();
    a.tabs[1].name = Some("Backup".into());
    a.split = Some(split::Layout::new(vec![ids[0], ids[1]], 2));
    a.capture = Some("test".into());
    a.reconnect(ids[1]);
    assert_eq!(a.error, "");
    assert_eq!(names(&a), ["A", "Backup", "C"]);
    assert_eq!(a.front_id(), Some(ids[1]));
    assert!(a.split_visible());
}

#[test]
fn tabs_reorder_by_dragging_and_close_with_the_middle_button() {
    let mut h = harness();
    let _kept: Vec<_> = ["A", "B", "C"].map(|n| tab(h.state_mut(), n)).into();
    h.run();
    let (a, c) = (center(&h, "Tab A"), center(&h, "Tab C"));
    press(&mut h, a, PointerButton::Primary, true);
    for step in 1..=8 {
        let p = a + (c - a) * (step as f32 / 8.);
        h.input_mut().events.push(Event::PointerMoved(p));
        h.step();
    }
    press(&mut h, c, PointerButton::Primary, false);
    h.run();
    assert_eq!(names(h.state()), ["B", "C", "A"]);
    assert_eq!(h.state().active, 2);
    let b = center(&h, "Tab B");
    click(&mut h, b, PointerButton::Middle);
    assert_eq!(h.state().closing.len(), 1);
    h.run();
    h.get_by_label("End session").click();
    h.run();
    assert_eq!(names(h.state()), ["C", "A"]);
}

#[test]
fn multi_exec_sends_to_included_terminals_only() {
    let mut a = app();
    let (first, rx1, _o1) = tab(&mut a, "A");
    let (second, rx2, _o2) = tab(&mut a, "B");
    let (_, rx3, _o3) = tab(&mut a, "C");
    a.input(first, vec!["before".into()]);
    a.toggle_multi();
    a.multi.as_mut().unwrap().skip.insert(second);
    a.input(first, vec!["ls".into(), "\r".into()]);
    a.input(second, vec!["private".into()]);
    assert_eq!(received(&rx3), "ls\r");
    assert_eq!(received(&rx2), "");
    assert_eq!(received(&rx1), "", "the source types itself");
    a.toggle_multi();
    a.input(first, vec!["after".into()]);
    assert_eq!(received(&rx3), "");
}

#[test]
fn multi_exec_shows_a_bar_and_ignores_escape() {
    let mut h = harness();
    let _kept: Vec<_> = ["A", "B", "C"].map(|n| tab(h.state_mut(), n)).into();
    h.run();
    h.press_key_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::M);
    h.run();
    assert!(h.query_by_label("MultiExec: 3 of 3 terminals").is_some());
    h.press_key(Key::Escape);
    h.run();
    assert!(h.state().multi.is_some());
    h.get_by_label("None").click();
    h.run();
    assert!(h.query_by_label("MultiExec: 0 of 3 terminals").is_some());
    h.get_by_label("Exit MultiExec").click();
    h.run();
    assert!(h.state().multi.is_none());
    assert_eq!(h.state().tabs.len(), 3);
}

#[test]
fn typing_reaches_only_the_focused_pane() {
    let mut h = harness();
    let (a, rx1, _o1) = tab(h.state_mut(), "A");
    let (b, rx2, _o2) = tab(h.state_mut(), "B");
    h.state_mut().split = Some(split::Layout::new(vec![a, b], 2));
    h.run();
    type_text(&mut h, "x");
    assert_eq!(received(&rx2), "x", "the tab in front has the focus");
    assert_eq!(received(&rx1), "");
    h.state_mut().activate(0);
    h.run();
    type_text(&mut h, "y");
    assert_eq!(received(&rx1), "y");
    assert_eq!(received(&rx2), "");
}

#[test]
fn an_ended_session_offers_reconnect() {
    let mut h = harness();
    let (_, _rx, out) = tab(h.state_mut(), "A");
    h.run();
    drop(out);
    let limit = std::time::Instant::now() + Duration::from_secs(3);
    while h.state().tabs[0].ended.is_none() && std::time::Instant::now() < limit {
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
    h.run();
    assert!(h
        .query_by_label("Session ended. Press Enter to reconnect.")
        .is_some());
    assert!(h.query_by_label("Tab A, ended").is_some());
    h.state_mut().capture = Some("test".into());
    let old = std::time::Instant::now() - Duration::from_secs(2);
    h.state_mut().tabs[0].ended = Some(old);
    h.press_key(Key::Enter);
    h.run_steps(3);
    assert!(h.state().tabs[0].ended.is_none());
    assert_eq!(names(h.state()), ["A"]);
}

#[test]
fn a_macro_is_reviewed_before_it_is_saved() {
    let mut h = harness();
    let (id, rx, _out) = tab(h.state_mut(), "A");
    h.state_mut().toggle_recording();
    h.state_mut().input(id, vec!["uptime\r".into()]);
    h.state_mut().toggle_recording();
    h.run();
    assert!(h.query_by_label_contains("Passwords you typed").is_some());
    assert!(macros::read().is_empty(), "nothing is saved before review");
    h.get_by_label("Save macro").click();
    h.run();
    let saved = macros::read();
    assert_eq!((saved.len(), saved[0].text.as_str()), (1, "uptime\r"));
    h.state_mut().play("uptime\r");
    assert_eq!(received(&rx), "uptime\r");
}

#[test]
fn home_fits_the_smallest_window() {
    let mut h = harness();
    h.set_size(egui::vec2(740., 480.));
    h.run();
    assert!(h.query_by_label("Connect to Web server").is_some());
    for name in ["Session", "MultiExec", "Tunnels", "VNC", "Commands"] {
        let r = h
            .query_all_by_label(name)
            .last()
            .expect(name)
            .raw_bounds()
            .unwrap();
        assert!(r.x1 <= 740., "{name} is outside the window");
    }
}

#[test]
fn enter_without_a_match_starts_nothing_and_keeps_the_filter() {
    let mut h = harness();
    let (_, rx, _out) = tab(h.state_mut(), "A");
    h.run();
    h.state_mut().profiles[0].login = "Lab".into();
    h.state_mut().tree.selected = Some(workspace::Pick::Item(0));
    h.press_key_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::F);
    h.run();
    type_text(&mut h, "zzz");
    h.press_key(Key::Enter);
    h.run();
    assert!(h.state().pending.is_none(), "the hidden selection starts");
    type_text(&mut h, "y");
    assert_eq!(h.state().filter, "zzzy");
    assert_eq!(received(&rx), "");
}

#[test]
fn a_rejected_address_keeps_the_keyboard() {
    let mut h = harness();
    let (_, rx, _out) = tab(h.state_mut(), "A");
    h.run();
    h.press_key_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::Q);
    h.run();
    type_text(&mut h, "web01:0");
    h.press_key(Key::Enter);
    h.run();
    type_text(&mut h, "x");
    assert_eq!(h.state().quick.text, "web01:0x");
    assert_eq!(received(&rx), "");
}

#[test]
fn palette_opens_with_the_mouse_and_never_runs_an_old_result() {
    let mut h = paced(0.05);
    let at = center(&h, "All commands");
    click(&mut h, at, PointerButton::Primary);
    h.run();
    assert!(h.state().palette.is_some(), "the opening click closes it");
    // A slow frame delivers text and Enter together.
    h.input_mut().events.push(Event::Text("shortc".into()));
    h.press_key(Key::Enter);
    h.run();
    assert_eq!((h.state().config.is_some(), h.state().page), (true, 3));
}

#[test]
fn paste_from_the_menu_arrives_in_every_layout() {
    for split in [false, true] {
        let mut h = paced(0.05);
        let (a, _rx1, _o1) = tab(h.state_mut(), "A");
        let (b, rx, _o2) = tab(h.state_mut(), "B");
        if split {
            h.state_mut().split = Some(split::Layout::new(vec![b, a], 2));
        }
        h.run();
        let at = egui::pos2(450., 400.);
        click(&mut h, at, PointerButton::Secondary);
        h.run();
        let paste = center(&h, "Paste");
        click(&mut h, paste, PointerButton::Primary);
        // The window delivers the clipboard in the next frame.
        h.input_mut().events.push(Event::Paste("text".into()));
        h.step();
        h.run();
        assert_eq!(received(&rx), "text", "split: {split}");
    }
}

#[test]
fn an_open_menu_keeps_keys_from_the_terminal() {
    let mut h = paced(0.05);
    let (_, rx, _out) = tab(h.state_mut(), "A");
    h.run();
    let at = center(&h, "Tab A");
    click(&mut h, at, PointerButton::Secondary);
    h.run();
    assert!(h.query_by_label("Close others").is_some());
    h.state_mut().refocus = true;
    h.run();
    h.press_key(Key::Escape);
    type_text(&mut h, "x");
    assert_eq!(received(&rx), "");
    type_text(&mut h, "y");
    assert_eq!(received(&rx), "y");
}

#[test]
fn the_tab_list_changes_the_pane_in_front() {
    let mut h = paced(0.05);
    let kept: Vec<_> = ["A", "B", "C"].map(|n| tab(h.state_mut(), n)).into();
    let ids: Vec<_> = kept.iter().map(|t| t.0).collect();
    h.state_mut().multi = Some(Default::default());
    h.run();
    let list = center(&h, "List tabs");
    click(&mut h, list, PointerButton::Primary);
    h.run();
    h.get_by_role_and_label(Role::Button, "A").click();
    h.run();
    assert_eq!(h.state().front_id(), Some(ids[0]));
    type_text(&mut h, "x");
    assert_eq!(h.state().front_id(), Some(ids[0]));
}

#[test]
fn a_dialog_keeps_the_mouse_from_the_program_below() {
    let mut h = paced(0.05);
    let (_, rx, out) = tab(h.state_mut(), "A");
    h.run();
    out.send(b"\x1b[?1000h\x1b[?1006h".to_vec()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    h.run();
    h.state_mut().rename = Some((1, "A".into()));
    h.run();
    click(&mut h, egui::pos2(450., 650.), PointerButton::Primary);
    assert_eq!(received(&rx), "");
}

#[test]
fn escape_closes_every_dialog() {
    let mut h = harness();
    let open: [(&str, fn(&mut App)); 6] = [
        ("editor", |a| a.edit = Some((None, Default::default()))),
        ("macros", |a| a.manage_macros = true),
        ("recovery", |a| a.recovery = true),
        ("vault", |a| a.manager = true),
        ("login", |a| {
            a.pending = Some(Profile {
                login: "Lab".into(),
                ..Default::default()
            })
        }),
        ("password", |a| {
            a.edit = Some((None, Default::default()));
            a.prompt = true
        }),
    ];
    for (name, show) in open {
        show(h.state_mut());
        h.run();
        assert!(h.state().modal(), "{name}");
        h.press_key(Key::Escape);
        h.run();
        if name == "password" {
            assert!(h.state().edit.is_some(), "only the top dialog closes");
            assert!(!h.state().prompt);
            h.press_key(Key::Escape);
            h.run();
        }
        assert!(!h.state().modal(), "{name}");
    }
}

#[test]
fn a_tool_window_takes_the_keyboard() {
    let mut h = harness();
    let (_, rx, _out) = tab(h.state_mut(), "A");
    h.run();
    let ctx = h.ctx.clone();
    for cmd in [
        Cmd::Toolbox,
        Cmd::Tool(2),
        Cmd::Servers,
        Cmd::Tunnels,
        Cmd::Shared,
    ] {
        h.state_mut().run(cmd, &ctx);
        // Not `run`: a window that looks up networks repaints when its workers finish.
        h.run_steps(4);
        h.input_mut().events.push(Event::Text("x".into()));
        h.run_steps(4);
        h.press_key(Key::Escape);
        h.run_steps(4);
        assert!(
            !h.state().toolbox.open
                && !h.state().tunnels
                && !h.state().servers.open
                && !h.state().sharing.open,
            "{cmd:?}"
        );
    }
    assert_eq!(received(&rx), "");
    h.input_mut().events.push(Event::Text("y".into()));
    h.run_steps(4);
    assert_eq!(received(&rx), "y");
}

#[test]
fn a_new_terminal_stays_out_of_multi_exec() {
    let mut a = app();
    let (_, rx1, _o1) = tab(&mut a, "A");
    a.toggle_multi();
    let (b, _rx2, _o2) = tab(&mut a, "B");
    a.input(b, vec!["password\r".into()]);
    assert_eq!(received(&rx1), "");
}

#[test]
fn saving_after_an_outside_change_keeps_both() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("tree.json").to_string_lossy().into_owned();
    let mut h = harness();
    let rows = h.state().profiles.clone();
    let mut other = catalog::Snapshot::read(&source).unwrap();
    other.write(&source, rows.clone()).unwrap();
    h.state_mut().settings.source = source.clone();
    h.state_mut().reload().unwrap();
    let extra = Profile {
        name: "Other computer".into(),
        host: "other.invalid".into(),
        ..Default::default()
    };
    let mut outside = vec![extra];
    outside.extend(rows);
    other.write(&source, outside).unwrap();
    // The positions have moved. The edit must still reach the right session.
    let mut p = h.state().profiles[0].clone();
    p.host = "new.invalid".into();
    h.state_mut().edit = Some((Some(0), p));
    h.run();
    h.get_by_label("Save session").click();
    h.run();
    assert!(h.state().edit.is_none(), "{}", h.state().error);
    let saved = catalog::Snapshot::read(&source).unwrap().profiles;
    assert_eq!(saved.len(), 3);
    assert_eq!(saved[0].host, "other.invalid");
    assert_eq!(saved[1].host, "new.invalid");
}

#[test]
fn the_menu_bar_keeps_keys_from_the_terminal() {
    let mut h = paced(0.05);
    let (_, rx, _out) = tab(h.state_mut(), "A");
    h.run();
    let at = center(&h, "Macros");
    click(&mut h, at, PointerButton::Primary);
    h.run();
    assert!(h.query_by_label("Manage macros…").is_some());
    type_text(&mut h, "x");
    type_text(&mut h, "x");
    assert_eq!(received(&rx), "");
    click(&mut h, egui::pos2(500., 500.), PointerButton::Primary);
    h.run();
    type_text(&mut h, "y");
    assert_eq!(received(&rx), "y");
}

#[test]
fn idle_tabs_do_not_repaint_but_background_output_does() {
    let mut h = harness();
    let (_, _rx1, out) = tab(h.state_mut(), "Hidden");
    let (_, _rx2, _out2) = tab(h.state_mut(), "Front");
    h.run();
    let (tx, soon) = mpsc::channel();
    h.ctx.set_request_repaint_callback(move |i| {
        let _ = tx.send(i.delay);
    });
    h.step();
    h.step();
    while soon.try_recv().is_ok() {}
    h.step();
    let wait = soon.try_iter().min().unwrap_or(Duration::MAX);
    assert!(wait > Duration::from_secs(5), "{wait:?}");
    out.send(b"news".to_vec()).unwrap();
    assert!(soon.recv_timeout(Duration::from_secs(2)).is_ok());
    h.run();
    assert!(h.state().tabs[0].news);
}

#[test]
fn a_saved_password_is_linked_to_its_saved_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = app();
    a.locked = false;
    a.settings.source = dir.path().join("tree.json").to_string_lossy().into_owned();
    let mut p = a.profiles[0].clone();
    p.notes = "not saved yet".into();
    p.login = "Entry".into();
    a.edit = Some((Some(0), p.clone()));
    assert!(a.keep_login(&p), "{}", a.error);
    let saved = catalog::Snapshot::read(&a.settings.source).unwrap();
    assert_eq!(saved.profiles[0].login, "Entry");
    assert_eq!(saved.profiles[0].notes, "");
    p.host = "elsewhere.invalid".into();
    assert!(!a.keep_login(&p), "the entry belongs to one server");
}

/// Drives the window of one tab. The test window has no second native window, so this runs the
/// passes that eframe would run.
struct Pane {
    id: u64,
    focused: bool,
    size: egui::Vec2,
    output: Option<egui::FullOutput>,
}
impl Pane {
    fn open(h: &mut Harness<App>, id: u64) -> Self {
        h.ctx.set_embed_viewports(false);
        let ctx = h.ctx.clone();
        h.state_mut().detach(id, None, &ctx);
        assert!(h
            .state()
            .tabs
            .iter()
            .any(|t| t.id == id && t.window.is_some()));
        h.run_steps(2);
        let mut p = Self {
            id,
            focused: true,
            size: egui::vec2(900., 600.),
            output: None,
        };
        p.run(h);
        p
    }
    fn frame(&mut self, h: &mut Harness<App>, events: Vec<Event>, close: bool) {
        let ctx = h.ctx.clone();
        let tab = h.state().tabs.iter().find(|t| t.id == self.id);
        let Some(viewport) = tab.and_then(|t| t.window.as_ref()).map(|w| w.viewport()) else {
            panic!("the window is closed")
        };
        let at = egui::Rect::from_min_size(egui::pos2(300., 200.), self.size);
        let info = egui::ViewportInfo {
            parent: Some(egui::ViewportId::ROOT),
            events: close
                .then_some(egui::ViewportEvent::Close)
                .into_iter()
                .collect(),
            native_pixels_per_point: Some(1.),
            inner_rect: Some(at),
            outer_rect: Some(at),
            focused: Some(self.focused),
            ..Default::default()
        };
        let mut raw = egui::RawInput {
            viewport_id: viewport,
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, self.size)),
            focused: self.focused,
            modifiers: Modifiers::NONE,
            events,
            ..Default::default()
        };
        raw.viewports.insert(viewport, info);
        let id = self.id;
        self.output = Some(ctx.run(raw, |ctx| h.state_mut().window(ctx, id)));
    }
    fn run(&mut self, h: &mut Harness<App>) {
        for _ in 0..4 {
            self.frame(h, vec![], false)
        }
    }
    fn press(&mut self, h: &mut Harness<App>, modifiers: Modifiers, key: Key) {
        let event = Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        self.frame(h, vec![event], false);
    }
    fn text(&mut self, h: &mut Harness<App>, text: &str) {
        self.frame(h, vec![Event::Text(text.into())], false);
        self.run(h)
    }
    /// The middle of the widget with this accessible name.
    fn find(&self, name: &str) -> Option<Pos2> {
        let update = self
            .output
            .as_ref()?
            .platform_output
            .accesskit_update
            .as_ref()?;
        let (_, n) = update
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(name) || n.value() == Some(name))?;
        let r = n.bounds()?;
        Some(egui::pos2(
            (r.x0 + r.x1) as f32 / 2.,
            (r.y0 + r.y1) as f32 / 2.,
        ))
    }
    fn click(&mut self, h: &mut Harness<App>, name: &str) {
        let pos = self.find(name).unwrap_or_else(|| panic!("no {name}"));
        self.frame(h, vec![Event::PointerMoved(pos)], false);
        for pressed in [true, false] {
            let event = Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(h, vec![event], false)
        }
    }
    /// Commands for this window from its last frame.
    fn commands(&self) -> Vec<egui::ViewportCommand> {
        let all = &self.output.as_ref().unwrap().viewport_output;
        all.values().flat_map(|v| v.commands.clone()).collect()
    }
}
type Kept = (u64, mpsc::Receiver<Input>, mpsc::SyncSender<Vec<u8>>);
fn three(h: &mut Harness<App>) -> Vec<Kept> {
    let kept = ["A", "B", "C"].map(|n| tab(h.state_mut(), n)).into();
    h.run();
    kept
}
const CHORD: Modifiers = Modifiers {
    shift: true,
    ..Modifiers::CTRL
};
const ALT: Modifiers = Modifiers {
    alt: true,
    ..Modifiers::CTRL
};

#[test]
fn a_tab_moves_to_its_own_window_and_back() {
    let mut h = harness();
    let kept = three(&mut h);
    let ids: Vec<_> = kept.iter().map(|t| t.0).collect();
    h.state_mut().split = Some(split::Layout::new(vec![ids[0], ids[1]], 2));
    h.state_mut().activate(1);
    h.ctx.set_embed_viewports(false);
    h.press_key_modifiers(CHORD, Key::D);
    h.run_steps(3);
    let a = h.state();
    assert!(
        a.tabs[1].window.is_some(),
        "the shortcut moves the tab in front"
    );
    assert_eq!(a.strip_order(), [0, 2]);
    assert_eq!(a.front_id(), Some(ids[2]), "the neighbor takes over");
    assert!(a.split.is_none(), "one terminal is not a split");
    assert!(h.query_by_label("Tab B").is_none());
    let mut p = Pane {
        id: ids[1],
        focused: true,
        size: egui::vec2(900., 600.),
        output: None,
    };
    p.run(&mut h);
    p.press(&mut h, CHORD, Key::D);
    h.run_steps(3);
    assert!(h.state().tabs[1].window.is_none());
    assert_eq!(h.state().front_id(), Some(ids[1]));
    assert_eq!(names(h.state()), ["A", "B", "C"], "it returns to its place");
    // The place of the window is remembered without the name of the session.
    let saved = appearance::Local::read().windows;
    assert_eq!((saved.len(), saved[0].width, saved[0].x), (1, 900., 300));
    assert!(!saved[0].key.contains('B'));
}

#[test]
fn typing_reaches_only_the_terminal_of_its_window() {
    let mut h = harness();
    let kept = three(&mut h);
    let mut p = Pane::open(&mut h, kept[0].0);
    p.text(&mut h, "x");
    type_text(&mut h, "m");
    assert_eq!(received(&kept[0].1), "x");
    assert_eq!(received(&kept[1].1), "");
    assert_eq!(received(&kept[2].1), "m");
    // MultiExec is about the terminals on screen in the main window.
    h.state_mut().toggle_multi();
    h.run();
    p.text(&mut h, "y");
    type_text(&mut h, "n");
    assert_eq!(received(&kept[0].1), "y");
    assert_eq!(
        (received(&kept[1].1), received(&kept[2].1)),
        ("n".into(), "n".into())
    );
    h.state_mut().play("ls\r");
    assert_eq!(received(&kept[0].1), "");
}

#[test]
fn shortcuts_and_questions_belong_to_the_window_with_the_keyboard() {
    let mut h = harness();
    let kept = three(&mut h);
    let mut p = Pane::open(&mut h, kept[0].0);
    p.press(&mut h, ALT, Key::Q);
    p.run(&mut h);
    assert_eq!(
        h.state().closing,
        [kept[0].0],
        "not the tab in the main window"
    );
    assert_eq!(h.state().asker, Some(kept[0].0));
    assert!(p.find("End running session?").is_some());
    h.run_steps(3);
    assert!(h.query_by_label("End running session?").is_none());
    assert!(h
        .query_by_label("A question is open in another window.")
        .is_some());
    p.text(&mut h, "x");
    assert_eq!(received(&kept[0].1), "", "the question keeps the keys");
    p.click(&mut h, "End session");
    h.run_steps(3);
    assert_eq!(names(h.state()), ["B", "C"]);
    assert!(!h.state().modal() && h.state().asker.is_none());
    type_text(&mut h, "m");
    assert_eq!(received(&kept[2].1), "m");
}

#[test]
fn closing_the_window_of_a_tab_asks_like_closing_the_tab() {
    let mut h = harness();
    let kept = three(&mut h);
    let mut p = Pane::open(&mut h, kept[0].0);
    p.frame(&mut h, vec![], true);
    assert!(p.commands().contains(&egui::ViewportCommand::CancelClose));
    p.run(&mut h);
    p.click(&mut h, "Keep it in the main window");
    h.run_steps(3);
    assert_eq!(h.state().front_id(), Some(kept[0].0));
    assert!(h.state().tabs[0].window.is_none() && !h.state().modal());
    // An ended session closes at once.
    let mut p = Pane::open(&mut h, kept[0].0);
    let [first, ..] = &mut kept.into_iter().collect::<Vec<_>>()[..] else {
        unreachable!()
    };
    let (silent, _) = mpsc::sync_channel(1);
    drop(std::mem::replace(&mut first.2, silent));
    let limit = std::time::Instant::now() + Duration::from_secs(3);
    while h.state().tabs[0].ended.is_none() && std::time::Instant::now() < limit {
        std::thread::sleep(Duration::from_millis(10));
        p.frame(&mut h, vec![], false);
    }
    p.frame(&mut h, vec![], true);
    assert!(!h.state().modal());
    assert_eq!(names(h.state()), ["B", "C"]);
}

#[test]
fn leaving_the_program_asks_once_for_all_windows() {
    let mut h = harness();
    let kept = three(&mut h);
    let mut p = Pane::open(&mut h, kept[0].0);
    p.press(&mut h, Modifiers::NONE, Key::F2);
    h.state_mut().rename = Some((kept[0].0, "A".into()));
    h.state_mut().asker = Some(kept[0].0);
    let root = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT);
    root.unwrap().events.push(egui::ViewportEvent::Close);
    h.step();
    let root = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT);
    root.unwrap().events.clear();
    h.run_steps(3);
    assert!(h.state().quitting && h.state().asker.is_none());
    assert!(h.query_by_label("3 sessions are still running.").is_some());
    assert!(h
        .query_by_label("Tabs in their own window close too.")
        .is_some());
}

#[test]
fn a_dialog_of_the_main_window_leaves_other_windows_alone() {
    let mut h = harness();
    let kept = three(&mut h);
    let mut p = Pane::open(&mut h, kept[0].0);
    let ctx = h.ctx.clone();
    h.state_mut().run(Cmd::Settings(1), &ctx);
    h.run_steps(3);
    p.text(&mut h, "x");
    assert_eq!(received(&kept[0].1), "x");
    // A second question waits. The window with the first one comes to the front.
    p.frame(&mut h, vec![], true);
    assert!(h.state().closing.is_empty());
    assert!(p.commands().contains(&egui::ViewportCommand::Focus));
    p.press(&mut h, CHORD, Key::T);
    assert_eq!(h.state().tabs.len(), 3);
}

#[test]
fn new_sessions_from_another_window_open_in_the_main_window() {
    let mut h = harness();
    let kept = three(&mut h);
    h.state_mut().tabs[0].profile.login = "Lab".into();
    let mut p = Pane::open(&mut h, kept[0].0);
    p.press(&mut h, CHORD, Key::U);
    p.run(&mut h);
    h.run_steps(3);
    assert!(h.state().pending.is_some() && h.state().asker.is_none());
    assert!(h.query_by_label("Use saved login").is_some());
    assert!(p.find("Use saved login").is_none());
    h.state_mut().pending = None;
    h.run_steps(2);
    p.press(&mut h, CHORD, Key::P);
    h.run_steps(2);
    assert!(h.state().palette.is_some() && h.state().asker.is_none());
}

#[test]
fn search_and_paste_questions_work_in_another_window() {
    let mut h = harness();
    let kept = three(&mut h);
    let mut p = Pane::open(&mut h, kept[0].0);
    p.press(&mut h, ALT, Key::F);
    p.run(&mut h);
    assert!(p.find("Find in terminal").is_some());
    p.text(&mut h, "needle");
    assert_eq!(received(&kept[0].1), "", "the search field has the keys");
    p.press(&mut h, Modifiers::NONE, Key::Escape);
    p.run(&mut h);
    let paste = Event::Paste("one\ntwo\n".into());
    p.frame(&mut h, vec![paste], false);
    p.run(&mut h);
    assert!(p.find("Paste 2 lines?").is_some());
    assert_eq!(received(&kept[0].1), "");
    p.press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(received(&kept[0].1).starts_with("one\rtwo"));
}

#[test]
fn a_list_left_open_in_one_window_does_not_block_the_other() {
    let mut h = harness();
    let kept = three(&mut h);
    let mut p = Pane::open(&mut h, kept[0].0);
    p.focused = false;
    p.run(&mut h);
    h.ctx
        .memory_mut(|m| m.open_popup(egui::Id::new("tab list")));
    p.focused = true;
    p.text(&mut h, "x");
    p.text(&mut h, "y");
    assert!(received(&kept[0].1).ends_with('y'));
}

#[test]
fn dragging_a_tab_out_of_the_strip_opens_a_window() {
    let mut h = harness();
    let kept = three(&mut h);
    h.ctx.set_embed_viewports(false);
    let from = center(&h, "Tab B");
    press(&mut h, from, PointerButton::Primary, true);
    let to = from + egui::vec2(30., 200.);
    for step in 1..=5 {
        let p = from + (to - from) * (step as f32 / 5.);
        h.input_mut().events.push(Event::PointerMoved(p));
        h.step();
    }
    assert!(h
        .query_by_label("Release to move B to its own window")
        .is_some());
    press(&mut h, to, PointerButton::Primary, false);
    h.run_steps(3);
    assert!(h.state().tabs[1].window.is_some());
    assert_eq!(names(h.state()), ["A", "B", "C"], "nothing was reordered");
    drop(kept);
}

fn desktop(h: &mut Harness<App>) -> u64 {
    let p = h.state().profiles[1].clone();
    let view = View::Desktop(rdp::Rdp::new(&p));
    let id = h.state_mut().next_id();
    h.state_mut().tabs.push(Tab::new(id, p, view));
    h.state_mut().home = false;
    id
}
#[cfg(windows)]
#[test]
fn a_remote_desktop_moves_only_into_a_window_that_exists() {
    let mut h = harness();
    h.ctx.set_embed_viewports(false);
    // Another tab is in front, so nothing connects in the main window.
    let id = desktop(&mut h);
    h.state_mut().home = true;
    assert!(windows::stays(&h.state().tabs[0]).is_none());
    let mut w = Pane::open(&mut h, id);
    assert!(h.state().home);
    // The test has no native window. The tab waits for it and then returns.
    for _ in 0..90 {
        w.frame(&mut h, vec![], false)
    }
    assert!(h.state().tabs[0].window.is_some());
    assert!(!h.state_mut().tabs[0].term.exited(), "it did not start yet");
    for _ in 0..20 {
        if h.state().tabs[0].window.is_some() {
            w.frame(&mut h, vec![], false)
        }
    }
    assert!(h.state().tabs[0].window.is_none());
    assert!(h.state().error.contains("own window"));
}
#[cfg(not(windows))]
#[test]
fn a_remote_desktop_stays_in_the_main_window() {
    let mut h = harness();
    h.ctx.set_embed_viewports(false);
    let id = desktop(&mut h);
    let ctx = h.ctx.clone();
    assert!(!h.state().available(Cmd::Detach));
    h.state_mut().detach(id, None, &ctx);
    assert!(h.state().tabs[0].window.is_none());
    assert!(h.state().notice.contains("External client"));
}

fn fits(h: &Harness<App>, title: &str, n: usize) {
    let rect = h
        .ctx
        .memory(|m| m.area_rect(egui::Id::new(title)))
        .unwrap_or_else(|| panic!("{title} is not open"));
    let screen = h.ctx.screen_rect();
    let scale = h.ctx.pixels_per_point();
    assert!(
        screen.expand(1.).contains_rect(rect),
        "{title} ({n}) in {screen:?}, scale {scale}: {rect:?}"
    );
}
#[test]
fn every_dialog_fits_or_scrolls() {
    let login = || Profile {
        login: "Lab".into(),
        host: "example.invalid".into(),
        ..Default::default()
    };
    type Case = (&'static str, Box<dyn Fn(&mut App)>);
    let cases: Vec<Case> = vec![
        ("Passwords and credentials", Box::new(|a| a.manager = true)),
        (
            "Passwords and credentials",
            Box::new(|a| {
                a.manager = true;
                a.vault = vault::Vault::example()
            }),
        ),
        (
            "Session authentication",
            Box::new(|a| {
                a.edit = Some((None, Default::default()));
                a.prompt = true;
                a.remember_secret = true
            }),
        ),
        (
            "Session settings",
            Box::new(|a| {
                a.edit = Some((None, Default::default()));
                a.error = "The server name is not valid. Enter a name or an address.".into()
            }),
        ),
        (
            "Use saved login",
            Box::new(move |a| a.pending = Some(login())),
        ),
        (
            "Import from MobaXterm",
            Box::new(|a| a.import_path = Some(String::new())),
        ),
        ("Signalmast settings", Box::new(|a| a.settings_page(0))),
        ("Signalmast settings", Box::new(|a| a.settings_page(1))),
        ("Signalmast settings", Box::new(|a| a.settings_page(2))),
        ("Signalmast settings", Box::new(|a| a.settings_page(3))),
        ("Signalmast settings", Box::new(|a| a.settings_page(4))),
        ("Not imported", Box::new(|a| a.imported.example())),
        ("Tools", Box::new(|a| a.toolbox.open = true)),
        ("SSH tunnels", Box::new(|a| a.tunnels = true)),
        ("Servers", Box::new(|a| a.servers.open = true)),
        ("Shared sessions", Box::new(|a| a.sharing.open = true)),
    ];
    for size in [
        [2560., 1440.],
        [1150., 745.],
        [800., 500.],
        [740., 480.],
        [533., 333.],
    ] {
        for scale in [1., 1.25, 1.5, 2., 3.] {
            let mut h = Harness::builder()
                .with_size(size)
                .with_pixels_per_point(scale)
                .build_eframe(|cc| {
                    let app = app();
                    app.display.apply(&cc.egui_ctx);
                    app
                });
            assert_eq!(h.ctx.screen_rect().size(), size.into());
            assert_eq!(h.ctx.pixels_per_point(), scale);
            for (n, (title, open)) in cases.iter().enumerate() {
                let fresh = app();
                *h.state_mut() = fresh;
                open(h.state_mut());
                h.run_steps(6);
                fits(&h, title, n);
            }
        }
    }
    // A dialog remembers its size, also when the window became smaller since.
    for (n, (title, open)) in cases.iter().enumerate() {
        let mut h = harness();
        h.set_size(egui::vec2(2560., 1440.));
        h.run_steps(2);
        open(h.state_mut());
        h.run_steps(6);
        h.set_size(egui::vec2(800., 500.));
        h.run_steps(6);
        fits(&h, title, n);
    }
}

#[test]
fn a_long_question_keeps_its_buttons_in_the_smallest_tab_window() {
    let mut h = harness();
    let kept = three(&mut h);
    let id = kept[0].0;
    let mut w = Pane::open(&mut h, id);
    w.size = egui::vec2(420., 260.);
    w.run(&mut h);
    h.state_mut().tabs[0].name = Some("A long name for a server ".repeat(12));
    h.state_mut().asker = Some(id);
    h.state_mut().closing = vec![id];
    w.run(&mut h);
    for name in ["End session", "Cancel"] {
        let p = w.find(name).unwrap_or_else(|| panic!("no {name}"));
        assert!(p.y < 250. && p.x < 410., "{name} at {p:?}");
    }
}

#[test]
fn the_main_window_hears_that_a_session_in_another_window_ended() {
    let mut h = harness();
    let mut kept = three(&mut h);
    let mut w = Pane::open(&mut h, kept[1].0);
    w.run(&mut h);
    let told = |w: &Pane| {
        let all = &w.output.as_ref().unwrap().viewport_output;
        all[&egui::ViewportId::ROOT].repaint_delay.is_zero()
    };
    assert!(!told(&w), "nothing changed");
    drop(kept.remove(1));
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while h.state().tabs[1].ended.is_none() {
        assert!(std::time::Instant::now() < end, "the end was not noticed");
        std::thread::sleep(Duration::from_millis(5));
        w.frame(&mut h, vec![], false);
    }
    assert!(told(&w));
}

#[test]
fn a_tab_that_comes_back_stays_out_of_multi_exec() {
    let mut h = harness();
    let kept = three(&mut h);
    h.state_mut().toggle_multi();
    h.run();
    let mut p = Pane::open(&mut h, kept[0].0);
    p.press(&mut h, CHORD, Key::D);
    h.run_steps(3);
    assert_eq!(h.state().front_id(), Some(kept[0].0));
    type_text(&mut h, "password");
    assert_eq!(received(&kept[0].1), "password");
    assert_eq!(received(&kept[1].1), "");
}

#[test]
fn reconnecting_in_another_window_does_not_replace_an_open_question() {
    let mut h = harness();
    let mut kept = three(&mut h);
    let id = kept[0].0;
    let mut p = Pane::open(&mut h, id);
    drop(kept.remove(0));
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while h.state().tabs[0].ended.is_none() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
        p.frame(&mut h, vec![], false);
    }
    h.state_mut().tabs[0].profile.login = "Other".into();
    h.state_mut().tabs[1].profile.login = "Lab".into();
    let second = kept[0].0;
    h.state_mut().reconnect(second);
    h.run_steps(2);
    p.run(&mut h);
    p.click(&mut h, "Reconnect");
    let a = h.state();
    assert_eq!(a.pending.as_ref().unwrap().login, "Lab");
    assert_eq!(a.place.replace, Some(second));
    assert!(p.commands().contains(&egui::ViewportCommand::Focus));
}

struct Idle;
impl remote::Remote for Idle {
    fn features(&self) -> remote::Features {
        remote::Features {
            mkdir: true,
            rename: true,
            remove: true,
            chmod: true,
        }
    }
    fn list(&mut self, _: &str) -> anyhow::Result<(String, Vec<remote::Entry>)> {
        Ok(("/".into(), vec![]))
    }
    fn stat(&mut self, _: &str) -> anyhow::Result<remote::Entry> {
        anyhow::bail!("Nothing here")
    }
    fn download(
        &mut self,
        _: &str,
        _: &mut dyn std::io::Write,
        _: &remote::Progress,
    ) -> anyhow::Result<u64> {
        anyhow::bail!("Nothing here")
    }
    fn upload(
        &mut self,
        _: &str,
        _: &mut dyn std::io::Read,
        _: u64,
        _: bool,
        _: &remote::Progress,
    ) -> anyhow::Result<u64> {
        anyhow::bail!("Nothing here")
    }
}
/// Files beside the terminal `owner`, with an upload that waits.
fn copying(a: &mut App, owner: u64) {
    let connector: remote::Connector = Box::new(|_| {
        std::thread::sleep(Duration::from_secs(30));
        Ok(Box::new(Idle))
    });
    let mut b = sftp::Browser::remote("SFTP", connector);
    b.waiting_transfer();
    let p = Profile {
        name: "Web files".into(),
        kind: Kind::Sftp,
        ..Default::default()
    };
    let place = Place {
        owner: Some(owner),
        ..Default::default()
    };
    a.add_tab(p, View::Files(b), None, place);
}
#[test]
fn running_transfers_beside_an_ended_terminal_ask_before_closing() {
    let mut h = harness();
    let (id, rx, out) = tab(h.state_mut(), "Web");
    copying(h.state_mut(), id);
    drop((rx, out));
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while h.state().tabs[0].ended.is_none() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    assert!(h.state().tabs[1].transfers());
    h.state_mut().close(vec![id]);
    h.run_steps(3);
    assert!(h.query_by_label("Stop file transfers?").is_some());
    assert!(h
        .query_by_label("Web files is still copying files.")
        .is_some());
    h.state_mut().closing.clear();
    h.run_steps(2);
    let root = h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT);
    root.unwrap().events.push(egui::ViewportEvent::Close);
    h.step();
    assert!(h.state().quitting);
}

#[test]
fn a_mosh_key_passphrase_can_be_entered() {
    let mut h = harness();
    h.state_mut().capture = Some("test".into());
    h.state_mut().edit = Some((
        None,
        Profile {
            kind: Kind::Mosh,
            name: "Roam".into(),
            host: "example.invalid".into(),
            identity: r"C:\keys\id".into(),
            ..Default::default()
        },
    ));
    h.run_steps(3);
    h.get_by_label("Connect with key passphrase…").click();
    h.run_steps(3);
    *h.state_mut().session_secret = "secret".into();
    h.run_steps(2);
    h.get_by_label("Connect once").click();
    h.run_steps(3);
    assert_eq!(h.state().error, "");
    assert_eq!(names(h.state()), ["Roam"]);
}

#[cfg(windows)]
#[test]
fn a_shell_path_is_no_name_for_a_tab() {
    let mut a = app();
    let (_, _rx, out) = tab(&mut a, "");
    a.tabs[0].profile.kind = Kind::Local;
    a.tabs[0].profile.host.clear();
    let shows = |title: &str, name: &str| {
        out.send(format!("\x1b]0;{title}\x07").into_bytes())
            .unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let View::Shell(t) = &a.tabs[0].term else {
            unreachable!()
        };
        while t.title().as_deref() != Some(title) {
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(a.tabs[0].label(), name);
    };
    shows(r"C:\WINDOWS\System32\cmd.exe", "Shell");
    shows("vim notes.txt", "vim notes.txt");
}

#[test]
fn a_screen_in_another_window_is_painted_there() {
    // Bound, but it never answers. The session then changes what it shows from its own thread.
    let deaf = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut h = harness();
    h.state_mut().launch(Profile {
        name: "Unix".into(),
        kind: Kind::Xdmcp,
        host: "127.0.0.1".into(),
        port: deaf.local_addr().unwrap().port(),
        ..Default::default()
    });
    let id = h.state().tabs[0].id;
    let mut p = Pane::open(&mut h, id);
    p.run(&mut h);
    h.run_steps(3);
    let (tx, asked) = mpsc::channel();
    let own = std::thread::current().id();
    h.ctx.set_request_repaint_callback(move |i| {
        if std::thread::current().id() != own {
            let _ = tx.send(i.viewport_id);
        }
    });
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while !h.state_mut().tabs[0].term.exited() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
        p.frame(&mut h, vec![], false);
    }
    // egui does not report a request for a window that already has one, such as for a spinner.
    let main = asked.try_iter().find(|i| *i == egui::ViewportId::ROOT);
    assert_eq!(main, None, "the session painted the wrong window");
}

#[test]
fn a_shared_session_asks_before_it_gives_the_server_access() {
    let p = Profile {
        name: "Shared".into(),
        kind: Kind::Ssh,
        host: "127.0.0.1".into(),
        port: 1,
        agent: true,
        ..Default::default()
    };
    let mut app = App {
        profiles: vec![p.clone()],
        ..Default::default()
    };
    // The user's own file: nobody else can change it.
    app.settings.source = r"C:\sessions.json".into();
    app.launch(p.clone());
    assert!(app.approve.is_none() && app.tabs.len() == 1);
    app.settings.source = "https://catalog.example.org/sessions.json".into();
    app.launch(p.clone());
    let (_, grants) = app.approve.take().unwrap();
    assert_eq!(grants.labels, ["SSH agent forwarding"]);
    assert_eq!(app.tabs.len(), 1, "nothing starts before the answer");
    // What the user typed here is not in the catalog.
    let typed = Profile {
        host: "127.0.0.2".into(),
        ..p.clone()
    };
    app.launch(typed);
    assert!(app.approve.is_none());
    app.allow(grants.fingerprint);
    app.launch(p.clone());
    assert!(app.approve.is_none());
    // Someone points the approved session at another server.
    let moved = Profile {
        host: "127.0.0.3".into(),
        ..p
    };
    app.set_profiles(vec![moved.clone()]);
    // A refresh takes the session away while it waits to open.
    app.set_profiles(vec![]);
    app.launch(moved);
    assert!(app.approve.is_some());
}

#[test]
fn a_refused_question_leaves_no_place_for_the_next_session() {
    let mut h = harness();
    let p = Profile {
        name: "Shared".into(),
        kind: Kind::Ssh,
        host: "127.0.0.1".into(),
        agent: true,
        ..Default::default()
    };
    let app = h.state_mut();
    app.settings.source = "https://catalog.example.org/sessions.json".into();
    app.set_profiles(vec![p.clone()]);
    let place = Place {
        replace: Some(7),
        ..Default::default()
    };
    app.start(p, place);
    assert!(app.approve.is_some());
    h.run_steps(3);
    h.get_by_label("Allow this session?");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().approve.is_none() && h.state().place.replace.is_none());
    assert!(h.state().tabs.is_empty());
}

/// Put the example plugin in the folder of this test.
#[cfg(windows)]
fn example_plugin(name: &str) -> PathBuf {
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/plugins");
    let from = from.join(name);
    let to = plugins::folder().join(name);
    std::fs::create_dir_all(&to).unwrap();
    for f in std::fs::read_dir(from).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), to.join(f.file_name())).unwrap();
    }
    to
}
#[cfg(windows)]
fn until(h: &mut Harness<'static, App>, what: &str, done: impl Fn(&Harness<'static, App>) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(60);
    while !done(h) {
        let toasts: Vec<_> = h
            .state()
            .toasts
            .items
            .iter()
            .map(|t| t.text.clone())
            .collect();
        assert!(std::time::Instant::now() < end, "no {what}: {toasts:?}");
        std::thread::sleep(Duration::from_millis(20));
        h.step()
    }
}
#[cfg(windows)]
#[test]
fn a_plugin_runs_after_approval_and_types_only_after_a_click() {
    let folder = example_plugin("server-facts");
    let mut h = harness();
    h.state_mut().plugins.reload();
    let (_, typed, output) = tab(h.state_mut(), "Lab");
    output
        .send(b"all fine\r\nlogin failed for ops\r\n".to_vec())
        .unwrap();
    h.run_steps(3);
    // Off: the palette has no command of it, and nothing starts.
    assert!(h.state().plugin_commands().is_empty());
    h.state_mut().plugins.open = true;
    h.run_steps(3);
    assert!(h
        .query_by_label("Run Show the errors in this terminal")
        .is_none());
    h.get_by_label("Turn on… Server facts").click();
    h.run_steps(2);
    until(&mut h, "review", |h| {
        h.query_by_label("•  All text of the open terminal")
            .is_some()
    });
    assert!(h.state().modal());
    h.get_by_label("Turn on").click();
    h.run_steps(3);
    assert!(h.state().plugin_on("org.example.server-facts"));
    h.get_by_label("Run Show the errors in this terminal")
        .click();
    until(&mut h, "result", |h| {
        h.query_by_label("Server facts: 1 lines").is_some()
    });
    h.state_mut().plugins.open = false;

    // Text for the terminal waits for a click. Enter belongs to the user.
    let View::Shell(t) = &mut h.state_mut().tabs[0].term else {
        unreachable!()
    };
    assert!(t.offer("ls -l", "Server facts"));
    assert!(!t.offer("other", "Server facts"), "one question at a time");
    h.run_steps(3);
    h.press_key(Key::Enter);
    h.run_steps(3);
    assert!(!received(&typed).contains("ls -l"));
    h.get_by_label("Type it").click();
    h.run_steps(3);
    assert_eq!(received(&typed), "ls -l");
    let View::Shell(t) = &mut h.state_mut().tabs[0].term else {
        unreachable!()
    };
    assert!(
        t.take_typed().is_empty(),
        "MultiExec and macros do not get it"
    );

    // A changed file turns the plugin off.
    std::fs::write(folder.join("extra.txt"), "x").unwrap();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_plugin("org.example.server-facts", "errors", &ctx);
    until(&mut h, "refusal", |h| {
        !h.state().plugin_on("org.example.server-facts")
    });
    assert!(h.state().plugin_commands().is_empty());
}
#[cfg(windows)]
#[test]
fn a_plugin_gets_a_login_only_after_a_question() {
    let folder = example_plugin("server-facts");
    let text = std::fs::read_to_string(folder.join("plugin.json")).unwrap();
    let text = text.replace(r#"["output"]"#, r#"["login"]"#);
    std::fs::write(folder.join("plugin.json"), text).unwrap();
    // The program shows what it got.
    let script = "@echo off\r\nfindstr \"example.only\" >nul && echo {\"type\":\"notice\",\"text\":\"got it\"}\r\nexit /b 0\r\n";
    std::fs::write(folder.join("run.cmd"), script).unwrap();
    let mut h = harness();
    let app = h.state_mut();
    app.plugins.reload();
    let id = "org.example.server-facts";
    let digest = signalmast_plugins::digest(&folder, &|| false).unwrap();
    app.plugins.approvals = signalmast_plugins::Approvals::set(&folder, Some(&digest)).unwrap();
    let (_tab, _typed, _output) = tab(app, "Lab");
    let ctx = h.ctx.clone();
    // Without a saved login there is nothing to give.
    h.state_mut().run_plugin(id, "errors", &ctx);
    assert!(h.state().error.contains("no saved login") && h.state().plugins.login.is_none());
    let app = h.state_mut();
    app.vault = vault::Vault::example();
    app.tabs[0].profile.login = "Build services".into();
    app.run_plugin(id, "errors", &ctx);
    h.run_steps(3);
    h.get_by_label("Give a login to a plugin?");
    // One question at a time.
    h.state_mut().run_plugin(id, "names", &ctx);
    assert!(h.state().error.is_empty() && h.state().plugins.login.is_some());
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().plugins.login.is_none() && !h.state().modal());
    h.state_mut().run_plugin(id, "errors", &ctx);
    h.run_steps(3);
    h.get_by_label("Give login this time").click();
    until(&mut h, "answer", |h| {
        let toasts = &h.state().toasts.items;
        toasts.iter().any(|t| t.text == "Server facts: got it")
    });
}
/// Turn a plugin on without the window.
#[cfg(windows)]
fn turn_on(app: &mut App, folder: &std::path::Path) {
    let digest = signalmast_plugins::digest(folder, &|| false).unwrap();
    signalmast_plugins::Approvals::set(folder, Some(&digest)).unwrap();
    app.plugins.reload()
}
#[cfg(windows)]
#[test]
fn a_session_of_a_plugin_is_made_saved_and_opened() {
    let folder = example_plugin("containers");
    // Nobody has Docker for certain.
    let text = std::fs::read_to_string(folder.join("plugin.json")).unwrap();
    let text = text.replace(
        r#""docker", "exec", "-it", "{address}", "sh""#,
        r#""cmd", "/d", "/c", "echo", "hi from {address}""#,
    );
    std::fs::write(folder.join("plugin.json"), text).unwrap();
    let mut h = harness();
    h.state_mut().plugins.reload();
    let key = "org.example.containers/docker";
    let p = Profile {
        name: "Web".into(),
        kind: Kind::Plugin,
        plugin: key.into(),
        host: "web-1".into(),
        ..Default::default()
    };
    // Off: nothing starts, and the message says what to do.
    h.state_mut().launch(p.clone());
    assert!(h.state().error.contains("is off. Turn it on"));
    assert!(h.state().tabs.is_empty() && h.state().plugins.types().is_empty());
    turn_on(h.state_mut(), &folder);

    h.state_mut()
        .run(Cmd::New(Kind::Ssh), &egui::Context::default());
    h.run_steps(3);
    h.get_by_label("Docker container").click();
    h.run_steps(3);
    let (_, edited) = h.state().edit.clone().unwrap();
    assert_eq!((edited.kind, edited.plugin.as_str()), (Kind::Plugin, key));
    // Only the fields that it asked for.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Container");
    assert!(h.query_by_label("Saved login…").is_none() && h.query_by_label("Port").is_none());
    // Another type forgets the plugin.
    h.get_by_label("Browser").click();
    h.run_steps(3);
    assert!(h.state().edit.as_ref().unwrap().1.plugin.is_empty());
    h.state_mut().edit = None;
    h.state_mut().launch(p.clone());
    h.run_steps(3);
    assert_eq!(h.state().error, "");
    until(&mut h, "output", |h| match &h.state().tabs[0].term {
        View::Shell(t) => t.text().contains("hi from web-1"),
        _ => false,
    });

    // Others can edit any catalog, so a session that was not saved here asks first.
    let app = h.state_mut();
    app.profiles = vec![p.clone()];
    app.launch(p.clone());
    assert_eq!(app.approve.take().unwrap().1.labels, ["Plugin program"]);
    app.profiles.clear();
    let dir = tempfile::tempdir().unwrap();
    app.settings.source = dir.path().join("sessions.json").display().to_string();
    app.locked = false;
    assert!(app.save_session(&mut None, &p), "{}", app.error);
    assert!(app.asks_for(&p).is_none());
    let moved = Profile {
        host: "web-2".into(),
        ..p
    };
    app.profiles = vec![moved.clone()];
    assert!(app.asks_for(&moved).is_some());
}
#[cfg(windows)]
#[test]
fn a_plugin_shows_files_and_asks_before_it_gets_a_login() {
    let folder = example_plugin("zip-files");
    let text = std::fs::read_to_string(folder.join("plugin.json")).unwrap();
    let text = text.replace(r#""address":"#, r#""needs": ["login"], "address":"#);
    std::fs::write(folder.join("plugin.json"), text).unwrap();
    // It serves one file, named after the user that it got.
    let script = r#"$l = [Console]::In.ReadLine() | ConvertFrom-Json
[Console]::WriteLine('{"type":"ready"}')
while ($null -ne [Console]::In.ReadLine()) {
  [Console]::WriteLine('{"type":"list","path":"/","entries":[{"name":"' + $l.login.username + '-' + $l.login.password.Length + '","size":1}]}')
}"#;
    std::fs::write(folder.join("plugin.ps1"), script).unwrap();
    let mut h = harness();
    turn_on(h.state_mut(), &folder);
    h.state_mut().vault = vault::Vault::example();
    let p = Profile {
        name: "Archive".into(),
        kind: Kind::Plugin,
        plugin: "org.example.zip-files/zip".into(),
        host: "C:/a.zip".into(),
        login: "Build services".into(),
        ..Default::default()
    };
    // A password for one server does not go to a plugin.
    let mut wrong = p.clone();
    wrong.login = "Build SSH".into();
    h.state_mut().launch(wrong);
    h.run_steps(3);
    h.get_by_label("Connect with this login").click();
    h.run_steps(3);
    until(&mut h, "refusal", |h| {
        let toasts = &h.state().toasts.items;
        toasts.iter().any(|t| t.text.contains("belongs to another"))
    });
    assert!(h.state().tabs.is_empty() && !h.state().modal());

    h.state_mut().launch(p);
    h.run_steps(3);
    assert!(h.state().tabs.is_empty());
    h.get_by_label("Plugin: org.example.zip-files/zip");
    h.get_by_label("Connect with this login").click();
    h.run_steps(3);
    assert_eq!(h.state().error, "");
    let size = "example only".len();
    until(&mut h, "files", |h| {
        h.query_by_label_contains(&format!("builder-{size}"))
            .is_some()
    });
    // Turning the plugin off ends the session.
    h.state_mut().plugins.open = true;
    h.run_steps(3);
    h.get_by_label("Turn off ZIP files").click();
    h.run_steps(3);
    assert!(h.state().plugins.types().is_empty());
}

#[test]
fn every_tool_is_in_the_tools_panel() {
    let mut h = harness();
    h.state_mut().side = Side::Tools;
    h.run();
    for name in [
        "New SSH session",
        "New RDP session",
        "Port check",
        "Ping",
        "SSH tunnels",
        "TFTP, FTP and HTTP servers",
        "Shared sessions",
        "AI assistants",
        "Password generator",
        "SSH keys",
        "Manage macros…",
        "Plugins",
        "MobaXterm…",
    ] {
        assert!(row(&h, name), "{name}");
    }
    // There is nothing to recover.
    assert!(!row(&h, "Recover previous sessions"));
    h.get_by_role_and_label(Role::Button, "Ping").click();
    h.run_steps(4);
    assert!(h.state().toolbox.open);
    assert!(h.query_by_label("Until stopped").is_some());
}

#[test]
fn a_viewer_cannot_change_the_shared_list() {
    let mut a = app();
    a.locked = false;
    a.settings.source = "https://sessions.example.invalid/sessions.json".into();
    a.snapshot.role = team::Role::Read;
    let before = a.profiles.len();
    let p = a.profiles[0].clone();
    assert!(!a.save_session(&mut None, &p));
    assert!(a.error.contains("only view"), "{}", a.error);
    assert_eq!(a.profiles.len(), before);
    assert!(!a.sync.dirty());
}

#[test]
fn the_shared_window_shows_history_and_people() {
    let mut h = harness();
    h.state_mut().capture = Some("sharing".into());
    h.state_mut().sharing_demo(false);
    h.run_steps(4);
    assert!(h.query_by_label("2 added").is_some());
    h.get_by_label("People").click();
    h.run_steps(4);
    assert!(h.query_by_label("Meeting room PC").is_some());
}
