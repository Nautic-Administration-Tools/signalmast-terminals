//! Tests of every crate use the feature `testing`. Cargo can then build the programs with it as
//! well, so behavior changes only inside a test program.

use eframe::egui;

/// The font names that windows expect. The app gives them system fonts instead.
pub fn fonts(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    let usual = f.families[&egui::FontFamily::Proportional].clone();
    f.families
        .insert(egui::FontFamily::Name("strong".into()), usual);
    ctx.set_fonts(f)
}
/// A setting for the live tests.
pub fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|_| on())
}
/// Whether this is a test program. Cargo ends their names with a dash and a hash, in every layout
/// of the build folder. The programs that people run have no hash.
pub fn on() -> bool {
    let hash = |stem: &str| {
        let end = stem.rsplit_once('-').map(|(_, end)| end.to_owned());
        end.is_some_and(|e| e.len() == 16 && e.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    cfg!(any(test, feature = "testing"))
        && std::env::current_exe()
            .is_ok_and(|p| p.file_stem().and_then(|s| s.to_str()).is_some_and(hash))
}
/// A program of this workspace that was built before, for tests that start the real one.
pub fn program(name: &str) -> Option<std::path::PathBuf> {
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let test = std::env::current_exe().ok()?;
    let mut places = test.ancestors().skip(1).map(|folder| folder.join(&name));
    places.find(|p| p.is_file())
}
#[test]
fn a_test_knows_that_it_is_one() {
    assert!(on());
    assert!(program("no-such-program").is_none());
}
