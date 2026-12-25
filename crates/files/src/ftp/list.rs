//! Folder listings: MLSD facts, `ls -l` rows and the Windows format.
use crate::{
    remote::Entry,
    time::{civil_time, unix_time},
};

/// `YYYYMMDDHHMMSS[.sss]` in UTC.
pub(super) fn timestamp(s: &str) -> Option<i64> {
    let s = s.get(..14)?;
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |a: usize, b: usize| s[a..b].parse::<u32>().ok();
    unix_time(
        i64::from(n(0, 4)?),
        n(4, 6)?,
        n(6, 8)?,
        n(8, 10)?,
        n(10, 12)?,
        n(12, 14)?,
    )
}

/// One fact of an MLST or MLSD line.
pub(super) fn fact<'a>(line: &'a str, wanted: &str) -> Option<&'a str> {
    let facts = line.split_once(' ')?.0;
    facts.split(';').find_map(|f| {
        let (key, value) = f.split_once('=')?;
        key.eq_ignore_ascii_case(wanted).then_some(value)
    })
}
/// Parse `fact=value;... name`. The flag is false for the folder itself and its parent.
pub(super) fn parse_facts(line: &str) -> Option<(Entry, bool)> {
    let (facts, name) = line.split_once(' ')?;
    let mut entry = Entry {
        name: name.into(),
        ..Default::default()
    };
    let mut child = true;
    for fact in facts.split(';') {
        let Some((key, value)) = fact.split_once('=') else {
            continue;
        };
        let value_lower = value.to_ascii_lowercase();
        match key.to_ascii_lowercase().as_str() {
            "type" => match value_lower.as_str() {
                "dir" => entry.folder = true,
                "cdir" | "pdir" => {
                    entry.folder = true;
                    child = false;
                }
                t => {
                    entry.link = t.starts_with("os.unix=slink") || t.starts_with("os.unix=symlink")
                }
            },
            "size" => entry.size = value.parse().ok(),
            "modify" => entry.modified = timestamp(value),
            "unique" => entry.id = Some(value.into()).filter(|v: &String| !v.is_empty()),
            "unix.mode" => entry.mode = u32::from_str_radix(value, 8).ok().map(|m| m & 0o7777),
            _ => {}
        }
    }
    if entry.folder {
        entry.size = None;
    }
    Some((entry, child))
}

#[cfg(test)]
pub(super) fn parse_mlsd(line: &str) -> Option<Entry> {
    parse_facts(line).and_then(|(e, child)| child.then_some(e))
}

/// Split off the next whitespace-separated word.
fn word(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    Some(s.split_at(s.find(char::is_whitespace).unwrap_or(s.len())))
}

pub(super) fn is_windows(line: &str) -> bool {
    line.starts_with(|c: char| c.is_ascii_digit())
}
pub(super) fn parse_list(line: &str, now: i64) -> Option<Entry> {
    if is_windows(line) {
        parse_windows(line)
    } else {
        parse_unix(line, now)
    }
}

/// `01-23-24  04:05PM       <DIR>          name`
fn parse_windows(line: &str) -> Option<Entry> {
    let (date, rest) = word(line)?;
    let (time, rest) = word(rest)?;
    let (size, rest) = word(rest)?;
    let mut d = date.split(['-', '/']);
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    let mut year: i64 = d.next()?.parse().ok()?;
    if year < 100 {
        year += if year < 70 { 2000 } else { 1900 };
    }
    let upper = time.to_ascii_uppercase();
    let pm = upper.ends_with("PM");
    let half = pm || upper.ends_with("AM");
    let (hour, minute) = upper.trim_end_matches(['A', 'P', 'M']).split_once(':')?;
    let mut hour: u32 = hour.parse().ok()?;
    if half {
        hour = hour % 12 + if pm { 12 } else { 0 };
    }
    let folder = size.eq_ignore_ascii_case("<DIR>");
    let link = ["<SYMLINK>", "<SYMLINKD>", "<JUNCTION>"]
        .iter()
        .any(|l| size.eq_ignore_ascii_case(l));
    let size = if folder || link {
        None
    } else {
        Some(size.parse().ok()?)
    };
    Some(Entry {
        name: rest.trim_start().into(),
        folder,
        link,
        size,
        modified: unix_time(year, month, day, hour, minute.parse().ok()?, 0),
        ..Default::default()
    })
}

pub(super) fn link_name(text: &str) -> &str {
    text.split_once(" -> ").map_or(text, |(n, _)| n)
}
fn parse_unix(line: &str, now: i64) -> Option<Entry> {
    unix_row(line, now).map(|(text, mut entry)| {
        if entry.link {
            entry.name = link_name(&text).into()
        }
        entry
    })
}
/// `-rw-r--r-- 1 owner group 42 Jan  5 12:00 name`, and the name with the target of a link.
pub(super) fn unix_row(line: &str, now: i64) -> Option<(String, Entry)> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let (perms, mut rest) = word(line)?;
    let p = perms.as_bytes();
    if p.len() < 10 || !b"-dlbcsp".contains(&p[0]) {
        return None;
    }
    let mut mode = 0;
    for (i, &c) in p[1..10].iter().enumerate() {
        let bit = 0o400 >> i;
        match c {
            b'r' | b'w' | b'x' => mode |= bit,
            b's' | b't' => mode |= bit | [0o4000, 0o2000, 0o1000][i / 3],
            b'S' | b'T' => mode |= [0o4000, 0o2000, 0o1000][i / 3],
            _ => {}
        }
    }
    // Owner and group columns vary, so find the date and take the number before it.
    let mut previous = "";
    for _ in 0..8 {
        let (token, after) = word(rest)?;
        rest = after;
        let month = MONTHS.iter().position(|m| token.eq_ignore_ascii_case(m));
        let size = previous.parse::<u64>().ok();
        previous = token;
        let (Some(month), Some(size)) = (month, size) else {
            continue;
        };
        let (day, after) = word(rest)?;
        let (when, after) = word(after)?;
        let Ok(day) = day.parse::<u32>() else {
            continue;
        };
        let month = month as u32 + 1;
        let modified = if let Some((h, m)) = when.split_once(':') {
            // Recent files omit the year: take the latest one that is not in the future.
            let year = civil_time(now).0;
            let (h, m) = (h.parse().ok()?, m.parse().ok()?);
            match unix_time(year, month, day, h, m, 0) {
                Some(t) if t <= now + 86_400 => Some(t),
                _ => unix_time(year - 1, month, day, h, m, 0),
            }
        } else {
            unix_time(when.parse().ok()?, month, day, 0, 0, 0)
        };
        let name = after.strip_prefix(' ').unwrap_or(after);
        let link = p[0] == b'l';
        let folder = p[0] == b'd';
        let entry = Entry {
            name: name.into(),
            folder,
            link,
            size: (!folder && !link).then_some(size),
            modified,
            mode: Some(mode),
            id: None,
        };
        return Some((name.into(), entry));
    }
    None
}
