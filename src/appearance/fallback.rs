//! System fonts for characters that the bundled fonts lack. After every frame the text on screen
//! is checked, so terminals, file names and all other text are covered. A thread looks for a font
//! only when such a character appears first, and each font is kept in memory once.
use eframe::egui::{
    self,
    epaint::text::{FontInsert, FontPriority, Fonts, InsertFontFamily},
    FontData, FontDefinitions, FontFamily, FontId, LayerId, Shape,
};
use std::{
    collections::HashSet,
    panic::{catch_unwind, AssertUnwindSafe},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    thread,
};

#[derive(Default)]
struct State {
    /// Characters that have been looked up, in proportional and in monospace text.
    known: HashSet<(char, bool)>,
    queue: Vec<char>,
    working: bool,
    files: Vec<File>,
}
struct File {
    path: PathBuf,
    /// Characters in the font, or nothing when it cannot be used.
    ranges: Vec<(u32, u32)>,
    loaded: bool,
}
type Shared = Arc<Mutex<State>>;
fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn install(ctx: &egui::Context) {
    let state = Shared::default();
    ctx.on_end_pass(
        "fallback fonts",
        Arc::new(move |ctx| {
            let missing = missing(ctx, &mut lock(&state).known);
            if missing.is_empty() {
                return;
            }
            let mut now = lock(&state);
            now.queue.extend(missing);
            if !std::mem::replace(&mut now.working, true) {
                let (ctx, state) = (ctx.clone(), state.clone());
                thread::spawn(move || work(&ctx, &state));
            }
        }),
    );
}
/// Characters in this frame that no font has.
fn missing(ctx: &egui::Context, known: &mut HashSet<(char, bool)>) -> Vec<char> {
    let mut found = vec![];
    let mut layers: HashSet<LayerId> = ctx.memory(|m| m.layer_ids().collect());
    layers.insert(LayerId::background());
    ctx.graphics(|graphics| {
        for list in layers.iter().filter_map(|id| graphics.get(*id)) {
            for entry in list.all_entries() {
                visit(&entry.shape, known, &mut found);
            }
        }
    });
    if found.is_empty() {
        return vec![];
    }
    ctx.fonts(|fonts| found.retain(|(c, font)| !fonts.has_glyph(font, *c)));
    found.into_iter().map(|(c, _)| c).collect()
}
fn visit(shape: &Shape, known: &mut HashSet<(char, bool)>, found: &mut Vec<(char, FontId)>) {
    match shape {
        Shape::Vec(list) => list.iter().for_each(|s| visit(s, known, found)),
        Shape::Text(text) if !text.galley.job.text.is_ascii() => {
            let job = &text.galley.job;
            for section in &job.sections {
                let font = &section.format.font_id;
                let mono = font.family == FontFamily::Monospace;
                let text = job.text.get(section.byte_range.clone()).unwrap_or_default();
                for c in text.chars() {
                    // The white square stands for a missing character itself.
                    if !c.is_ascii() && !c.is_control() && c != '◻' && known.insert((c, mono)) {
                        found.push((c, font.clone()));
                    }
                }
            }
        }
        _ => {}
    }
}
fn work(ctx: &egui::Context, state: &Shared) {
    loop {
        let (mut queue, mut files) = {
            let mut now = lock(state);
            if now.queue.is_empty() {
                now.working = false;
                return;
            }
            (
                std::mem::take(&mut now.queue),
                std::mem::take(&mut now.files),
            )
        };
        // Kana tells that the ideographs around it are Japanese.
        queue.sort_by_key(|c| (!matches!(script(*c), Script::Kana | Script::Hangul), *c));
        for c in queue {
            let covers = |f: &File| f.loaded && f.has(c);
            if !files.iter().any(covers) {
                find(ctx, c, &mut files);
            }
        }
        lock(state).files = files;
        crate::wake::all(ctx);
    }
}
fn find(ctx: &egui::Context, c: char, files: &mut Vec<File>) {
    let japanese = files
        .iter()
        .any(|f| f.loaded && f.has('\u{3042}') && !f.has('\u{4f60}'));
    for (path, index) in candidates(c, japanese) {
        let known = files.iter().position(|f| f.path == path);
        if known.is_some_and(|i| !files[i].has(c)) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let i = known.unwrap_or_else(|| {
            files.push(File {
                ranges: coverage(&bytes, index),
                path: path.clone(),
                loaded: false,
            });
            files.len() - 1
        });
        if files[i].has(c) {
            files[i].loaded = true;
            insert(ctx, &path, bytes, index);
            return;
        }
    }
}
impl File {
    fn has(&self, c: char) -> bool {
        let c = c as u32;
        let i = self.ranges.partition_point(|r| r.1 < c);
        self.ranges.get(i).is_some_and(|r| r.0 <= c)
    }
}
/// Characters that egui can show with this font. A damaged file has none.
fn coverage(bytes: &[u8], index: u32) -> Vec<(u32, u32)> {
    let mut data = FontData::from_owned(bytes.to_vec());
    data.index = index;
    let list = vec!["font".to_owned()];
    let fonts = FontDefinitions {
        font_data: [("font".to_owned(), data.into())].into(),
        families: [
            (FontFamily::Proportional, list.clone()),
            (FontFamily::Monospace, list),
        ]
        .into(),
    };
    let read = move || {
        let fonts = Fonts::new(1., 1024, fonts);
        let mut fonts = fonts.lock();
        let font = fonts.fonts.font(&FontId::proportional(14.));
        let mut ranges: Vec<(u32, u32)> = vec![];
        for c in font.characters().keys().map(|c| *c as u32) {
            match ranges.last_mut() {
                Some(last) if last.1 + 1 == c => last.1 = c,
                _ => ranges.push((c, c)),
            }
        }
        ranges
    };
    catch_unwind(AssertUnwindSafe(read)).unwrap_or_default()
}
fn insert(ctx: &egui::Context, path: &std::path::Path, bytes: Vec<u8>, index: u32) {
    // Fonts stay for the life of the program. egui would copy bytes that it owns.
    let mut data = FontData::from_static(Vec::leak(bytes));
    data.index = index;
    let families = [
        FontFamily::Proportional,
        FontFamily::Monospace,
        FontFamily::Name("strong".into()),
    ];
    ctx.add_font(FontInsert::new(
        &path.to_string_lossy(),
        data,
        families
            .map(|family| InsertFontFamily {
                family,
                priority: FontPriority::Lowest,
            })
            .into(),
    ));
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Script {
    Hangul,
    Kana,
    Han,
    RareHan,
    Emoji,
    Private,
    Other,
}
fn script(c: char) -> Script {
    match c as u32 {
        0x1100..=0x11ff | 0x3130..=0x318f | 0xa960..=0xa97f | 0xac00..=0xd7ff | 0xffa0..=0xffdf => {
            Script::Hangul
        }
        0x3040..=0x30ff | 0x31f0..=0x31ff | 0xff61..=0xff9f => Script::Kana,
        0x2e80..=0x303f
        | 0x3100..=0x312f
        | 0x3190..=0x9fff
        | 0xf900..=0xfaff
        | 0xfe30..=0xfe4f
        | 0xff00..=0xff60
        | 0xffe0..=0xffef => Script::Han,
        0x20000..=0x3ffff => Script::RareHan,
        0x1f000..=0x1faff => Script::Emoji,
        0xe000..=0xf8ff | 0xf0000..=0x10ffff => Script::Private,
        _ => Script::Other,
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Region {
    Japan,
    Korea,
    Taiwan,
    Other,
}
fn candidates(c: char, japanese: bool) -> Vec<(PathBuf, u32)> {
    let script = script(c);
    let region = if japanese { Region::Japan } else { region() };
    let mut files = system(script, region);
    if script == Script::Private {
        files.extend(icons());
    }
    files
}
/// Fonts with program icons, which only exist when the user installed them.
fn icons() -> Vec<(PathBuf, u32)> {
    let mut found: Vec<_> = user_folders()
        .into_iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|d| d.flatten().take(5000))
        .map(|f| f.path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            let name = name.to_lowercase().replace([' ', '-', '_'], "");
            (name.ends_with(".ttf") || name.ends_with(".otf"))
                && (name.contains("nerdfont") || name.contains("symbolsnerd"))
                && !name.contains("bold")
                && !name.contains("italic")
        })
        .collect();
    // The font with only symbols is the smallest and has them all.
    found.sort_by_key(|p| {
        let name = p.to_string_lossy().to_lowercase();
        (!name.contains("symbols"), !name.contains("mono"), name)
    });
    found.truncate(2);
    found.into_iter().map(|p| (p, 0)).collect()
}

#[cfg(windows)]
fn windows_fonts() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("Fonts")
}
#[cfg(windows)]
fn user_folders() -> Vec<PathBuf> {
    let mut folders = vec![windows_fonts()];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        folders.push(PathBuf::from(local).join(r"Microsoft\Windows\Fonts"));
    }
    folders
}
#[cfg(windows)]
fn region() -> Region {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: this call has no arguments and only reads a setting.
    let language = unsafe { GetUserDefaultUILanguage() };
    match (language & 0x3ff, language >> 10) {
        (0x11, _) => Region::Japan,
        (0x12, _) => Region::Korea,
        (0x04, 1 | 3 | 5) => Region::Taiwan,
        _ => Region::Other,
    }
}
#[cfg(windows)]
fn system(script: Script, region: Region) -> Vec<(PathBuf, u32)> {
    let names: &[&str] = match script {
        Script::Hangul => &["malgun.ttf", "gulim.ttc"],
        Script::Kana => &["msgothic.ttc", "YuGothM.ttc", "meiryo.ttc", "msyh.ttc"],
        Script::Han => match region {
            Region::Japan => &["msgothic.ttc", "YuGothM.ttc", "msyh.ttc", "simsun.ttc"],
            Region::Korea => &["malgun.ttf", "msyh.ttc", "simsun.ttc", "msgothic.ttc"],
            Region::Taiwan => &["msjh.ttc", "msyh.ttc", "simsun.ttc", "msgothic.ttc"],
            Region::Other => &["msyh.ttc", "simsun.ttc", "msgothic.ttc", "malgun.ttf"],
        },
        Script::RareHan => &["simsunb.ttf", "SimsunExtG.ttf", "msyh.ttc", "msjh.ttc"],
        Script::Emoji => &["seguiemj.ttf", "seguisym.ttf"],
        Script::Private => &[],
        Script::Other => &[
            "seguisym.ttf",
            "segoeui.ttf",
            "seguiemj.ttf",
            "LeelawUI.ttf",
            "Nirmala.ttc",
            "Nirmala.ttf",
            "ebrima.ttf",
            "gadugi.ttf",
            "cambria.ttc",
            "msyh.ttc",
        ],
    };
    let folder = windows_fonts();
    names.iter().map(|n| (folder.join(n), 0)).collect()
}

