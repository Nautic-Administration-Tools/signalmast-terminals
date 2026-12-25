//! Read connection settings from MobaXterm, PuTTY and OpenSSH.
//! Never evaluate includes, and never load passwords or startup commands. Macros are text that
//! the user has to ask for.
use crate::protocol::{validate, Kind, Profile};
use anyhow::{ensure, Context, Result};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, Read},
    net::Ipv6Addr,
    path::{Path, PathBuf},
};

const MAX_FILE: u64 = 32 << 20;
const MAX_LINE: usize = 65536;
const MAX_SESSIONS: usize = 20_000;
const MAX_OUTPUT: usize = 32 << 20;
const MAX_REPORT: usize = 8 << 20;
const OUTPUT_LIMIT: &str = "The imported bookmarks and macros exceed the size limit";
/// The limit of recorded macros, see macros.rs.
const MAX_MACRO: usize = 64 * 1024;

/// Read a MobaXterm.ini or .mxtsessions file. Returns the sessions and the number skipped.
#[cfg(any(test, feature = "testing"))]
pub fn load(path: &Path) -> Result<(Vec<Profile>, usize)> {
    let report = report(path)?;
    let skipped = report.skipped();
    Ok((report.profiles, skipped))
}

/// Something in the file that did not become part of a session or macro.
#[derive(Clone, Debug, PartialEq)]
pub struct Left {
    pub name: String,
    pub reason: String,
    /// The rest of this bookmark was imported.
    pub partly: bool,
}

#[derive(Default)]
pub struct Report {
    pub profiles: Vec<Profile>,
    pub left: Vec<Left>,
    /// Names and the text they type. The text can contain passwords.
    pub macros: Vec<(String, String)>,
}
impl Report {
    pub fn skipped(&self) -> usize {
        self.left.iter().filter(|l| !l.partly).count()
    }

    fn note(&mut self, budget: &mut usize, name: String, reason: impl Into<String>, partly: bool) {
        let reason = reason.into();
        let size = name.len() + reason.len();
        if self.left.len() < MAX_SESSIONS && size <= *budget {
            *budget -= size;
            self.left.push(Left {
                name,
                reason,
                partly,
            });
        }
    }
}

/// Read a MobaXterm file and say for each bookmark what was left out.
pub fn report(path: &Path) -> Result<Report> {
    parse(open(path)?)
}

fn open(path: &Path) -> Result<impl BufRead> {
    let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let info = file.metadata()?;
    ensure!(info.is_file(), "{} is not a file", path.display());
    ensure!(
        info.len() <= MAX_FILE,
        "{} is too large to be a session file",
        path.display()
    );
    Ok(BufReader::new(file.take(MAX_FILE)))
}

/// MobaXterm writes Windows-1252. Accept UTF-8 as well, because people edit these files.
fn decode(line: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(line) {
        return text.into();
    }
    line.iter()
        .map(|&b| match b {
            0x80 => '€',
            0x91 => '‘',
            0x92 => '’',
            0x93 => '“',
            0x94 => '”',
            0x96 => '–',
            0x97 => '—',
            0x80..=0x9f => char::REPLACEMENT_CHARACTER,
            b => b as char,
        })
        .collect()
}

fn parse(mut input: impl BufRead) -> Result<Report> {
    #[derive(PartialEq)]
    enum Section {
        Other,
        Bookmarks,
        Macros,
    }
    let mut report = Report::default();
    let mut output_budget = MAX_OUTPUT;
    let mut report_budget = MAX_REPORT;
    let mut section = Section::Other;
    let mut group = String::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if line.len() > MAX_LINE {
            if section != Section::Other {
                let start = decode(&line[..60]);
                report.note(
                    &mut report_budget,
                    shown(start.split('=').next().unwrap_or("")),
                    "The entry is too long",
                    false,
                );
            }
            continue;
        }
        let text = decode(&line);
        let text = text.trim_start_matches('\u{feff}').trim();
        if text.starts_with('[') {
            group.clear();
            let name = text.trim_start_matches('[').trim_end_matches(']');
            let bookmarks = name == "Bookmarks"
                || name
                    .strip_prefix("Bookmarks_")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()));
            section = if !text.ends_with(']') {
                Section::Other
            } else if bookmarks {
                Section::Bookmarks
            } else if name == "Macros" {
                Section::Macros
            } else {
                Section::Other
            };
            continue;
        }
        if section == Section::Other || text.starts_with([';', '#']) {
            continue;
        }
        let Some((name, value)) = text.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let full = report.profiles.len() + report.macros.len() >= MAX_SESSIONS;
        if section == Section::Macros {
            match keystrokes(value) {
                Ok(text) if !name.is_empty() => {
                    let name = shown(name.trim_matches('_'));
                    let size = name.len() + text.len();
                    if full {
                        report.note(
                            &mut report_budget,
                            name,
                            "The file has too many entries",
                            false,
                        );
                    } else if size > output_budget {
                        report.note(&mut report_budget, name, OUTPUT_LIMIT, false);
                    } else {
                        output_budget -= size;
                        report.macros.push((name, text));
                    }
                }
                // An empty slot of the macro bar.
                Ok(_) | Err("") => {}
                Err(reason) => report.note(
                    &mut report_budget,
                    format!("Macro {}", shown(name)),
                    reason,
                    false,
                ),
            }
            continue;
        }
        match name {
            "SubRep" => group = value.trim().replace('\\', "/"),
            "ImgNum" => {}
            name => {
                let display = || {
                    let name: String = group
                        .chars()
                        .chain((!group.is_empty()).then_some('/'))
                        .chain(name.chars())
                        .take(120)
                        .collect();
                    shown(&name)
                };
                if full {
                    report.note(
                        &mut report_budget,
                        display(),
                        "The file has too many entries",
                        false,
                    );
                } else if group.len() + name.len() > output_budget {
                    // A long section name can be copied into every bookmark.
                    report.note(&mut report_budget, display(), OUTPUT_LIMIT, false);
                } else {
                    match bookmark(&group, name, value) {
                        Ok((profile, missing)) => {
                            let size = serde_json::to_vec(&profile)?.len();
                            if size <= output_budget {
                                output_budget -= size;
                                report.profiles.push(profile);
                                for reason in missing {
                                    report.note(&mut report_budget, display(), reason, true);
                                }
                            } else {
                                report.note(&mut report_budget, display(), OUTPUT_LIMIT, false);
                            }
                        }
                        Err(reason) => report.note(&mut report_budget, display(), reason, false),
                    }
                }
            }
        }
    }
    Ok(report)
}

