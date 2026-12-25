//! A shared session list on signalmast-share: the access key of this computer, who uses the list and
//! its earlier versions.
use crate::{catalog::Snapshot, store};
use anyhow::{bail, ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{io::Read, sync::Mutex, time::Duration};
use zeroize::Zeroizing;

const LIST: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Read,
    #[default]
    Edit,
    Admin,
}
impl Role {
    pub const ALL: [Self; 3] = [Self::Read, Self::Edit, Self::Admin];
    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "Can view",
            Self::Edit => "Can edit",
            Self::Admin => "Admin",
        }
    }
    /// The header of an answer. Servers before 0.13 have none and let everyone edit.
    pub fn from_header(text: Option<&str>) -> Self {
        match text {
            Some("read") => Self::Read,
            Some("admin") => Self::Admin,
            _ => Self::Edit,
        }
    }
}
#[derive(Clone, Debug, Deserialize)]
pub struct Me {
    pub name: String,
    pub role: Role,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Version {
    pub id: u64,
    pub time: u64,
    pub by: String,
    pub sessions: usize,
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub names: Vec<String>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Person {
    pub name: String,
    pub role: Role,
    #[serde(default)]
    pub seen: Option<u64>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Change {
    Add { name: String, role: Role },
    Role { name: String, role: Role },
    Key { name: String },
    Remove { name: String },
}

/// The key of this computer. `place` is the list it belongs to. The one from the environment
/// goes to the list that the user chose, as before.
struct Access {
    place: Option<String>,
    key: Zeroizing<String>,
}
static ACCESS: Mutex<Option<Access>> = Mutex::new(None);
#[derive(Deserialize, Serialize)]
struct Saved {
    place: String,
    /// Encrypted for this user of this computer.
    key: String,
}
const FILE: &str = "access.json";

fn hold(place: Option<String>, key: Zeroizing<String>) {
    *ACCESS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Access { place, key })
}
/// Called once before any worker, window or terminal is started, so that no other program
/// inherits the key.
pub fn take_token() {
    let token = store::setting("TOKEN");
    for name in ["SIGNALMAST_TOKEN", "HARBOR_TOKEN"] {
        std::env::remove_var(name)
    }
    if let Some(token) = token {
        return hold(None, Zeroizing::new(token));
    }
    let saved = std::fs::read(store::file(FILE)).ok();
    let saved = saved.and_then(|b| serde_json::from_slice::<Saved>(&b).ok());
    // A copy of this folder on another computer cannot read the key and asks for it again.
    if let Some((place, key)) = saved.and_then(|s| Some((s.place, sealed::open(&s.key)?))) {
        hold(Some(place), key)
    }
}
pub(crate) fn key(source: &str) -> Option<Zeroizing<String>> {
    let held = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    let a = held.as_ref()?;
    let ours = a
        .place
        .as_ref()
        .is_none_or(|p| base(p).is_some_and(|b| below(b, source)));
    ours.then(|| a.key.clone())
}
/// Whether this computer can keep the key encrypted for the next start.
pub const CAN_REMEMBER: bool = cfg!(windows);
/// Use this key from now on, and with `remember` also after a restart.
pub fn set_key(source: &str, key: &Zeroizing<String>, remember: bool) -> Result<()> {
    hold(Some(source.into()), key.clone());
    if !remember || !CAN_REMEMBER {
        return forget_saved();
    }
    let saved = Saved {
        place: source.into(),
        key: sealed::seal(key)?,
    };
    store::atomic(&store::file(FILE), &serde_json::to_vec_pretty(&saved)?)
}
fn forget_saved() -> Result<()> {
    match std::fs::remove_file(store::file(FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
/// Leave the list. The key on this computer is gone.
pub fn forget_key() -> Result<()> {
    *ACCESS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    forget_saved()
}

#[cfg(windows)]
mod sealed {
    use super::*;
    use windows::{
        core::PCWSTR,
        Win32::{
            Foundation::{LocalFree, HLOCAL},
            Security::Cryptography::{
                CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
            },
        },
    };
    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: b.len() as u32,
            pbData: b.as_ptr() as *mut u8,
        }
    }
    /// SAFETY: `out` comes from a successful call, which allocated it with LocalAlloc.
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
        let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let copy = Zeroizing::new(bytes.to_vec());
        zeroize::Zeroize::zeroize(bytes);
        LocalFree(HLOCAL(out.pbData.cast()));
        copy
    }
    pub fn seal(key: &str) -> Result<String> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: the input lives until the end of the call and Windows does not write to it.
        let sealed = unsafe {
            CryptProtectData(
                &blob(key.as_bytes()),
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )?;
            take(out)
        };
        Ok(sealed.iter().map(|b| format!("{b:02x}")).collect())
    }
    pub fn open(text: &str) -> Option<Zeroizing<String>> {
        let sealed: Vec<u8> = text
            .as_bytes()
            .chunks(2)
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok())
            .collect::<Option<_>>()?;
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as above.
        let key = unsafe {
            CryptUnprotectData(
                &blob(&sealed),
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
            .ok()?;
            take(out)
        };
        Some(Zeroizing::new(std::str::from_utf8(&key).ok()?.to_owned()))
    }
}
#[cfg(not(windows))]
mod sealed {
    use super::*;
    pub fn seal(_: &str) -> Result<String> {
        bail!("Signalmast cannot keep the access key on this computer")
    }
    pub fn open(_: &str) -> Option<Zeroizing<String>> {
        None
    }
}

/// The address without its last part, which the pages of one server share.
fn base(source: &str) -> Option<&str> {
    source.rsplit_once('/').map(|(b, _)| b)
}
/// A key from the environment belongs to the list that the user works with. It must not go to
/// another server that is chosen later.
pub(crate) fn bind(source: &str) {
    if crate::catalog::remote(source) {
        if let Some(a) = &mut *ACCESS.lock().unwrap_or_else(|e| e.into_inner()) {
            a.place.get_or_insert_with(|| source.into());
        }
    }
}
/// Whether `url` is a page of the server at `base`.
fn below(base: &str, url: &str) -> bool {
    url.strip_prefix(base).is_some_and(|r| r.starts_with('/'))
}
/// What people type becomes the full address of the list.
pub fn address(text: &str) -> Result<String> {
    let text = text.trim();
    ensure!(!text.is_empty(), "Enter the address of the server");
    let full = if text.contains("://") {
        text.to_owned()
    } else {
        format!("https://{text}")
    };
    let mut url = url::Url::parse(&full).context("This is not an address")?;
    ensure!(
        matches!(url.scheme(), "https" | "http") && url.host_str().is_some(),
        "Enter an address that starts with https://"
    );
    if matches!(url.path(), "" | "/") {
        url.set_path("/sessions.json")
    }
    Ok(url.into())
}
/// A sentence for the errors that a server of a shared list gives.
pub fn explain(e: &anyhow::Error) -> String {
    match e.downcast_ref::<ureq::Error>() {
        Some(ureq::Error::Status(401, _)) => {
            "The server does not accept your access key. Open Tools, Shared sessions to enter a \
             new one"
                .into()
        }
        Some(ureq::Error::Status(403, _)) => "Your role on this server does not allow that".into(),
        Some(ureq::Error::Status(404, _)) => {
            "This address has no shared list. Check it with whoever runs the server".into()
        }
        Some(ureq::Error::Status(412, _)) => {
            "Someone else changed the list at the same moment. Try again".into()
        }
        Some(ureq::Error::Status(503, _)) => "The list is busy. Try again in a moment".into(),
        Some(ureq::Error::Transport(t)) => match t.kind() {
            ureq::ErrorKind::Dns => "The name of the server was not found".into(),
            ureq::ErrorKind::ConnectionFailed => format!("The server does not answer: {t}"),
            _ => format!("{e:#}"),
        },
        _ => format!("{e:#}"),
    }
}
fn call<T: DeserializeOwned>(source: &str, page: &str, change: Option<&Change>) -> Result<T> {
    let url = format!("{}/{page}", base(source).context("Not a shared list")?);
    let sent = match change {
        None => crate::catalog::request("GET", &url)?.call(),
        Some(c) => crate::catalog::request("POST", &url)?
            .set("Content-Type", "application/json")
            .send_bytes(&serde_json::to_vec(c)?),
    };
    let answer = match sent {
        // The server explains why it refuses a change.
        Err(ureq::Error::Status(400 | 409, r)) => {
            let text = r.into_string().unwrap_or_default();
            let told = serde_json::from_str::<serde_json::Value>(&text).ok();
            let told = told.and_then(|v| Some(v["error"].as_str()?.to_owned()));
            bail!(told.unwrap_or_else(|| "The server refused this".into()))
        }
        other => other?,
    };
    let mut b = Vec::new();
    answer.into_reader().take(LIST + 1).read_to_end(&mut b)?;
    ensure!(b.len() as u64 <= LIST, "The answer is too large");
    serde_json::from_slice(&b).context("The server gave an answer that Signalmast does not know")
}
/// None for a server from before 0.13, which has one key and no history.
pub fn me(source: &str) -> Result<Option<Me>> {
    match call(source, "me", None) {
        Ok(me) => Ok(Some(me)),
        Err(e) if matches!(e.downcast_ref(), Some(ureq::Error::Status(404, _))) => Ok(None),
        Err(e) => Err(e),
    }
}
/// Newest first.
pub fn history(source: &str) -> Result<Vec<Version>> {
    call(source, "history", None)
}
/// Put an earlier version back. It goes as the server has it, and also works when the list of now
/// is one that Signalmast cannot read.
pub fn restore(source: &str, id: u64) -> Result<()> {
    let old: serde_json::Value = call(source, &format!("history/{id}"), None)?;
    let now = crate::catalog::request("GET", source)?.call()?;
    let tag = now.header("ETag").context("The server is read-only")?;
    crate::catalog::request("PUT", source)?
        .set("If-Match", tag)
        .set("Content-Type", "application/json")
        .send_bytes(&serde_json::to_vec_pretty(&old)?)?;
    Ok(())
}
pub fn people(source: &str) -> Result<Vec<Person>> {
    call(source, "people", None)
}
/// Returns the access key when the change made one.
pub fn change(source: &str, change: &Change) -> Result<Option<Zeroizing<String>>> {
    #[derive(Deserialize)]
    struct Done {
        key: Option<String>,
    }
    call::<Done>(source, "people", Some(change)).map(|d| d.key.map(Zeroizing::new))
}
/// Try a list with a key that is not in use yet.
pub fn join(source: &str, key: &Zeroizing<String>) -> Result<(Snapshot, Option<Me>)> {
    let before = std::mem::replace(
        &mut *ACCESS.lock().unwrap_or_else(|e| e.into_inner()),
        Some(Access {
            place: Some(source.into()),
            key: key.clone(),
        }),
    );
    let result = Snapshot::read(source).and_then(|s| Ok((s, me(source)?)));
    if result.is_err() {
        *ACCESS.lock().unwrap_or_else(|e| e.into_inner()) = before
    }
    result
}
/// "5 minutes ago"
pub fn ago(time: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let past = now
        .unwrap_or_default()
        .saturating_sub(Duration::from_secs(time))
        .as_secs();
    let (n, unit) = match past {
        0..60 => return "just now".into(),
        60..3600 => (past / 60, "minute"),
        3600..86400 => (past / 3600, "hour"),
        _ => (past / 86400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses_are_completed() {
        for (text, full) in [
            (
                "sessions.example.org",
                "https://sessions.example.org/sessions.json",
            ),
            (
                "http://127.0.0.1:8787/",
                "http://127.0.0.1:8787/sessions.json",
            ),
            (
                "https://a.example.org/team/list.json",
                "https://a.example.org/team/list.json",
            ),
        ] {
            assert_eq!(address(text).unwrap(), full)
        }
        assert!(address(" ").is_err());
        assert!(address("ftp://example.org").is_err());
    }
    #[test]
    fn a_key_goes_only_to_its_own_server() {
        let secret = Zeroizing::new("a key that must stay here".to_owned());
        set_key("https://a.example.org/sessions.json", &secret, true).unwrap();
        assert!(key("https://a.example.org/sessions.json").is_some());
        assert!(key("https://a.example.org/me").is_some());
        assert!(key("https://a.example.org/history/7").is_some());
        assert!(key("https://b.example.org/sessions.json").is_none());
        assert!(key("https://a.example.org.evil.example/sessions.json").is_none());
        assert!(key("http://a.example.org/sessions.json").is_none());
        let file = store::file(FILE);
        assert_eq!(file.exists(), CAN_REMEMBER);
        if CAN_REMEMBER {
            assert!(!std::fs::read_to_string(&file)
                .unwrap()
                .contains("must stay"));
            hold(None, Zeroizing::new("from the environment".to_owned()));
            bind("https://b.example.org/sessions.json");
            assert!(key("https://c.example.org/sessions.json").is_none());
            assert!(key("https://b.example.org/sessions.json").is_some());
            take_token();
            assert_eq!(key("https://a.example.org/me").unwrap(), secret);
        }
        forget_key().unwrap();
        assert!(!file.exists() && key("https://a.example.org/me").is_none());
    }
}
