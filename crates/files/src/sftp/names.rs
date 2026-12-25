//! Remote names and paths. Server names are bytes and hostile, local names have local rules.
use crate::time::civil_time;
use std::path::Path;

// Bytes that are not UTF-8 become private characters, so every listed file can be opened,
// renamed and deleted. Real characters in this range are escaped too, which keeps the
// mapping reversible.
const ESCAPE: u32 = 0x10_FF00;

pub fn text(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let escape = |out: &mut String, bytes: &[u8]| {
        out.extend(
            bytes
                .iter()
                .filter_map(|b| char::from_u32(ESCAPE + *b as u32)),
        )
    };
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c as u32 >= ESCAPE {
                escape(&mut out, c.encode_utf8(&mut [0; 4]).as_bytes())
            } else {
                out.push(c)
            }
        }
        escape(&mut out, chunk.invalid())
    }
    out
}
pub fn bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        if c as u32 >= ESCAPE {
            out.push((c as u32 - ESCAPE) as u8)
        } else {
            out.extend(c.encode_utf8(&mut [0; 4]).as_bytes())
        }
    }
    out
}
/// Control and direction characters can make a name look like another one.
pub fn shown(name: &str) -> String {
    name.chars()
        .map(|c| if hidden(c) { '\u{FFFD}' } else { c })
        .collect()
}
fn hidden(c: char) -> bool {
    c.is_control()
        || c as u32 >= ESCAPE
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}
/// Turn a server name into one local path component that cannot leave its folder.
pub fn safe(name: &str, windows: bool) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c == '/' || hidden(c) || (windows && "<>:\"\\|?*".contains(c)) {
                '_'
            } else {
                c
            }
        })
        .collect();
    if windows {
        let kept = out.trim_end_matches(['.', ' ']).len();
        let tail = out[kept..].len();
        out.truncate(kept);
        out.extend(std::iter::repeat_n('_', tail));
        let stem = out
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_uppercase();
        let device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
            || ["COM", "LPT"].iter().any(|p| {
                stem.strip_prefix(p).is_some_and(|n| {
                    let mut c = n.chars();
                    c.next()
                        .is_some_and(|d| d.is_ascii_digit() || "¹²³".contains(d))
                        && c.next().is_none()
                })
            });
        if device {
            out.insert(0, '_')
        }
    }
    if out.is_empty() || out == "." || out == ".." {
        out = "_".into()
    }
    out
}
pub fn join(dir: &str, name: &str) -> String {
    format!("{}/{}", dir.trim_end_matches('/'), name)
}
pub fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((dir, _)) => dir.into(),
    }
}
pub fn base(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}
/// "report.txt" becomes "report (2).txt".
pub fn numbered(name: &str, n: usize) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}
pub fn check(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        Err("Enter a name")
    } else if name == "." || name == ".." || name.contains(['/', '\0', '\n', '\r']) {
        Err("A name cannot contain / or be . or ..")
    } else {
        Ok(())
    }
}
pub fn size(n: u64) -> String {
    let mut size = n as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if size < 1024. {
            break;
        }
        size /= 1024.;
        unit = next;
    }
    if unit == "B" {
        format!("{n} B")
    } else {
        format!("{size:.1} {unit}")
    }
}
pub fn mode(mode: u32, folder: bool, link: bool) -> String {
    let mut s = String::from(if link {
        "l"
    } else if folder {
        "d"
    } else {
        "-"
    });
    for (shift, special, on, off) in [
        (6, 0o4000, 's', 'S'),
        (3, 0o2000, 's', 'S'),
        (0, 0o1000, 't', 'T'),
    ] {
        let bits = mode >> shift;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(match (mode & special != 0, bits & 1 != 0) {
            (true, true) => on,
            (true, false) => off,
            (false, true) => 'x',
            _ => '-',
        });
    }
    s
}
/// Local date and time, or UTC when the system cannot convert it.
pub fn time(unix: i64) -> String {
    let fields = local(unix);
    if let Some((y, mo, d, h, mi)) = fields {
        return format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}");
    }
    let (y, mo, d, h, mi, _) = civil_time(unix);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02} UTC")
}
type Fields = (i64, i64, i64, i64, i64);
#[cfg(windows)]
fn local(unix: i64) -> Option<Fields> {
    #[link(name = "kernel32")]
    extern "system" {
        fn SystemTimeToTzSpecificLocalTime(
            zone: *const std::ffi::c_void,
            utc: *const [u16; 8],
            local: *mut [u16; 8],
        ) -> i32;
    }
    let (y, mo, d, h, mi, sec) = civil_time(unix);
    let utc = [
        u16::try_from(y).ok()?,
        mo as u16,
        0,
        d as u16,
        h as u16,
        mi as u16,
        sec as u16,
        0,
    ];
    let mut out = [0u16; 8];
    // SAFETY: both arrays have the size and alignment of SYSTEMTIME, eight 16-bit fields.
    // A null zone selects the current time zone.
    let ok = unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut out) };
    let f = |i: usize| out[i] as i64;
    (ok != 0).then(|| (f(0), f(1), f(3), f(4), f(5)))
}
#[cfg(all(unix, target_pointer_width = "64"))]
fn local(unix: i64) -> Option<Fields> {
    #[repr(C, align(8))]
    struct Tm([i32; 16]);
    extern "C" {
        fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
    }
    let mut out = Tm([0; 16]);
    // SAFETY: struct tm starts with nine ints and takes 56 bytes on 64-bit Linux and macOS.
    // The buffer has 64 bytes. localtime_r writes nowhere else.
    let ok = unsafe { !localtime_r(&unix, &mut out).is_null() };
    let f = |i: usize| out.0[i] as i64;
    ok.then(|| (f(5) + 1900, f(4) + 1, f(3), f(2), f(1)))
}
#[cfg(not(any(windows, all(unix, target_pointer_width = "64"))))]
fn local(_: i64) -> Option<Fields> {
    None
}
/// A free name beside `path`, which may exist. `ours` refuses names that others will use.
pub fn free(path: &Path, ours: impl Fn(&Path) -> bool) -> Option<std::path::PathBuf> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    (2..10_000)
        .map(|n| path.with_file_name(numbered(&name, n)))
        .find(|p| p.symlink_metadata().is_err() && ours(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_names_stay_inside_the_folder_and_are_legal() {
        for (name, want) in [
            ("..", "__"),
            (".", "_"),
            ("", "_"),
            ("..\\..\\x", ".._.._x"),
            ("C:evil", "C_evil"),
            ("a/b", "a_b"),
            ("name...", "name___"),
            ("name ", "name_"),
            ("NUL", "_NUL"),
            ("con.txt", "_con.txt"),
            ("COM1", "_COM1"),
            ("lpt¹.log", "_lpt¹.log"),
            ("command.com", "command.com"),
            ("exe\u{202e}txt.sh", "exe_txt.sh"),
            (".bashrc", ".bashrc"),
        ] {
            let safe = safe(name, true);
            assert_eq!(safe, want, "{name:?}");
            assert_eq!(Path::new(&safe).components().count(), 1);
        }
        assert_eq!(safe("a:b\\c", false), "a:b\\c");
        assert_eq!(safe("..", false), "_");
    }
    #[test]
    fn unusual_server_names_survive_a_round_trip() {
        for raw in [
            &b"plain"[..],
            b"caf\xe9.txt",
            b"\xff\xfe",
            "\u{10FF41}\u{e9}".as_bytes(),
        ] {
            assert_eq!(bytes(&text(raw)), raw);
        }
        assert_eq!(shown(&text(b"caf\xe9")), "caf\u{FFFD}");
    }
    #[test]
    fn formats_values() {
        assert_eq!(size(1536), "1.5 KiB");
        assert_eq!(mode(0o4755, false, false), "-rwsr-xr-x");
        assert_eq!(mode(0o1777, true, false), "drwxrwxrwt");
        assert_eq!(civil_time(1_709_208_000), (2024, 2, 29, 12, 0, 0));
        assert_eq!(time(1_709_208_000).len(), 16);
        assert_eq!(numbered(".profile", 2), ".profile (2)");
        assert_eq!(numbered("a.tar", 2), "a (2).tar");
        assert_eq!(parent("/a/b"), "/a");
        assert_eq!(parent("/a"), "/");
    }
}