/// A name from the file for display.
fn shown(name: &str) -> String {
    let name: String = name
        .trim()
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(120)
        .collect();
    if name.is_empty() {
        "(no name)".into()
    } else {
        name
    }
}

/// The text that a MobaXterm macro types. Each step is `message:value:position:name`, where the
/// message is a number from the Windows API: 12 is WM_SETTEXT with text in the last field, 258
/// is WM_CHAR with a character code and 256 is WM_KEYDOWN with a virtual key. Examples:
/// github.com/liugnggh71/MobaXtermMacros and github.com/BarretRen/DotProfiles (Mobaxterm).
fn keystrokes(value: &str) -> Result<String, &'static str> {
    const OTHER: &str = "The macro has a step that Signalmast does not know";
    let mut out = String::new();
    for step in value.trim_start().split('|') {
        if step.trim().is_empty() {
            continue;
        }
        let mut fields = step.splitn(4, ':');
        let mut number = || fields.next().and_then(|f| f.trim().parse::<u32>().ok());
        let (Some(message), Some(code), Some(_)) = (number(), number(), number()) else {
            return Err(OTHER);
        };
        let Some(text) = fields.next() else {
            return Err(OTHER);
        };
        match (message, code) {
            (12, _) => out.push_str(
                &unescape_macro(text)
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\t')
                    .collect::<String>(),
            ),
            // The Backspace key. Terminals expect DEL for it.
            (258, 8) => out.push('\x7f'),
            (258, code) => out.push(char::from_u32(code).ok_or(OTHER)?),
            (256, code) => out.push_str(match code {
                33 => "\x1b[5~",
                34 => "\x1b[6~",
                35 => "\x1b[F",
                36 => "\x1b[H",
                37 => "\x1b[D",
                38 => "\x1b[A",
                39 => "\x1b[C",
                40 => "\x1b[B",
                45 => "\x1b[2~",
                46 => "\x1b[3~",
                _ => return Err(OTHER),
            }),
            (0, 0) if text.starts_with("SLEEP") => {
                return Err("The macro waits between steps. Signalmast macros cannot wait")
            }
            _ => return Err(OTHER),
        }
        if out.len() > MAX_MACRO {
            return Err("The macro is too long");
        }
    }
    if out.is_empty() {
        Err("")
    } else {
        Ok(out)
    }
}
fn unescape_macro(text: &str) -> String {
    text.replace("__PTVIRG__", ";")
        .replace("__DBLQUO__", "\"")
        .replace("__EQQUAL__", "=")
        .replace("__DBLDOT__", ":")
        .replace("__DIEZE__", "#")
        .replace("__PIIPE__", "|")
        .replace("__PIPE__", "|")
        .replace("__PERCENT__", "%")
}

/// Undo MobaXterm's escapes for its own separators.
fn unescape(value: &str) -> String {
    value
        .trim()
        .replace("__PTVIRG__", ";")
        .replace("__DBLQUO__", "\"")
        .replace("__PIPE__", "|")
        .replace("__PERCENT__", "%")
}

