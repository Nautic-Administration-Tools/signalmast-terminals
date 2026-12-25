//! Model and in-memory state for the portable vault.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::protocol::{s3_endpoint, Kind, Profile};

mod cli;
mod format;
mod manager;
mod panel;

pub use cli::cli;
use format::{derive, open, random, Salt, Unlocked};
pub use manager::{Login, Policy, SaveMode};

#[derive(Clone, Default, Zeroize, Serialize, Deserialize, PartialEq, Eq)]
pub struct Target {
    pub identity: String,
    pub protocol: String,
    pub server: String,
    pub port: u16,
}
impl Target {
    pub fn from(p: &Profile) -> Self {
        Self {
            protocol: p.kind.vault_name().into(),
            identity: match p.kind {
                Kind::Rdp => String::new(),
                // Use the existing identity field so older versions can open the vault but
                // cannot mistake a scoped password for one belonging to an older target.
                Kind::Ftp if p.ftp_implicit => FTP_IMPLICIT.into(),
                Kind::Ftp if p.ftp_tls => FTP_EXPLICIT.into(),
                Kind::Ftp => FTP_PLAIN.into(),
                Kind::AwsS3 if !p.s3_endpoint.trim().is_empty() => {
                    s3_target_identity(&p.s3_endpoint).unwrap_or_else(|_| INVALID_S3.into())
                }
                // A login for one plugin must not go to another.
                Kind::Plugin => format!("{PLUGIN}{}", p.plugin),
                Kind::AwsS3 if p.identity.trim().starts_with('\0') => String::new(),
                _ => p.identity.trim().into(),
            },
            // Names such as those of containers can differ only in capitals.
            server: match p.kind {
                Kind::Plugin => p.host.trim().into(),
                _ => p.host.trim().to_ascii_lowercase(),
            },
            port: p.effective_port(),
        }
    }

    fn accepts(&self, stored: Option<&Self>) -> bool {
        if self.identity == INVALID_S3 {
            return false;
        }
        // Before 0.10 an FTP login did not name the transport. It could hold a key file that the
        // session had as another type, and implicit TLS had port 21 unless the user typed one.
        // Plain FTP still asks before a password goes out.
        let older = |t: &Self| {
            let port = t.port == self.port
                || self.identity == FTP_IMPLICIT && (t.port, self.port) == (21, 990);
            t.protocol == Kind::Ftp.vault_name()
                && !t.identity.starts_with('\0')
                && (&t.protocol, &t.server) == (&self.protocol, &self.server)
                && port
        };
        stored.is_none_or(|t| t == self || older(t))
    }
}
// These values are reserved for connection details rather than identity file paths.
const FTP_PLAIN: &str = "\0ftp:plain";
const FTP_EXPLICIT: &str = "\0ftp:explicit";
const FTP_IMPLICIT: &str = "\0ftp:implicit";

const PLUGIN: &str = "\0plugin:";
const S3_ENDPOINT: &str = "\0s3:";
const INVALID_S3: &str = "\0invalid s3 endpoint";

fn s3_target_identity(text: &str) -> Result<String> {
    Ok(s3_endpoint(text)?.map_or_else(String::new, |url| {
        // The S3 client strips trailing slashes before appending the bucket.
        format!("{S3_ENDPOINT}{}", url.as_str().trim_end_matches('/'))
    }))
}

#[derive(Default, Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Credential {
    #[serde(default)]
    pub target: Option<Target>,
    #[serde(default)]
    pub other_key: String,
    pub username: String,
    pub password: String,
    pub private_key: String,
    pub public_key: String,
}
#[derive(Clone, Serialize, Deserialize)]
enum Item {
    Standard(Credential),
    Protected {
        salt: Salt,
        blob: Vec<u8>,
        #[serde(default)]
        target: Option<Target>,
    },
}
type Items = BTreeMap<String, Item>;

