//! Portable vault formats v1 (read) and v2 (read/write). The authenticated header fixes the Argon2id
//! parameters. Every write and every protected item gets a fresh XChaCha nonce.
use super::{s3_target_identity, Credential, Item, Items, Vault, S3_ENDPOINT};
use crate::protocol::Kind;
use anyhow::{ensure, Context, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    aead::{Aead, Payload},
    KeyInit, XChaCha20Poly1305, XNonce,
};
use serde::Serialize;
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};
use zeroize::Zeroizing;

pub(super) const MAGIC: &[u8; 8] = b"HARBORV1";
const MAX: u64 = 16 * 1024 * 1024;
type Key = Zeroizing<[u8; 32]>;
pub(super) type Salt = [u8; 16];
pub(super) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0; N];
    getrandom::fill(&mut buf).map_err(|e| anyhow::anyhow!("Random source unavailable: {e}"))?;
    Ok(buf)
}
pub(super) fn derive(password: &str, salt: &Salt) -> Result<Key> {
    ensure!(!password.is_empty(), "A password or PIN is required");
    let mut key = Zeroizing::new([0u8; 32]);
    let params = Params::new(65536, 3, 1, Some(32))
        .map_err(|_| anyhow::anyhow!("Invalid KDF parameters"))?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key[..])
        .map_err(|_| anyhow::anyhow!("Password processing failed"))?;
    Ok(key)
}
pub(super) fn seal<T: Serialize>(key: &Key, context: &[u8], value: &T) -> Result<Vec<u8>> {
    let nonce = random::<24>()?;
    let plain = Zeroizing::new(serde_json::to_vec(value)?);
    let mut result = nonce.to_vec();
    let cipher = XChaCha20Poly1305::new((&**key).into());
    let encrypted = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                aad: context,
                msg: &plain,
            },
        )
        .map_err(|_| anyhow::anyhow!("Encryption failed"))?;
    result.extend(encrypted);
    Ok(result)
}
pub(super) fn open<T: serde::de::DeserializeOwned>(
    key: &Key,
    context: &[u8],
    data: &[u8],
) -> Result<T> {
    ensure!(data.len() >= 40, "Truncated vault data");
    let cipher = XChaCha20Poly1305::new((&**key).into());
    let plain = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(&data[..24]),
                Payload {
                    aad: context,
                    msg: &data[24..],
                },
            )
            .map_err(|_| anyhow::anyhow!("Incorrect password or damaged vault"))?,
    );
    serde_json::from_slice(&plain).map_err(|_| anyhow::anyhow!("Invalid vault contents"))
}
fn read_limited(mut file: File, limit: u64) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(file.metadata()?.is_file(), "Expected a regular file");
    let mut data = Zeroizing::new(Vec::new());
    (&mut file).take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= limit, "File exceeds size limit");
    Ok(data)
}
pub(super) fn read_key(path: &str) -> Result<String> {
    if path.is_empty() {
        return Ok(String::new());
    }
    let bytes = read_limited(File::open(path)?, 1024 * 1024)?;
    Ok(std::str::from_utf8(&bytes)
        .context("SSH key must be text")?
        .to_owned())
}
pub(super) struct Unlocked {
    pub(super) key: Key,
    pub(super) salt: Salt,
    pub(super) items: Items,
    pub(super) snapshot: Vec<u8>,
}
impl Unlocked {
    pub(super) fn commit(&mut self, path: &Path, items: Items) -> Result<()> {
        let mut bytes = b"HARBORV2".to_vec();
        bytes.extend(self.salt);
        let encrypted = seal(&self.key, &bytes, &items)?;
        bytes.extend(encrypted);
        ensure!(bytes.len() as u64 <= MAX, "Vault exceeds 16 MiB");
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        if self.snapshot.is_empty() {
            temp.persist_noclobber(path)
                .context("Cannot create vault. Choose a new file")?;
        } else {
            // A separate local lock lets Windows replace the closed vault atomically.
            use sha2::{Digest, Sha256};
            let id = Sha256::digest(path.canonicalize()?.to_string_lossy().as_bytes());
            let guard = File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(std::env::temp_dir().join(format!("harbor-{id:x}.lock")))?;
            guard
                .try_lock()
                .context("Vault in use by another process")?;
            let mut live = File::open(path)?;
            let mut old = Vec::new();
            (&mut live).take(MAX + 1).read_to_end(&mut old)?;
            ensure!(
                old == self.snapshot,
                "Vault changed on disk. Lock and reopen it before editing"
            );
            drop(live);
            crate::store::replace(temp, path)?;
        }
        self.snapshot = bytes;
        self.items = items;
        Ok(())
    }
}