fn plain_host(host: &str) -> bool {
    host.parse::<Ipv6Addr>().is_ok()
        || (!host.is_empty()
            && !host.starts_with('-')
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
}

/// Drop credential aliases and macros such as `<default>` instead of trying to resolve them.
fn plain_user(user: &str, kind: Kind) -> String {
    let user = user.trim();
    let mail = matches!(kind, Kind::Rdp | Kind::Ftp);
    if !user.starts_with('-')
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-\\$".contains(&b) || (mail && b == b'@'))
    {
        user.to_owned()
    } else {
        String::new()
    }
}

fn append(notes: &mut String, note: &str) {
    if !notes.is_empty() {
        notes.push(' ');
    }
    notes.push_str(note)
}

fn set_key(p: &mut Profile, path: &str) {
    if path.is_empty() {
        return;
    }
    p.identity = path.into();
    if path.to_ascii_lowercase().ends_with(".ppk") {
        append(
            &mut p.notes,
            "OpenSSH cannot read .ppk keys. Export the key from PuTTYgen in OpenSSH format, then select the new file.",
        );
    }
}

/// MobaXterm stores a gateway chain as parallel lists.
fn gateways(hosts: &str, ports: &str, users: &str) -> String {
    let mut ports = ports.split("__PIPE__");
    let mut users = users.split("__PIPE__");
    hosts
        .split("__PIPE__")
        .map(|host| {
            let host = if host.contains(':') {
                format!("[{host}]")
            } else {
                host.trim().into()
            };
            let user = plain_user(users.next().unwrap_or(""), Kind::Ssh);
            let at = if user.is_empty() { "" } else { "@" };
            let port = match ports.next().unwrap_or("").trim() {
                "" | "22" => String::new(),
                port => format!(":{port}"),
            };
            format!("{user}{at}{host}{port}")
        })
        .collect::<Vec<_>>()
        .join(",")
}

// Field positions for SSH, RDP, VNC, SFTP and Browser follow the published format study at
// gist.github.com/Ruzgfpegk/ab597838e4abbe8de30d7224afd062ea. Telnet and FTP share the leading
// host, port and user fields. Serial, Shell, WSL and Mosh follow exported files that people
// published, see `serial`, `local`, `wsl` and `mosh`. There are no such examples for Rsh, XDMCP,
// File and S3.
//
// Returns the session and what is missing from it, or why there is none.
fn bookmark(group: &str, name: &str, value: &str) -> Result<(Profile, Vec<String>), String> {
    const BROKEN: &str = "The entry is damaged";
    // The text before the icon is empty, a space or "; logout".
    let mut blocks = value.split('#').skip(1);
    let icon = blocks.next().and_then(|s| s.trim().parse::<u32>().ok());
    let (Some(_), Some(settings)) = (icon, blocks.next()) else {
        return Err(BROKEN.into());
    };
    let fields: Vec<_> = settings.split('%').collect();
    let field = |i: usize| fields.get(i).map_or("", |s| s.trim());
    let on = |i: usize| field(i) == "-1";
    let kind = match field(0) {
        "0" => Kind::Ssh,
        "1" => Kind::Telnet,
        "4" => Kind::Rdp,
        "5" => Kind::Vnc,
        "6" => Kind::Ftp,
        "7" => Kind::Sftp,
        "8" => Kind::Serial,
        "10" => Kind::Local,
        "11" => Kind::Browser,
        "12" => Kind::Mosh,
        "14" => Kind::Wsl,
        other => {
            let kind = match other {
                "2" => "Rsh",
                "3" => "XDMCP",
                "9" => "File",
                "13" => "AWS S3",
                _ => return Err("Unknown session type".into()),
            };
            return Err(format!(
                "The format of {kind} bookmarks is not known. Create this session in Signalmast"
            ));
        }
    };
    if name.is_empty() || name.chars().chain(group.chars()).any(char::is_control) {
        return Err("The name is empty or has control characters".into());
    }
    let mut missing = Vec::new();
    let checked = |p: Profile, missing| match validate(&p) {
        Ok(()) => Ok((p, missing)),
        Err(e) => Err(e.to_string()),
    };
    let mut p = Profile {
        name: if group.is_empty() {
            name.into()
        } else {
            format!("{group}/{name}")
        },
        kind,
        ..Default::default()
    };
    if kind == Kind::Browser {
        let address = unescape(field(1));
        p.host = if address.contains("://") {
            address
        } else {
            format!("http://{address}")
        };
        return checked(p, missing);
    }
    match kind {
        Kind::Serial => serial(&mut p, &field, &mut missing)?,
        Kind::Local => local(&mut p, &field, &mut missing)?,
        Kind::Wsl => wsl(&mut p, &field, &mut missing),
        Kind::Mosh => mosh(&field, &mut missing),
        _ => {}
    }
    if matches!(kind, Kind::Serial | Kind::Local | Kind::Wsl) {
        return checked(p, missing);
    }
    p.host = field(1).into();
    if !plain_host(&p.host) {
        return Err("The host name is empty or not a plain name or address".into());
    }
    if kind == Kind::Mosh {
        return checked(p, missing);
    }
    p.port = field(2).parse().unwrap_or(0);
    if p.port == 0 {
        return Err("The port is not valid".into());
    }
    if kind != Kind::Vnc {
        p.user = plain_user(field(3), kind);
        if p.user.is_empty() && !field(3).is_empty() {
            missing.push("Username: a MobaXterm credential or an unusual name".into());
        }
    }
    let command = match kind {
        Kind::Ssh => 7,
        Kind::Rdp => 12,
        _ => usize::MAX,
    };
    if !field(command).is_empty() {
        missing.push("Start command: not imported for safety".into());
    }
    let key = |i: usize| {
        let path = unescape(field(i)).replace("_CurrentDrive_", "C");
        let absolute = path.starts_with(['/', '\\']) || path.get(1..3) == Some(":\\");
        if absolute && !path.chars().any(char::is_control) {
            path
        } else {
            String::new()
        }
    };
    let gateway = match kind {
        Kind::Ssh => {
            set_key(&mut p, &key(14));
            if !field(8).is_empty() {
                p.jump = gateways(field(8), field(9), field(10));
            }
            ""
        }
        Kind::Sftp => {
            set_key(&mut p, &key(9));
            ""
        }
        Kind::Rdp => {
            p.rdp_admin = on(4);
            p.rdp_drives = on(6);
            p.rdp_printers = on(7);
            p.rdp_audio = field(16) == "1";
            p.rdp_clipboard = on(19);
            p.rdp_smartcards = on(29);
            // The expert settings can turn a stored gateway off.
            if field(31).split(',').nth(1) != Some("0") {
                p.rdp_gateway = field(20).into();
            }
            field(13)
        }
        Kind::Vnc => {
            p.vnc_view_only = on(4);
            field(5)
        }
        _ => "",
    };
    if !gateway.is_empty() {
        append(
            &mut p.notes,
            "MobaXterm used an SSH gateway for this session. Create an SSH tunnel to reach it.",
        );
    }
    if !p.notes.is_empty() {
        missing.push(p.notes.clone());
    }
    checked(p, missing)
}

/// `8 % port number % speed % data bits % ? % ? % flow control % 2 % port name`. Speeds are plain
/// or have 1000000 added. Data bits count from 0 for five. Files from real use, such as
/// github.com/BarretRen/DotProfiles (Mobaxterm/moba.mobaconf) and github.com/freudshow/booknote
/// (script/mobaXterm), show these fields. Published converters disagree on which of the next two
/// is parity and which stop bits, and on the numbers for flow control, so only zero is certain.
fn serial<'a>(
    p: &mut Profile,
    field: &impl Fn(usize) -> &'a str,
    missing: &mut Vec<String>,
) -> Result<(), String> {
    const SPEEDS: [u32; 18] = [
        110, 300, 600, 1200, 2400, 4800, 9600, 14400, 19200, 38400, 56000, 57600, 115_200, 128_000,
        230_400, 256_000, 460_800, 921_600,
    ];
    // The rest of the text describes the adapter.
    let port = field(8).split_whitespace().next().unwrap_or("");
    if port.is_empty() {
        return Err("MobaXterm did not store the name of the serial port".into());
    }
    p.host = port.into();
    let stored = field(2).parse::<u32>().unwrap_or(0);
    let speed = stored.checked_sub(1_000_000).unwrap_or(stored);
    if SPEEDS.contains(&speed) {
        p.baud = speed;
    } else {
        missing.push(format!(
            "Speed: MobaXterm stored \"{}\". Signalmast uses 115200 until you set it",
            shown(field(2))
        ));
    }
    match field(3) {
        n @ ("0" | "1" | "2" | "3") => p.serial_data_bits = n.as_bytes()[0] - b'0' + 5,
        _ => missing.push("Data bits: Signalmast uses 8 until you set them".into()),
    }
    if (field(4), field(5)) != ("0", "0") {
        missing.push(
            "Parity and stop bits: Signalmast uses no parity and one stop bit until you set them"
                .into(),
        );
    }
    if field(6) != "0" {
        missing.push("Flow control: Signalmast uses none until you set it".into());
    }
    for reason in missing {
        append(
            &mut p.notes,
            &format!("Not imported from MobaXterm: {reason}."),
        );
    }
    Ok(())
}