#[derive(Default, Zeroize, ZeroizeOnDrop)]
struct Form {
    export_path: String,
    exporting: bool,
    bulk: bool,
    show: bool,
    other_path: String,
    password: String,
    confirm: String,
    alias: String,
    item_password: String,
    replacement: String,
    existing: bool,
    protect: bool,
    credential: Credential,
    editing: bool,
    rotating: bool,
    rotated: bool,
    filter: String,
    selected: String,
    protected_only: bool,
    loaded: bool,
    deleting: bool,
    private_path: String,
    public_path: String,
}
#[derive(Default)]
pub struct Vault {
    pub passwords: bool,
    reveal: Option<std::time::Instant>,
    path: PathBuf,
    path_text: String,
    state: Option<Unlocked>,
    form: Form,
    message: String,
}
impl Vault {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path_text: path.to_string_lossy().to_string(),
            path,
            ..Self::default()
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    // Isolated, in-memory fixture for the screenshot renderer.
    pub fn example() -> Self {
        let mut demo = Self::new(PathBuf::new());
        demo.path_text = "Example credentials".into();
        let mut items: Items = [
            ("Build services", "builder"),
            ("Office desktop", "demo"),
            ("Shared files", "team"),
        ]
        .into_iter()
        .map(|(alias, user)| {
            (
                alias.to_owned(),
                Item::Standard(Credential {
                    target: None,
                    other_key: String::new(),
                    username: user.into(),
                    password: "example only".into(),
                    private_key: String::new(),
                    public_key: String::new(),
                }),
            )
        })
        .collect();
        for (alias, user, server, kind) in [
            ("Build SSH", "builder", "build.example.org", Kind::Ssh),
            ("Office RDP", "demo", "desktop.example.org", Kind::Rdp),
            ("Reports", "analyst", "reports.example.org", Kind::Sftp),
        ] {
            let mut c = Credential::default();
            c.target = Some(Target::from(&Profile {
                host: server.into(),
                kind,
                ..Default::default()
            }));
            c.username = user.into();
            c.password = "demo".into();
            items.insert(alias.into(), Item::Standard(c));
        }
        let mut key = Credential::default();
        key.username = "operator".into();
        key.private_key = "Example only".into();
        items.insert("Deployment key".into(), Item::Standard(key));
        let mut other = Credential::default();
        other.other_key = "Example only".into();
        items.insert("Service token".into(), Item::Standard(other));
        demo.state = Some(Unlocked {
            key: Zeroizing::new(random().expect("demo key")),
            salt: random().expect("demo salt"),
            items,
            snapshot: vec![],
        });
        demo
    }
    pub fn is_unlocked(&self) -> bool {
        self.state.is_some()
    }
    pub fn lock(&mut self) {
        self.state = None;
        self.clear_form();
    }
    pub fn clear_form(&mut self) {
        self.form = Form::default();
        self.reveal = None;
        self.message.clear();
    }
    pub fn aliases(&self) -> Vec<String> {
        self.state
            .as_ref()
            .map(|s| s.items.keys().cloned().collect())
            .unwrap_or_default()
    }
    pub fn protected(&self, alias: &str) -> bool {
        matches!(
            self.state.as_ref().and_then(|s| s.items.get(alias)),
            Some(Item::Protected { .. })
        )
    }
    pub fn get(&self, alias: &str, item_password: &str) -> Result<Credential> {
        let state = self.state.as_ref().context("Vault locked")?;
        match state.items.get(alias).context("Unknown credential alias")? {
            Item::Standard(c) => Ok(c.clone()),
            Item::Protected { salt, blob, .. } => {
                open(&derive(item_password, salt)?, alias.as_bytes(), blob)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_roundtrip_wrong_password_and_tamper() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("vault");
        let mut v = Vault::new(path.clone());
        v.create("master credential")?;
        let mut item = Credential::default();
        item.username = "test username".into();
        item.password = "example secret".into();
        item.private_key = "private key text".into();
        item.public_key = "public key text".into();
        v.save("server alias", item.clone(), None, "item password")?;
        v.save("second alias", item, None, "")?;
        v.lock();
        assert!(v.get("second alias", "").is_err());
        assert!(v.unlock("wrong master").is_err());
        v.unlock("master credential")?;
        assert!(v.protected("server alias"));
        assert!(v.get("server alias", "wrong password").is_err());
        assert_eq!(
            v.get("server alias", "item password")?.private_key,
            "private key text"
        );
        assert_eq!(v.get("second alias", "")?.password, "example secret");
        let mut bytes = std::fs::read(&path)?;
        for value in [
            "master credential",
            "example secret",
            "server alias",
            "private key text",
            "test username",
        ] {
            assert!(!bytes.windows(value.len()).any(|x| x == value.as_bytes()));
        }
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&path, &bytes)?;
        assert!(v.remove("second alias", "").is_err());
        assert!(v.get("second alias", "").is_ok());
        assert!(v.unlock("master credential").is_err());
        assert!(!v.is_unlocked());
        Ok(())
    }
    #[test]
    fn change_master_preserves_item_protection_and_rejects_bad_current_password() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("vault");
        let mut v = Vault::new(path.clone());
        v.create("initial test phrase")?;
        let mut c = Credential::default();
        c.password = "synthetic credential".into();
        v.save("plain", c.clone(), None, "")?;
        v.save("protected", c, None, "item secret")?;
        let before = std::fs::read(&path)?;
        assert!(v.change_master("incorrect", "next test phrase").is_err());
        assert_eq!(std::fs::read(&path)?, before);
        v.change_master("initial test phrase", "next test phrase")?;
        assert_ne!(&std::fs::read(&path)?[8..24], &before[8..24]);
        v.lock();
        assert!(v.unlock("initial test phrase").is_err());
        v.unlock("next test phrase")?;
        assert_eq!(v.get("plain", "")?.password, "synthetic credential");
        assert!(v.protected("protected"));
        assert!(v.get("protected", "").is_err());
        assert_eq!(
            v.get("protected", "item secret")?.password,
            "synthetic credential"
        );
        Ok(())
    }
    #[test]
    fn stale_writes_and_duplicate_names_are_rejected() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("vault");
        let mut a = Vault::new(path.clone());
        let mut b = Vault::new(path);
        a.create("example")?;
        b.unlock("example")?;
        let mut item = Credential::default();
        item.password = "first".into();
        a.save("demo", item.clone(), None, "")?;
        assert!(a.save("demo", item.clone(), None, "").is_err());
        assert!(b.save("other", item.clone(), None, "").is_err());
        item.password = "changed".into();
        a.save("demo", item, Some(""), "")?;
        assert_eq!(a.get("demo", "")?.password, "changed");
        a.remove("demo", "")?;
        assert!(a.aliases().is_empty());
        Ok(())
    }
}

