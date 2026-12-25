//! Who may use the shared list. The file holds a hash of each access key, never the key itself.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};
use subtle::ConstantTimeEq;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// See and open sessions.
    Read,
    /// Also change them, and see and restore earlier versions.
    Edit,
    /// Also decide who has access.
    Admin,
}
impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Admin => "admin",
        }
    }
}
impl std::str::FromStr for Role {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        [Self::Read, Self::Edit, Self::Admin]
            .into_iter()
            .find(|r| r.name() == s)
            .context("Choose the role read, edit or admin")
    }
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Person {
    pub name: String,
    pub role: Role,
    /// SHA-256 of the access key. The key is random, so it needs no slow hash.
    key: String,
    pub added: u64,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Change {
    Add {
        name: String,
        role: Role,
    },
    Role {
        name: String,
        role: Role,
    },
    /// Make a new key. The old one stops working at once.
    Key {
        name: String,
    },
    Remove {
        name: String,
    },
}
/// Who asks for a change.
pub enum Asker<'a> {
    /// The token or the command line of the server, which can always give access again.
    Owner,
    /// `spare` tells that there is an owner as well.
    Admin { key: &'a str, spare: bool },
}
/// The name of whoever uses the token of the server itself.
pub const OWNER: &str = "Owner";

pub struct People {
    file: PathBuf,
    lock: PathBuf,
}
fn hash(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}
fn new_key() -> Result<String> {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|e| anyhow::anyhow!("No random numbers: {e}"))?;
    Ok(raw
        .iter()
        .fold("signalmast_".to_owned(), |s, b| format!("{s}{b:02x}")))
}
impl People {
    pub fn new(catalog: &Path) -> Self {
        Self {
            file: catalog.with_extension("people.json"),
            lock: catalog.with_extension("people.lock"),
        }
    }
    /// Read for every request, so a change on the command line works at once.
    pub fn list(&self) -> Result<Vec<Person>> {
        match fs::read(&self.file) {
            Ok(b) => serde_json::from_slice(&b)
                .with_context(|| format!("{} is damaged", self.file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }
    pub fn find(&self, key: &str) -> Result<Option<Person>> {
        let key = hash(key);
        Ok(self
            .list()?
            .into_iter()
            .find(|p| bool::from(p.key.as_bytes().ct_eq(key.as_bytes()))))
    }
    /// Returns the access key when there is a new one. It cannot be shown again.
    pub fn change(&self, change: Change, asker: Asker) -> Result<Option<String>> {
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.lock)?;
        lock.lock()?;
        let mut all = self.list()?;
        // Checked again under the lock: this admin may have lost the right a moment ago.
        let spare = match asker {
            Asker::Owner => true,
            Asker::Admin { key, spare } => {
                let key = hash(key);
                let valid = all.iter().any(|p| {
                    p.role == Role::Admin && bool::from(p.key.as_bytes().ct_eq(key.as_bytes()))
                });
                ensure!(valid, "You are not an admin any more");
                spare
            }
        };
        let at = |all: &[Person], name: &str| {
            all.iter()
                .position(|p| p.name == name)
                .with_context(|| format!("{name} is not in the list"))
        };
        let mut key = None;
        match change {
            Change::Add { name, role } => {
                let name = name.trim().to_owned();
                ensure!(
                    !name.is_empty()
                        && name.chars().count() <= 60
                        && !name.chars().any(char::is_control),
                    "Enter a name of at most 60 characters"
                );
                let lower = name.to_lowercase();
                ensure!(
                    lower != OWNER.to_lowercase()
                        && all.iter().all(|p| p.name.to_lowercase() != lower),
                    "{name} is already in the list"
                );
                ensure!(all.len() < 500, "The list is full");
                let new = new_key()?;
                all.push(Person {
                    name,
                    role,
                    key: hash(&new),
                    added: super::now(),
                });
                key = Some(new)
            }
            Change::Role { name, role } => {
                let i = at(&all, &name)?;
                all[i].role = role
            }
            Change::Key { name } => {
                let i = at(&all, &name)?;
                let new = new_key()?;
                all[i].key = hash(&new);
                key = Some(new)
            }
            Change::Remove { name } => {
                let i = at(&all, &name)?;
                all.remove(i);
            }
        }
        if !spare && !all.iter().any(|p| p.role == Role::Admin) {
            bail!("Someone has to stay admin")
        }
        super::write(&self.file, &serde_json::to_vec_pretty(&all)?)?;
        Ok(key)
    }
}