/// `10 % shell % ? % command`. Exports show shell 0 also as `0__PIPE__Bash`
/// (github.com/septmacbot/macbot-deploy, MacBot.mxtsessions).
fn local<'a>(
    p: &mut Profile,
    field: &impl Fn(usize) -> &'a str,
    missing: &mut Vec<String>,
) -> Result<(), String> {
    let (number, name) = field(1).split_once("__PIPE__").unwrap_or((field(1), ""));
    match (number, name.to_ascii_lowercase().as_str()) {
        ("0", "" | "bash") => {
            p.shell = "bash".into();
            missing.push(if cfg!(windows) {
                "Shell: MobaXterm used its own Bash. Signalmast opens Git Bash, which has other programs"
                    .into()
            } else {
                "Shell: MobaXterm used its own Bash. Signalmast opens the Bash of this computer".into()
            });
        }
        _ => {
            return Err(format!(
                "MobaXterm stored shell \"{}\", and the meaning of that value is not known. Create this session in Signalmast",
                shown(field(1))
            ))
        }
    }
    if !field(2).is_empty() {
        missing.push("Setting after the shell: its meaning is not known".into());
    }
    if !field(3).is_empty() {
        missing.push("Start command: not imported for safety".into());
    }
    Ok(())
}

/// `14 % distribution % ? % "Interactive shell" % ? % user`. The first field is in every example.
/// The user comes from one source only: github.com/ZerosAndOnesLLC/ezTerm.
fn wsl<'a>(p: &mut Profile, field: &impl Fn(usize) -> &'a str, missing: &mut Vec<String>) {
    p.host = unescape(field(1));
    if p.host.is_empty() {
        missing.push("Distribution: none was stored. Signalmast opens the default one".into());
    }
    if !matches!(field(3), "" | "Interactive shell") {
        missing.push("Start mode: Signalmast opens a shell".into());
    }
    if !field(5).is_empty() {
        missing.push(format!(
            "Username: probably \"{}\". Check it and enter it in Signalmast",
            shown(field(5))
        ));
    }
}

/// Only converters show this type, and they do not agree on the fields after the host:
/// github.com/totoshko88/RustConn and github.com/acebear17/Shellglow.
fn mosh<'a>(field: &impl Fn(usize) -> &'a str, missing: &mut Vec<String>) {
    let stored: Vec<_> = [field(2), field(3)]
        .into_iter()
        .filter(|s| !s.is_empty() && !plain_user(s, Kind::Mosh).is_empty())
        .map(|s| format!("\"{s}\""))
        .collect();
    missing.push(if stored.is_empty() {
        "Username and SSH port: none was found".into()
    } else {
        format!(
            "Username and SSH port: MobaXterm stored {}. Check them and enter them in Signalmast",
            stored.join(" and ")
        )
    });
}

fn percent_decode(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    decode(&out)
}

/// Read the sessions that PuTTY saved for the current user.
pub fn putty() -> Result<(Vec<Profile>, usize)> {
    #[cfg(windows)]
    {
        let sessions = registry::putty_sessions()?;
        let total = sessions.len();
        let profiles: Vec<_> = sessions
            .iter()
            .filter_map(|(name, values)| putty_session(name, values))
            .collect();
        let skipped = total - profiles.len();
        Ok((profiles, skipped))
    }
    #[cfg(not(windows))]
    anyhow::bail!("PuTTY import reads the Windows registry and works on Windows only")
}

/// The only values read from the registry. Proxy passwords and commands stay out.
#[cfg(any(windows, test))]
const PUTTY_VALUES: [&str; 15] = [
    "HostName",
    "Protocol",
    "PortNumber",
    "UserName",
    "PublicKeyFile",
    "ProxyMethod",
    "Compression",
    "PingInterval",
    "PingIntervalSecs",
    "SerialLine",
    "SerialSpeed",
    "SerialDataBits",
    "SerialStopHalfbits",
    "SerialParity",
    "SerialFlowControl",
];

#[cfg(any(windows, test))]
fn putty_session(name: &str, values: &HashMap<&'static str, String>) -> Option<Profile> {
    let name = percent_decode(name);
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return None;
    }
    let text = |key: &str| values.get(key).map_or("", |s| s.trim());
    let number = |key: &str| text(key).parse::<u32>().unwrap_or(0);
    let kind = match text("Protocol") {
        "ssh" => Kind::Ssh,
        "telnet" => Kind::Telnet,
        "serial" => Kind::Serial,
        "rlogin" => Kind::Rsh,
        _ => return None,
    };
    let mut p = Profile {
        name: format!("PuTTY/{name}"),
        kind,
        ..Default::default()
    };
    if kind == Kind::Serial {
        p.host = text("SerialLine").into();
        p.baud = number("SerialSpeed").min(4_000_000);
        p.serial_data_bits = match number("SerialDataBits") {
            0 | 8 => 0,
            n @ 5..=7 => n as u8,
            _ => return None,
        };
        p.serial_stop_bits = match number("SerialStopHalfbits") {
            0 | 2 => 0,
            4 => 2,
            _ => return None,
        };
        p.serial_parity = match number("SerialParity") {
            0 => "",
            1 => "odd",
            2 => "even",
            _ => return None,
        }
        .into();
        p.serial_flow = match number("SerialFlowControl") {
            0 => "",
            1 => "soft",
            2 => "hard",
            _ => return None,
        }
        .into();
    } else {
        // PuTTY accepts user@host in the host field.
        let (user, host) = text("HostName")
            .rsplit_once('@')
            .unwrap_or((text("UserName"), text("HostName")));
        p.host = host.into();
        let port = u16::try_from(number("PortNumber")).ok()?;
        p.port = if port == kind.default_port() { 0 } else { port };
        p.user = plain_user(user, kind);
        if kind == Kind::Ssh {
            set_key(&mut p, text("PublicKeyFile"));
            p.compression = number("Compression") != 0;
            let ping = number("PingInterval")
                .saturating_mul(60)
                .saturating_add(number("PingIntervalSecs"));
            p.keepalive = u16::try_from(ping).unwrap_or(0);
        }
        if number("ProxyMethod") != 0 {
            append(
                &mut p.notes,
                "PuTTY used a proxy for this session. The proxy was not imported.",
            );
        }
    }
    validate(&p).is_ok().then_some(p)
}