#[test]
fn ftp_targets_do_not_reuse_passwords_across_transports() {
    let plain = Profile {
        kind: Kind::Ftp,
        host: "files.example.org".into(),
        ..Profile::default()
    };
    let explicit = Profile {
        ftp_tls: true,
        ..plain.clone()
    };
    let implicit = Profile {
        ftp_implicit: true,
        ..explicit.clone()
    };
    let mut old = Credential::default();
    old.target = Some(
        serde_json::from_str(
            r#"{"identity":"","protocol":"FTP","server":"files.example.org","port":21}"#,
        )
        .unwrap(),
    );
    old.password = "example".into();
    assert!(old.check_for(&plain).is_ok());
    assert!(old.check_for(&explicit).is_ok());
    assert!(old.check_for(&implicit).is_ok());
    let elsewhere = Profile {
        port: 2121,
        ..implicit.clone()
    };
    assert!(old.check_for(&elsewhere).is_err());
    let mut saved = old;
    saved.target = Some(Target::from(&implicit));
    assert_eq!(saved.target.as_ref().unwrap().port, 990);
    assert!(saved.check_for(&implicit).is_ok());
    assert!(saved.check_for(&plain).is_err());
    assert!(saved.check_for(&explicit).is_err());
    let same_port = Profile { port: 990, ..plain };
    assert!(saved.check_for(&same_port).is_err());
}

#[test]
fn s3_logins_stay_with_their_bucket_and_endpoint() {
    let aws = Profile {
        kind: Kind::AwsS3,
        host: "reports".into(),
        ..Profile::default()
    };
    let custom = Profile {
        s3_endpoint: " https://STORE.example.org:443/base/ ".into(),
        ..aws.clone()
    };
    let same = Profile {
        s3_endpoint: "https://store.example.org/base".into(),
        ..aws.clone()
    };
    let mut old = Credential::default();
    old.target = Some(
        serde_json::from_str(r#"{"identity":"","protocol":"AWS S3","server":"reports","port":0}"#)
            .unwrap(),
    );
    old.password = "example".into();
    assert!(old.check_for(&aws).is_ok());
    assert!(old.check_for(&custom).is_err());
    let mut saved = old.clone();
    saved.target = Some(Target::from(&custom));
    assert!(saved.check_for(&same).is_ok());
    assert!(saved.check_for(&aws).is_err());
    let forged = Profile {
        identity: saved.target.as_ref().unwrap().identity.clone(),
        ..aws.clone()
    };
    assert!(saved.check_for(&forged).is_err());
    for endpoint in [
        "https://different.example.org/base",
        "https://store.example.org:8443/base",
        "https://store.example.org/Base",
        "https://user:secret@store.example.org/base",
    ] {
        let changed = Profile {
            s3_endpoint: endpoint.into(),
            ..aws.clone()
        };
        assert!(saved.check_for(&changed).is_err(), "{endpoint}");
    }
    let different_bucket = Profile {
        host: "other".into(),
        ..custom.clone()
    };
    assert!(saved.check_for(&different_bucket).is_err());
    let mut generic = old;
    generic.target = None;
    assert!(generic.check_for(&aws).is_ok());
    assert!(generic.check_for(&custom).is_ok());
}
