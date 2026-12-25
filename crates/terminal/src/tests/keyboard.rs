//! Events as winit 0.30 and egui-winit 0.31 deliver them on Windows, derived from their source.
//! AltGr hides Ctrl and Alt from the modifiers. Dead keys have a key event without text.
use super::*;

const CTRL_ALT: Modifiers = ALT_CTRL;

fn press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}
fn release(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers,
    }
}
fn text(text: &str) -> Event {
    Event::Text(text.into())
}
fn ime(event: ImeEvent) -> Event {
    Event::Ime(event)
}
/// Press and release of one key, with the text that it types.
fn stroke(key: Key, modifiers: Modifiers, typed: &str) -> Vec<Event> {
    let mut events = vec![press(key, modifiers)];
    if !typed.is_empty() {
        events.push(text(typed));
    }
    events.push(release(key, modifiers));
    events
}

#[test]
fn layouts_type_each_character_once() {
    const NONE: Modifiers = Modifiers::NONE;
    let cases: Vec<(&str, Vec<Event>, &str)> = vec![
        ("German AltGr+Q", stroke(Key::Q, NONE, "@"), "@"),
        ("German AltGr+E", stroke(Key::E, NONE, "€"), "€"),
        (
            "German AltGr+7",
            stroke(Key::OpenCurlyBracket, NONE, "{"),
            "{",
        ),
        ("Dutch AltGr+5", stroke(Key::Num5, NONE, "€"), "€"),
        (
            "US International AltGr+2",
            stroke(Key::Num2, NONE, "²"),
            "²",
        ),
        ("Polish AltGr+A", stroke(Key::A, NONE, "ą"), "ą"),
        ("Polish AltGr+C is no copy", stroke(Key::C, NONE, "ć"), "ć"),
        (
            "Polish AltGr+Shift+L",
            stroke(Key::L, Modifiers::SHIFT, "Ł"),
            "Ł",
        ),
        (
            "circumflex and e",
            [stroke(Key::Backtick, NONE, ""), stroke(Key::E, NONE, "ê")].concat(),
            "ê",
        ),
        (
            "circumflex and space",
            [
                stroke(Key::Backtick, NONE, ""),
                stroke(Key::Space, NONE, "^"),
            ]
            .concat(),
            "^",
        ),
        (
            "circumflex and x",
            [stroke(Key::Backtick, NONE, ""), stroke(Key::X, NONE, "^x")].concat(),
            "^x",
        ),
        (
            "US International quote and e",
            [stroke(Key::Quote, NONE, ""), stroke(Key::E, NONE, "é")].concat(),
            "é",
        ),
        ("space", stroke(Key::Space, NONE, " "), " "),
        ("Shift+A", stroke(Key::A, Modifiers::SHIFT, "A"), "A"),
        ("keypad 5", stroke(Key::Num5, NONE, "5"), "5"),
        ("keypad plus", stroke(Key::Plus, NONE, "+"), "+"),
        ("keypad Enter", stroke(Key::Enter, NONE, ""), "\r"),
        (
            "keypad without NumLock",
            stroke(Key::Home, NONE, ""),
            "\x1b[H",
        ),
        ("keypad 5 without NumLock", stroke(Key::Num5, NONE, ""), ""),
    ];
    let mut remote = Remote::new();
    for (name, events, expected) in cases {
        remote.events(NONE, events);
        assert_eq!(remote.sent(), expected, "{name}");
    }
    let alt = Modifiers::ALT;
    let alt_shift = alt | Modifiers::SHIFT;
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let cases = [
        ("Alt+F", alt, stroke(Key::F, alt, "f"), "\x1bf"),
        (
            "Alt+Shift+F",
            alt_shift,
            stroke(Key::F, alt_shift, "F"),
            "\x1bF",
        ),
        ("Alt+1", alt, stroke(Key::Num1, alt, "1"), "\x1b1"),
        ("Alt+Enter", alt, stroke(Key::Enter, alt, ""), "\x1b\r"),
        (
            "Alt+Left",
            alt,
            stroke(Key::ArrowLeft, alt, ""),
            "\x1b[1;3D",
        ),
        ("Ctrl+D", ctrl, stroke(Key::D, ctrl, ""), "\x04"),
        ("Ctrl+Space", ctrl, stroke(Key::Space, ctrl, ""), "\0"),
        ("Ctrl+[", ctrl, stroke(Key::OpenBracket, ctrl, ""), "\x1b"),
        (
            "Ctrl+Left",
            ctrl,
            stroke(Key::ArrowLeft, ctrl, ""),
            "\x1b[1;5D",
        ),
        (
            "Ctrl+C",
            ctrl,
            vec![Event::Copy, release(Key::C, ctrl)],
            "\x03",
        ),
        (
            "Ctrl+X",
            ctrl,
            vec![Event::Cut, release(Key::X, ctrl)],
            "\x18",
        ),
        (
            "Ctrl+Alt+F",
            CTRL_ALT,
            stroke(Key::F, CTRL_ALT, ""),
            "\x1b\x06",
        ),
    ];
    for (name, held, events, expected) in cases {
        remote.events(held, events);
        assert_eq!(remote.sent(), expected, "{name}");
    }
}