#[cfg(windows)]
mod registry {
    use super::*;
    use windows::{
        core::{HSTRING, PWSTR},
        Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::*,
        },
    };

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    fn value(key: &Key, session: &HSTRING, name: &str) -> Option<String> {
        let mut data = vec![0u16; 4096];
        let mut size = (data.len() * 2) as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let status = unsafe {
            RegGetValueW(
                key.0,
                session,
                &HSTRING::from(name),
                RRF_RT_REG_SZ | RRF_RT_REG_DWORD,
                Some(&mut kind),
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        if kind == REG_DWORD {
            return Some((data[0] as u32 | (data[1] as u32) << 16).to_string());
        }
        data.truncate(size as usize / 2);
        Some(
            String::from_utf16_lossy(&data)
                .trim_end_matches('\0')
                .into(),
        )
    }

    pub fn putty_sessions() -> Result<Vec<(String, HashMap<&'static str, String>)>> {
        let mut key = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                windows::core::w!(r"Software\SimonTatham\PuTTY\Sessions"),
                0,
                KEY_READ,
                &mut key,
            )
        };
        ensure!(
            status != ERROR_FILE_NOT_FOUND,
            "PuTTY has no saved sessions for this Windows user"
        );
        status.ok().context("Cannot read the PuTTY sessions")?;
        let key = Key(key);
        let mut sessions = Vec::new();
        for index in 0..MAX_SESSIONS as u32 {
            // A key name has at most 255 characters.
            let mut name = [0u16; 256];
            let mut size = name.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    key.0,
                    index,
                    PWSTR(name.as_mut_ptr()),
                    &mut size,
                    None,
                    PWSTR::null(),
                    None,
                    None,
                )
            };
            if status != ERROR_SUCCESS {
                break;
            }
            let session = HSTRING::from_wide(&name[..size as usize])?;
            let text = session.to_string_lossy();
            if text == "Default%20Settings" {
                continue;
            }
            let values = PUTTY_VALUES
                .iter()
                .filter_map(|&k| Some((k, value(&key, &session, k)?)))
                .collect();
            sessions.push((text, values));
        }
        Ok(sessions)
    }
}

/// The OpenSSH client configuration of the current user.
pub fn ssh_config_path() -> Result<PathBuf> {
    let home = home();
    ensure!(!home.is_empty(), "Cannot find your home folder");
    Ok(Path::new(&home).join(".ssh").join("config"))
}

fn home() -> String {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default()
}

/// Read `Host` blocks from an OpenSSH client configuration.
pub fn ssh_config(path: &Path) -> Result<(Vec<Profile>, usize)> {
    parse_ssh(open(path)?, &home())
}

/// Split a configuration line into a lowercase keyword and its arguments.
fn ssh_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim().trim_start_matches('\u{feff}');
    if line.starts_with('#') {
        return None;
    }
    let end = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let rest = line[end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in rest.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            '#' if !quoted && !started => break,
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if quoted {
        return None;
    }
    if started {
        words.push(word);
    }
    (!words.is_empty()).then(|| (line[..end].to_ascii_lowercase(), words))
}

fn parse_ssh(mut input: impl BufRead, home: &str) -> Result<(Vec<Profile>, usize)> {
    let mut blocks: Vec<(String, HashMap<String, String>)> = Vec::new();
    // A Host line can name several hosts, which then share the settings below it.
    let mut current = 0..0;
    let mut skipped = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if line.len() > MAX_LINE {
            continue;
        }
        let Some((key, words)) = ssh_line(&decode(&line)) else {
            continue;
        };
        match key.as_str() {
            "host" => {
                let start = blocks.len();
                // Every setting below is copied to each of these hosts.
                for name in words.into_iter().take(100) {
                    if name.contains(['*', '?', '!']) {
                        continue;
                    }
                    if blocks.len() >= MAX_SESSIONS {
                        skipped += 1;
                    } else {
                        blocks.push((name, HashMap::new()));
                    }
                }
                current = start..blocks.len();
            }
            "match" => current = 0..0,
            "include" => skipped += 1,
            "hostname" | "user" | "port" | "identityfile" | "proxyjump" | "proxycommand"
                if words[0].len() <= 1024 =>
            {
                for (_, values) in &mut blocks[current.clone()] {
                    // OpenSSH uses the first value it finds.
                    values
                        .entry(key.clone())
                        .or_insert_with(|| words[0].clone());
                }
            }
            _ => {}
        }
    }
    // The same host can have several blocks. The first value wins here too.
    let mut hosts: Vec<(String, HashMap<String, String>)> = Vec::new();
    let mut seen = HashMap::new();
    for (name, values) in blocks {
        let index = *seen.entry(name.clone()).or_insert(hosts.len());
        if index == hosts.len() {
            hosts.push((name, values));
        } else {
            for (key, value) in values {
                hosts[index].1.entry(key).or_insert(value);
            }
        }
    }
    let profiles: Vec<_> = hosts
        .iter()
        .filter_map(|(name, values)| ssh_host(name, values, home))
        .collect();
    skipped += hosts.len() - profiles.len();
    Ok((profiles, skipped))
}