impl Vault {
    pub fn unlock(&mut self, password: &str) -> Result<()> {
        self.lock();
        let data = read_limited(File::open(&self.path)?, MAX)?;
        ensure!(
            data.len() >= 64 && (data.starts_with(MAGIC) || data.starts_with(b"HARBORV2")),
            "Unsupported or incomplete vault"
        );
        let salt = data[8..24].try_into()?;
        let key = derive(password, &salt)?;
        let items = open(&key, &data[..24], &data[24..])?;
        self.state = Some(Unlocked {
            key,
            salt,
            items,
            snapshot: data.to_vec(),
        });
        Ok(())
    }
    pub fn create(&mut self, password: &str) -> Result<()> {
        self.lock();
        let salt = random()?;
        let key = derive(password, &salt)?;
        let mut state = Unlocked {
            salt,
            key,
            items: Items::new(),
            snapshot: vec![],
        };
        state.commit(&self.path, Items::new())?;
        self.state = Some(state);
        Ok(())
    }
    pub(super) fn change_master(&mut self, current: &str, replacement: &str) -> Result<()> {
        let state = self.state.as_ref().context("Vault locked")?;
        ensure!(state.snapshot.len() >= 24, "Demo vault");
        // Authenticate the last committed snapshot again before allowing a change.
        // Protected items remain opaque, with their original per-item passwords.
        let items: Items = open(
            &derive(current, &state.salt)?,
            &state.snapshot[..24],
            &state.snapshot[24..],
        )?;
        ensure!(current != replacement, "Choose a different master password");
        let salt = random()?;
        let mut next = Unlocked {
            key: derive(replacement, &salt)?,
            salt,
            items: Items::new(),
            snapshot: state.snapshot.clone(),
        };
        // commit also checks for changes on disk under the existing file lock.
        // Keep the live state usable with the old password if replacement fails.
        next.commit(&self.path, items)?;
        self.state = Some(next);
        Ok(())
    }
    pub fn save(
        &mut self,
        alias: &str,
        mut c: Credential,
        old: Option<&str>,
        password: &str,
    ) -> Result<()> {
        ensure!(
            !alias.trim().is_empty()
                && alias.trim() == alias
                && !alias.chars().any(char::is_control),
            "Enter a nonempty alias without surrounding spaces"
        );
        ensure!(
            !c.username.chars().any(char::is_control) && !c.password.contains(['\r', '\n', '\0']),
            "Username and password must each fit one line"
        );
        ensure!(
            !c.password.is_empty()
                || !c.private_key.trim().is_empty()
                || !c.public_key.trim().is_empty()
                || !c.other_key.trim().is_empty(),
            "Enter a password or key"
        );
        if let Some(t) = &mut c.target {
            let s3 = t.protocol == Kind::AwsS3.vault_name();
            // A plugin can have sessions without an address or port.
            let plugin = t.protocol == Kind::Plugin.vault_name();
            ensure!(
                (s3 || plugin || (!t.server.trim().is_empty() && t.port > 0))
                    && !t.server.chars().any(char::is_control),
                "Enter a server and port"
            );
            if s3 {
                if let Some(endpoint) = t.identity.strip_prefix(S3_ENDPOINT) {
                    t.identity = s3_target_identity(endpoint)?;
                }
                ensure!(t.identity != super::INVALID_S3, "Enter a valid S3 endpoint");
            }
        }
        if let Some(previous) = old {
            self.get(alias, previous)?;
        }
        let state = self.state.as_mut().context("Vault locked")?;
        ensure!(
            old.is_some() || !state.items.contains_key(alias),
            "Alias already exists"
        );
        let item = if password.is_empty() {
            Item::Standard(c)
        } else {
            let salt = random()?;
            let blob = seal(&derive(password, &salt)?, alias.as_bytes(), &c)?;
            Item::Protected {
                salt,
                blob,
                target: c.target.clone(),
            }
        };
        let mut items = state.items.clone();
        items.insert(alias.to_owned(), item);
        state.commit(&self.path, items)
    }
    pub(super) fn remove(&mut self, alias: &str, password: &str) -> Result<()> {
        self.get(alias, password)?;
        let state = self.state.as_mut().context("Vault locked")?;
        let mut items = state.items.clone();
        items.remove(alias);
        state.commit(&self.path, items)
    }
}