#[test]
fn quick_copy_key_does_not_interrupt() {
    let mut remote = Remote::new();
    let held = Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT;
    // The keys were released before the frame started.
    remote.events(Modifiers::NONE, vec![Event::Copy, release(Key::C, held)]);
    assert_eq!(remote.sent(), "");
}

#[cfg(windows)]
#[test]
fn alt_codes_type_their_character() {
    let mut remote = Remote::new();
    let alt = Modifiers::ALT;
    let digits: Vec<Event> = [Key::Num0, Key::Num2, Key::Num3, Key::Num3]
        .into_iter()
        .flat_map(|k| stroke(k, alt, ""))
        .collect();
    remote.events(alt, digits);
    assert_eq!(remote.sent(), "", "Alt is still held");
    remote.events(Modifiers::NONE, vec![]);
    let typed = remote.sent();
    assert_eq!(typed.chars().count(), 1, "{typed:?}");
    // Every western code page has this letter at 233.
    if keys::character("0128").as_deref() == Some("€") {
        assert_eq!(typed, "é");
    }
    assert_eq!(keys::character("65").as_deref(), Some("A"));
    assert_eq!(keys::character(""), None);
}

#[test]
fn input_method_text_arrives_once() {
    const NONE: Modifiers = Modifiers::NONE;
    let mut remote = Remote::new();
    remote.say("\x1b[5;11Hprompt ");
    // The input method sees each key first. Its key event has no text.
    remote.events(
        NONE,
        vec![
            press(Key::N, NONE),
            ime(ImeEvent::Enabled),
            ime(ImeEvent::Preedit("n".into())),
            release(Key::N, NONE),
        ],
    );
    remote.events(
        NONE,
        vec![
            press(Key::I, NONE),
            ime(ImeEvent::Preedit("に".into())),
            release(Key::I, NONE),
        ],
    );
    assert_eq!(remote.sent(), "");
    // The candidate window opens at the cursor.
    let place = remote.ui.output().platform_output.ime.expect("text input");
    let cell = remote.at(4, 17);
    assert!(place.rect.contains(cell), "{place:?} {cell:?}");
    assert!(place.rect.width() < 20. && place.rect.height() < 40.);

    // Keys that steer the composition are not for the session.
    for key in [Key::Backspace, Key::ArrowDown, Key::Space, Key::Enter] {
        remote.events(NONE, stroke(key, NONE, ""));
    }
    assert_eq!(remote.sent(), "");
    remote.events(
        NONE,
        vec![
            press(Key::Enter, NONE),
            ime(ImeEvent::Disabled),
            ime(ImeEvent::Commit("日本".into())),
            ime(ImeEvent::Disabled),
            ime(ImeEvent::Disabled),
            release(Key::Enter, NONE),
        ],
    );
    assert_eq!(remote.sent(), "日本");
    // The next Enter is a normal one. Korean input commits and then passes the key on.
    remote.events(NONE, stroke(Key::Enter, NONE, ""));
    assert_eq!(remote.sent(), "\r");
    remote.events(
        NONE,
        vec![
            press(Key::G, NONE),
            ime(ImeEvent::Enabled),
            ime(ImeEvent::Preedit("한".into())),
            press(Key::Enter, NONE),
            ime(ImeEvent::Disabled),
            ime(ImeEvent::Commit("한".into())),
            ime(ImeEvent::Disabled),
            press(Key::Enter, NONE),
        ],
    );
    assert_eq!(remote.sent(), "한\r");
}