fn ssh_host(name: &str, values: &HashMap<String, String>, home: &str) -> Option<Profile> {
    let value = |key: &str| {
        values
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.eq_ignore_ascii_case("none"))
            .unwrap_or("")
    };
    // A profile without the proxy command would take a different route.
    if name.chars().any(char::is_control) || !value("proxycommand").is_empty() {
        return None;
    }
    let mut p = Profile {
        name: format!("SSH config/{name}"),
        kind: Kind::Ssh,
        host: match value("hostname") {
            "" => name.into(),
            host => host.replace("%h", name),
        },
        user: value("user").into(),
        jump: value("proxyjump").into(),
        ..Default::default()
    };
    if !value("port").is_empty() {
        p.port = value("port").parse().ok().filter(|&n| n > 0)?;
        if p.port == 22 {
            p.port = 0;
        }
    }
    let key = value("identityfile");
    let path = match key.strip_prefix("~/").or_else(|| key.strip_prefix("%d/")) {
        Some(rest) if !home.is_empty() => Path::new(home).join(rest).to_string_lossy().into(),
        _ => key.to_owned(),
    };
    if path.contains('%') || path.starts_with('~') {
        append(
            &mut p.notes,
            "The key path in the SSH configuration uses placeholders. Select the key file yourself.",
        );
    } else {
        set_key(&mut p, &path);
    }
    validate(&p).is_ok().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: impl BufRead) -> Result<(Vec<Profile>, usize)> {
        let report = super::parse(input)?;
        let skipped = report.skipped();
        Ok((report.profiles, skipped))
    }

    #[test]
    fn groups_and_connection_fields_only() {
        let ini =
            b"[Bookmarks]\r\nImgNum=42\r\nShell=#109#0%example.net%2222%alice%opaque#extra\r\n\
            [Passwords]\nIgnored=#109#0%hidden%22%name\n\
            [Bookmarks_1]\nSubRep=Team\\West\nDesk=#91#4%pc%3389%<alias>%opaque\n\
            Port=#131#8%COM3%100\nInvalid=#109#0%-V%22%user\n\
            [Bookmarks_2]\nOther=#109#0%::1%22%bob\n";
        let (profiles, skipped) = parse(&ini[..]).unwrap();
        assert_eq!((profiles.len(), skipped), (3, 2));
        assert_eq!(profiles[0].port, 2222);
        assert_eq!(profiles[0].user, "alice");
        assert!(profiles[0].identity.is_empty());
        assert_eq!(profiles[1].kind, Kind::Rdp);
        assert_eq!(profiles[1].name, "Team/West/Desk");
        assert!(profiles[1].user.is_empty());
        assert_eq!(profiles[2].name, "Other");
    }

    // Lines in the form written by MobaXterm 24 to 26, with the space after "=".
    #[test]
    fn mobaxterm_session_types() {
        let ini = concat!(
            "[Bookmarks]\nSubRep=\nImgNum=42\n",
            r"Gate= #109#0%10.0.0.5%22%root%%-1%-1%rm -rf x%jump1__PIPE__jump2%22__PIPE__2200%ann__PIPE__<default>%0%0%0%_CurrentDrive_:\keys\id.ppk%%-1#MobaFont%10#0# #-1",
            "\nSwitch=; logout#98#1%switch.lan%2323%%%0#MobaFont\n",
            "Desk= #91#4%pc.lan%3389%ann@corp.example%-1%0%0%-1%-1%0%0%-1%%bastion%22%me%1%0%%0%rdg.example%-1%-1%0%-1%0%-1%0%0%-1%0%100000100000,2,rdg.example,,0,0#MobaFont\n",
            "Never= #91#4%pc.lan%3389%%0%0%0%0%-1%0%0%-1%%%%%0%0%%-1%rdg.example%-1%-1%0%-1%0%-1%0%0%0%0%100000100000,0,rdg.example,,0,0#MobaFont\n",
            "Screen= #128#5%vnc.lan%5901%-1%-1%%%%%-1%0%0%%0%%1080%%#MobaFont\n",
            "Files= #130#6%ftp.lan%21%me@site%\n",
            "Copy= #140#7%sftp.lan%22%me%-1%0%/srv%0%0%C:\\keys\\id%0%proxy%1080%me%hunter2#MobaFont\n",
            "Web= #313#11%https://example.net/a__PERCENT__20b%-1#MobaFont\n",
            "Intranet= #313#11%wiki.lan%-1\n",
            "Script= #313#11%javascript://x%-1\n",
        );
        let (list, skipped) = parse(ini.as_bytes()).unwrap();
        assert_eq!((list.len(), skipped), (9, 1));
        let get = |name: &str| list.iter().find(|p| p.name == name).unwrap();
        let gate = get("Gate");
        assert_eq!(gate.jump, "ann@jump1,jump2:2200");
        assert_eq!(gate.identity, r"C:\keys\id.ppk");
        assert!(gate.notes.contains("PuTTYgen") && gate.startup.is_empty());
        let telnet = get("Switch");
        assert_eq!((telnet.kind, telnet.port), (Kind::Telnet, 2323));
        let desk = get("Desk");
        assert_eq!(desk.user, "ann@corp.example");
        assert_eq!(desk.rdp_gateway, "rdg.example");
        assert!(desk.rdp_admin && desk.rdp_printers && desk.rdp_audio && desk.rdp_smartcards);
        assert!(!desk.rdp_drives && !desk.rdp_clipboard);
        assert!(desk.notes.contains("SSH gateway"));
        let never = get("Never");
        assert!(never.rdp_gateway.is_empty() && never.rdp_clipboard && never.notes.is_empty());
        assert!(get("Screen").vnc_view_only);
        assert_eq!(get("Files").user, "me@site");
        assert_eq!(get("Copy").identity, r"C:\keys\id");
        assert_eq!(get("Web").host, "https://example.net/a%20b");
        assert_eq!(get("Intranet").host, "http://wiki.lan");
        assert!(!serde_json::to_string(&list).unwrap().contains("hunter2"));
    }

    // Serial, Shell and macro lines have the form of published files, with other names.
    #[test]
    fn serial_shell_wsl_and_mosh() {
        let port = |n: u8| {
            if cfg!(windows) {
                format!("COM{n}  (USB-SERIAL CH340 (COM{n}))")
            } else {
                format!("/dev/ttyUSB{n}  (adapter)")
            }
        };
        let ini = format!(
            "[Bookmarks]\nSubRep=Lab\nImgNum=42\n\
            Switch=#131#8%0%1115200%3%0%0%0%2%{}#MobaFont%12#0# #-1\n\
            Router=#131#8%-2%1009600%3%0%0%1%2%{}#MobaFont#0# #-1\n\
            Meter=#131#8%1%19200%2%0%2%0%2%{}%0#MobaFont\n\
            Old=#131#8%0%7%3%0%0%0%2%{}#MobaFont\n\
            Lost=#131#8%0%7%3%0%0%1%2#MobaFont\n\
            Term=#97#10%0%#MobaFont%10\n\
            Build= #123#10%0__PIPE__Bash%%make all%#MobaFont\n\
            Dos= #129#10%1%#MobaFont\n\
            Linux=#151#14%Ubuntu-24.04%%Interactive shell%%%0#MobaFont\n\
            Mine=#151#14%Debian%%Interactive shell%%ann%0#MobaFont\n\
            Roam=#145#12%mosh.lan%2222%ann%%-1#MobaFont\n\
            Files=#84#9%C:\\x%0%#MobaFont\n",
            port(3),
            port(4),
            port(5),
            port(6)
        );
        let r = super::parse(ini.as_bytes()).unwrap();
        let get = |name: &str| {
            let name = format!("Lab/{name}");
            let p = r.profiles.iter().find(|p| p.name == name);
            let left: Vec<_> = r.left.iter().filter(|l| l.name == name).collect();
            let text: Vec<_> = left.iter().map(|l| l.reason.as_str()).collect();
            (p, text.join("; "))
        };
        let (switch, left) = get("Switch");
        let switch = switch.unwrap();
        assert_eq!(switch.host, port(3).split(' ').next().unwrap());
        assert_eq!((switch.baud, switch.serial_data_bits), (115_200, 8));
        assert_eq!(left, "", "everything was certain");
        assert!(switch.notes.is_empty());
        let (router, left) = get("Router");
        let router = router.unwrap();
        assert_eq!((router.baud, router.serial_flow.as_str()), (9600, ""));
        assert!(left.starts_with("Flow control") && router.notes.contains("Flow control"));
        let (meter, left) = get("Meter");
        assert_eq!(meter.unwrap().baud, 19200);
        assert_eq!(meter.unwrap().serial_data_bits, 7);
        assert!(left.starts_with("Parity and stop bits"));
        let (old, left) = get("Old");
        assert_eq!(old.unwrap().baud, 0);
        assert!(left.contains("stored \"7\""), "{left}");
        assert!(get("Lost").0.is_none() && get("Lost").1.contains("serial port"));
        let (term, left) = get("Term");
        assert_eq!(
            (term.unwrap().kind, &*term.unwrap().shell),
            (Kind::Local, "bash")
        );
        assert!(left.contains("own Bash"));
        let (build, left) = get("Build");
        assert!(left.contains("Start command"));
        assert!(!serde_json::to_string(build.unwrap())
            .unwrap()
            .contains("make"));
        assert!(get("Dos").0.is_none() && get("Dos").1.contains("shell \"1\""));
        let (linux, left) = get("Linux");
        assert_eq!(linux.unwrap().host, "Ubuntu-24.04");
        assert_eq!(left, "");
        let (mine, left) = get("Mine");
        assert!(mine.unwrap().user.is_empty() && left.contains("\"ann\""));
        let (roam, left) = get("Roam");
        assert_eq!((&*roam.unwrap().host, roam.unwrap().port), ("mosh.lan", 0));
        assert!(left.contains("\"2222\" and \"ann\""), "{left}");
        assert!(get("Files").0.is_none() && get("Files").1.contains("File bookmarks"));
        assert_eq!(r.skipped(), 3);
    }

    #[test]
    fn missing_parts_of_other_sessions_are_listed() {
        let ini = b"[Bookmarks]\nA=#109#0%h%22%<alias>%%-1%-1%top#x\nB=#109#0%h%22%ann%%-1%-1%#x\n";
        let r = super::parse(&ini[..]).unwrap();
        let left: Vec<_> = r.left.iter().map(|l| (l.name.as_str(), l.partly)).collect();
        assert_eq!(left, [("A", true), ("A", true)]);
        assert!(!r.left.iter().any(|l| l.reason.contains("top")));
        assert_eq!(r.skipped(), 0);
    }

    #[test]
    fn macros_become_typed_text() {
        let ini = "[Macros]\nM1=12:2:0:AT+NAME__EQQUAL__a__PTVIRG__b|258:13:1835009:RETURN|\n\
            Keys=258:99:3014657:c|258:9:983041:TAB|258:8:917505:BACK|258:27:65537:ESCAPE|256:37:1095434241:LEFT|258:58:2555905:COLON\n\
            Url=12:0:0:ls __PIIPE__ grep http__DBLDOT__//x__DIEZE__|\n\
            Slow=12:0:0:a|0:0:0:SLEEPEQUAL1200|12:0:0:b|\n\
            Hidden=65:95:67:8c:29:0c\nEmpty=\nMacro 01=\nF5=256:116:1:F5|\nBad=12:0\n\
            [Bookmarks]\nX=12:0:0:no|\n";
        let r = super::parse(ini.as_bytes()).unwrap();
        let want = [
            ("M1", "AT+NAME=a;b\r"),
            ("Keys", "c\t\x7f\x1b\x1b[D:"),
            ("Url", "ls | grep http://x#"),
        ];
        let got: Vec<_> = r.macros.iter().map(|(n, t)| (&**n, &**t)).collect();
        assert_eq!(got, want);
        let left: Vec<_> = r.left.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(
            left,
            ["Macro Slow", "Macro Hidden", "Macro F5", "Macro Bad", "X"]
        );
        let long = format!("[Macros]\nA={}\n", "12:0:0:aaaaaaaaaaaaaaaa|".repeat(2700));
        assert_eq!(super::parse(long.as_bytes()).unwrap().macros.len(), 1);
    }

    #[test]
    fn hostile_files_are_skipped_without_a_panic() {
        let mut ini = b"[Bookmarks]\n=\nA=\nB=#\nC=##\nD=#x#0%h%22\nE=#1#0\nF=#1#0%h%99999%u\n\
            G=#1#0%h%0%u\nH=#1#0%a b%22%u\nI=#1#5%h%22x\nJ=#1#4%h%3389%%%%%%%%%%%%%%%%%%a b\n\
            K=#1#0%h%22%%%%%%-oProxyCommand=x\nL=#99999999999#0%h%22\nM\x07=#1#0%h%22\n"
            .to_vec();
        ini.extend(b"Long=#1#0%");
        ini.extend(vec![b'a'; MAX_LINE]);
        ini.extend(b"%22\nCaf\xe9 \x80=#1#0%h%22\n\xff\xfe\x00[Bookmarks");
        let (list, skipped) = parse(&ini[..]).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Café €");
        assert_eq!(skipped, 15);
    }

    #[test]
    fn putty_values_become_profiles() {
        let session = |name: &str, values: &[(&'static str, &str)]| {
            let values = values.iter().map(|(k, v)| (*k, v.to_string())).collect();
            putty_session(name, &values)
        };
        let ssh = session(
            "Web%20server%2fnew%zz%",
            &[
                ("Protocol", "ssh"),
                ("HostName", "alice@web.example.org"),
                ("PortNumber", "2222"),
                ("UserName", "ignored"),
                ("PublicKeyFile", r"C:\keys\web.PPK"),
                ("PingInterval", "1"),
                ("PingIntervalSecs", "15"),
                ("ProxyMethod", "2"),
            ],
        )
        .unwrap();
        assert_eq!(ssh.name, "PuTTY/Web server/new%zz%");
        assert_eq!(
            (ssh.host.as_str(), ssh.user.as_str()),
            ("web.example.org", "alice")
        );
        assert_eq!((ssh.port, ssh.keepalive), (2222, 75));
        assert!(ssh.notes.contains("OpenSSH format") && ssh.notes.contains("proxy"));
        let line = if cfg!(windows) { "COM7" } else { "/dev/ttyS0" };
        let serial = session(
            "Console",
            &[
                ("Protocol", "serial"),
                ("SerialLine", line),
                ("SerialSpeed", "9600"),
                ("SerialDataBits", "7"),
                ("SerialStopHalfbits", "4"),
                ("SerialParity", "2"),
                ("SerialFlowControl", "1"),
            ],
        )
        .unwrap();
        assert_eq!((serial.baud, serial.serial_data_bits), (9600, 7));
        assert_eq!(serial.serial_stop_bits, 2);
        assert_eq!(serial.serial_parity, "even");
        assert_eq!(serial.serial_flow, "soft");
        let login = [
            ("Protocol", "rlogin"),
            ("HostName", "old"),
            ("PortNumber", "513"),
        ];
        let login = session("Old", &login).unwrap();
        assert_eq!((login.kind, login.port), (Kind::Rsh, 513));
        for bad in [
            &[("Protocol", "raw"), ("HostName", "h")][..],
            &[("Protocol", "ssh"), ("HostName", "")],
            &[("Protocol", "ssh"), ("HostName", "-oProxyCommand=x")],
            &[
                ("Protocol", "ssh"),
                ("HostName", "h"),
                ("PortNumber", "70000"),
            ],
            &[("Protocol", "serial"), ("SerialLine", "nul")],
        ] {
            assert!(session("Bad", bad).is_none());
        }
        assert!(session("%0a", &[("Protocol", "ssh"), ("HostName", "h")]).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn registry_reading_is_safe_without_putty() {
        // Reads only. The result depends on this computer.
        match putty() {
            Ok((list, _)) => assert!(list.iter().all(|p| p.name.starts_with("PuTTY/"))),
            Err(e) => assert!(e.to_string().contains("PuTTY")),
        }
    }

    #[test]
    fn ssh_configuration_hosts() {
        let text = "\u{feff}User nobody\n# comment\nInclude other\n\
            Host web *.lab db\n  HostName=%h.example.org\n\tUser alice\n  User late\n  Port 2222\n\
            Host=box\n  IdentityFile \"~/keys/my key\" # note\n  ProxyJump ann@web:2222,db\n\
            Host *\n  User all\nMatch host box\n  User matched\n\
            Host web\n  Port 1\n  ProxyJump none\n  IdentityFile ~/.ssh/%r\n\
            Host routed\n  ProxyCommand nc %h %p\n\
            Host evil\n  HostName -oProxyCommand=x\n\
            Host evil2\n  Port 0\nHost evil3\n  ProxyJump a,-V\nHost \"open\nHost\n";
        let (list, skipped) = parse_ssh(text.as_bytes(), "/home/me").unwrap();
        let names: Vec<_> = list.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["SSH config/web", "SSH config/db", "SSH config/box"]);
        assert_eq!(skipped, 5);
        let [web, db, own] = &list[..] else { panic!() };
        assert_eq!((web.host.as_str(), web.port), ("web.example.org", 2222));
        assert_eq!(
            (web.user.as_str(), db.host.as_str()),
            ("alice", "db.example.org")
        );
        assert!(web.identity.is_empty() && web.notes.contains("placeholders"));
        assert_eq!(own.host, "box");
        assert!(own.user.is_empty());
        assert_eq!(
            Path::new(&own.identity),
            Path::new("/home/me").join("keys/my key")
        );
        assert_eq!(own.jump, "ann@web:2222,db");
    }

    #[test]
    fn large_host_lists_stay_bounded() {
        let mut text = format!("Host {}\n", "a ".repeat(30_000));
        text.push_str(&format!("User {}\n", "b".repeat(60_000)));
        text.push_str("Port 5\n");
        let (list, _) = parse_ssh(text.as_bytes(), "").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].port, list[0].user.as_str()), (5, ""));
        assert!(load(Path::new("no-such-file.ini")).is_err());
        assert!(load(&std::env::temp_dir()).is_err());
    }

    #[test]
    #[ignore = "requires the local original INI"]
    fn local_ini_counts() -> Result<()> {
        let (profiles, skipped) = load(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../../original/MobaXterm_Portable_v25.2/MobaXterm.ini"),
        )?;
        let ssh = profiles.iter().filter(|p| p.kind == Kind::Ssh).count();
        let rdp = profiles.iter().filter(|p| p.kind == Kind::Rdp).count();
        println!("SSH {ssh}, RDP {rdp}, skipped {skipped}");
        assert!(ssh > 0 && rdp > 0);
        Ok(())
    }
}

#[test]
fn repeated_import_folder_name_has_a_total_size_limit() {
    let group = "x".repeat(MAX_LINE - 16);
    let mut input = format!("[Bookmarks]\nSubRep={group}\n");
    for i in 0..(2 * MAX_OUTPUT / group.len()) {
        input.push_str(&format!("{i}=#109#0%server%22%alice\n"));
    }
    let report = parse(input.as_bytes()).unwrap();
    assert!(!report.profiles.is_empty());
    assert!(report.profiles.iter().map(|p| p.name.len()).sum::<usize>() <= MAX_OUTPUT);
    assert!(report.left.iter().any(|entry| entry.reason == OUTPUT_LIMIT));
}

#[test]
fn all_import_diagnostics_share_the_same_entry_limit() {
    let mut input = "[Bookmarks]\nBad=broken\n".repeat(MAX_SESSIONS - 1);
    input.push_str("Long=");
    input.push_str(&"x".repeat(MAX_LINE));
    input.push_str("\n[Macros]\n_Invalid=malformed\n[Bookmarks]\nAnother=broken\n");
    let report = parse(input.as_bytes()).unwrap();
    assert_eq!(report.left.len(), MAX_SESSIONS);
    assert_eq!(report.left.last().unwrap().name, "Long");
}