#[cfg(not(windows))]
fn region() -> Region {
    let language = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default();
    match language.get(..5).unwrap_or_default() {
        l if l.starts_with("ja") => Region::Japan,
        l if l.starts_with("ko") => Region::Korea,
        "zh_TW" | "zh_HK" => Region::Taiwan,
        _ => Region::Other,
    }
}
#[cfg(target_os = "macos")]
fn user_folders() -> Vec<PathBuf> {
    let mut folders = vec![PathBuf::from("/Library/Fonts")];
    if let Some(home) = std::env::var_os("HOME") {
        folders.push(PathBuf::from(home).join("Library/Fonts"));
    }
    folders
}
#[cfg(target_os = "macos")]
fn system(script: Script, region: Region) -> Vec<(PathBuf, u32)> {
    const WIDE: &str = "Supplemental/Arial Unicode.ttf";
    const JAPAN: &str = "ヒラギノ角ゴシック W3.ttc";
    let names: &[&str] = match script {
        Script::Hangul => &["AppleSDGothicNeo.ttc", WIDE],
        Script::Kana => &[JAPAN, WIDE, "Hiragino Sans GB.ttc"],
        Script::Han if region == Region::Japan => &[JAPAN, "Hiragino Sans GB.ttc", WIDE],
        Script::Han | Script::RareHan => &[
            "PingFang.ttc",
            "Hiragino Sans GB.ttc",
            "STHeiti Light.ttc",
            WIDE,
        ],
        Script::Private => &[],
        Script::Emoji | Script::Other => &["Apple Symbols.ttf", WIDE],
    };
    let folder = std::path::Path::new("/System/Library/Fonts");
    names.iter().map(|n| (folder.join(n), 0)).collect()
}
#[cfg(not(any(windows, target_os = "macos")))]
fn user_folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = ["/usr/share/fonts", "/usr/share/fonts/TTF"]
        .map(PathBuf::from)
        .into();
    if let Some(home) = std::env::var_os("HOME") {
        folders.push(PathBuf::from(&home).join(".local/share/fonts"));
        folders.push(PathBuf::from(home).join(".fonts"));
    }
    folders
}
#[cfg(not(any(windows, target_os = "macos")))]
fn system(script: Script, region: Region) -> Vec<(PathBuf, u32)> {
    const NOTO: [&str; 4] = [
        "opentype/noto/NotoSansCJK-Regular.ttc",
        "noto-cjk/NotoSansCJK-Regular.ttc",
        "google-noto-cjk/NotoSansCJK-Regular.ttc",
        "truetype/noto/NotoSansCJK-Regular.ttc",
    ];
    const OTHER: [&str; 5] = [
        "truetype/wqy/wqy-microhei.ttc",
        "truetype/droid/DroidSansFallbackFull.ttf",
        "truetype/dejavu/DejaVuSans.ttf",
        "TTF/DejaVuSans.ttf",
        "dejavu-sans-fonts/DejaVuSans.ttf",
    ];
    const SYMBOLS: [&str; 5] = [
        "truetype/noto/NotoSansSymbols2-Regular.ttf",
        "noto/NotoSansSymbols2-Regular.ttf",
        "truetype/ancient-scripts/Symbola_hint.ttf",
        "truetype/freefont/FreeSans.ttf",
        "gnu-free/FreeSans.ttf",
    ];
    // The collection has Japanese, Korean, simplified and traditional Chinese faces.
    let face = match (script, region) {
        (Script::Kana, _) | (_, Region::Japan) => 0,
        (Script::Hangul, _) | (_, Region::Korea) => 1,
        (_, Region::Taiwan) => 3,
        _ => 2,
    };
    let folder = std::path::Path::new("/usr/share/fonts");
    let list = |names: &[&str], face| -> Vec<(PathBuf, u32)> {
        names.iter().map(|n| (folder.join(n), face)).collect()
    };
    match script {
        Script::Private => vec![],
        Script::Emoji | Script::Other => {
            [list(&SYMBOLS, 0), list(&OTHER, 0), list(&NOTO, face)].concat()
        }
        _ => [list(&NOTO, face), list(&OTHER, 0)].concat(),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn system_fonts_load_when_their_characters_appear() {
        let ctx = egui::Context::default();
        let mut fonts = FontDefinitions::default();
        let strong = fonts.families[&FontFamily::Proportional].clone();
        fonts
            .families
            .insert(FontFamily::Name("strong".into()), strong);
        ctx.set_fonts(fonts);
        install(&ctx);
        let frame = |text: &str| {
            let mut slowest = Duration::ZERO;
            let start = Instant::now();
            let id = FontId::monospace(14.);
            loop {
                let begin = Instant::now();
                let mut ready = false;
                let _ = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| ui.monospace(text));
                    ready = ctx.fonts(|f| f.has_glyphs(&id, text));
                });
                slowest = slowest.max(begin.elapsed());
                if ready {
                    println!(
                        "{text} after {:?}, longest frame {slowest:?}",
                        start.elapsed()
                    );
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(20), "{text}");
                thread::sleep(Duration::from_millis(10));
            }
        };
        let loaded = || ctx.fonts(|f| f.lock().fonts.definitions().font_data.len());
        frame("plain é ü");
        let bundled = loaded();
        frame("日本語かな");
        assert_eq!(loaded(), bundled + 1, "One Japanese font is enough");
        frame("简体中文");
        frame("한국어");
        assert_eq!(loaded(), bundled + 3);
    }
    #[test]
    fn damaged_fonts_are_ignored() {
        assert!(coverage(b"not a font", 0).is_empty());
        let mut bytes = std::fs::read(windows_fonts().join("seguisym.ttf")).unwrap();
        bytes.truncate(4000);
        assert!(coverage(&bytes, 0).is_empty());
    }
    #[test]
    fn scripts_are_told_apart() {
        for (c, expected) in [
            ('가', Script::Hangul),
            ('あ', Script::Kana),
            ('漢', Script::Han),
            ('。', Script::Han),
            ('Ａ', Script::Han),
            ('𠮷', Script::RareHan),
            ('🚀', Script::Emoji),
            ('\u{e0b0}', Script::Private),
            ('⏻', Script::Other),
        ] {
            assert_eq!(script(c), expected, "{c}");
        }
    }
}
