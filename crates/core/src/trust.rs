//! Servers this device trusts: certificates and keys that no authority vouches for.
//! The list lives in `known_servers.json` beside the program, outside the shared catalog.
use anyhow::{anyhow, bail, Context, Result};
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        WebPkiServerVerifier,
    },
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt,
    io::{self, Read, Write},
    path::Path,
    sync::{Arc, Mutex},
};

const AUTHORITY: &str = "authority";
const OPEN: &str = "unencrypted";
const MAX_FILE: u64 = 4 << 20;

/// How a server proved who it is.
#[derive(Clone, Debug, PartialEq)]
pub enum Identity {
    /// A public authority signed the certificate for this host name.
    Authority,
    /// Nobody vouches for this certificate or key. `why` explains that to the user.
    Unknown { fingerprint: String, why: String },
    /// The connection does not protect passwords.
    Open { why: String },
}
impl Identity {
    fn value(&self) -> &str {
        match self {
            Self::Authority => AUTHORITY,
            Self::Unknown { fingerprint, .. } => fingerprint,
            Self::Open { .. } => OPEN,
        }
    }
}

/// The user must decide before the connection may continue.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    key: String,
    value: String,
    pub title: String,
    pub text: String,
    /// What the server shows now, for comparison with the server itself.
    pub fingerprint: Option<String>,
    /// What this device knew before.
    pub before: Option<String>,
    /// The server is not the one this device knew. This can be an attack.
    pub changed: bool,
}
impl fmt::Display for Question {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}. {}", self.title, self.text)
    }
}
impl std::error::Error for Question {}
impl Question {
    pub fn accept(&self, file: &Path) -> Result<()> {
        store(file, &self.key, &self.value)
    }
}

fn read(file: &Path) -> Result<BTreeMap<String, String>> {
    let known = match crate::store::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e).context(advice(file)),
    };
    // An unreadable list must not make a changed certificate look like a new one.
    serde_json::from_reader(known.take(MAX_FILE)).with_context(|| advice(file))
}
fn advice(file: &Path) -> String {
    format!(
        "Could not read the list of trusted servers. Restore or delete {}",
        file.display()
    )
}
fn store(file: &Path, key: &str, value: &str) -> Result<()> {
    let _guard = crate::store::guard(file)?;
    let mut known = read(file)?;
    known.insert(key.into(), value.into());
    crate::store::atomic(file, &serde_json::to_vec_pretty(&known)?)
        .with_context(|| format!("Could not save {}", file.display()))
}

/// Compare a server with what this device knows. The error is a [`Question`] when the user
/// must decide. `key` names the service, such as `vnc host:5900`.
pub fn check(file: &Path, key: &str, seen: &Identity) -> Result<()> {
    let known = read(file)?.remove(key);
    let known = known.as_deref();
    if known == Some(seen.value()) {
        return Ok(());
    }
    let host = key.split_once(' ').map_or(key, |(_, host)| host);
    let changed = known.is_some_and(|k| k != OPEN);
    let (title, text, fingerprint) = match seen {
        Identity::Authority => {
            // Later connections must not fall back to an unknown certificate in silence.
            return store(file, key, AUTHORITY);
        }
        Identity::Unknown { fingerprint, .. } if changed => (
            format!("The identity of {host} has changed"),
            "Someone may be intercepting this connection. It is also possible that the server was reinstalled, or that this address now leads to another computer. Ask the administrator before you continue.".into(),
            Some(fingerprint.clone()),
        ),
        Identity::Unknown { fingerprint, why } => (
            format!("Do you trust {host}?"),
            format!("{why} Compare the fingerprint with the one on the server."),
            Some(fingerprint.clone()),
        ),
        Identity::Open { why } if changed => (
            format!("{host} no longer offers encryption"),
            format!("Earlier connections were encrypted. Someone may be intercepting this connection, or the server settings changed. {why}"),
            None,
        ),
        Identity::Open { why } => (
            format!("The connection to {host} is not encrypted"),
            why.clone(),
            None,
        ),
    };
    let before = known.filter(|_| changed).map(|k| match k {
        AUTHORITY => "A certificate from a public authority".to_owned(),
        k => k.to_owned(),
    });
    Err(Question {
        key: key.into(),
        value: seen.value().into(),
        title,
        text,
        fingerprint,
        before,
        changed,
    }
    .into())
}

/// `SHA256:AB:CD:...`, the form that OpenSSL and most servers show.
pub fn fingerprint(kind: &str, data: &[u8]) -> String {
    let hex: Vec<_> = Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    format!("{kind} SHA-256 {}", hex.join(":"))
}

/// Records what the web authorities say, and leaves the decision to [`check`].
/// The signature that proves possession of the certificate's key is always verified.
#[derive(Debug)]
struct Verifier {
    web: Arc<WebPkiServerVerifier>,
    seen: Arc<Mutex<Option<Identity>>>,
}
impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let seen = match self.web.verify_server_cert(cert, chain, name, ocsp, now) {
            Ok(_) => Identity::Authority,
            Err(e) => Identity::Unknown {
                fingerprint: fingerprint("Certificate", cert),
                why: reason(&e).into(),
            },
        };
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(seen);
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.web.verify_tls12_signature(message, cert, dss)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.web.verify_tls13_signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.web.supported_verify_schemes()
    }
}
fn reason(e: &rustls::Error) -> &'static str {
    match e {
        rustls::Error::InvalidCertificate(e) => match e {
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
                "The certificate has expired."
            }
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
                "The certificate is not valid yet. Check the clock of this computer."
            }
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                "The certificate belongs to another host name."
            }
            CertificateError::Revoked => "The certificate was revoked.",
            _ => "No public authority signed the certificate.",
        },
        _ => "The certificate could not be verified.",
    }
}

struct Duplex<'a>(&'a mut dyn Read, &'a mut dyn Write);
impl Read for Duplex<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}
impl Write for Duplex<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.1.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.1.flush()
    }
}

/// TLS handshake with any certificate. The caller must pass the identity to [`check`]
/// before it sends or shows anything.
pub fn tls(
    r: &mut dyn Read,
    w: &mut dyn Write,
    host: &str,
) -> Result<(ClientConnection, Identity)> {
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| anyhow!("{host} is not a valid host name for TLS"))?;
    let roots = Arc::new(rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    });
    // Ring is the only provider this build includes.
    #[allow(deprecated)]
    let provider: Arc<CryptoProvider> = Arc::new(rustls::crypto::ring::default_provider());
    let seen = Arc::new(Mutex::new(None));
    let verifier = Verifier {
        web: WebPkiServerVerifier::builder_with_provider(roots, provider.clone()).build()?,
        seen: seen.clone(),
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let mut conn = ClientConnection::new(Arc::new(config), name)?;
    while conn.is_handshaking() {
        conn.complete_io(&mut Duplex(r, w))?;
    }
    let seen = seen.lock().unwrap_or_else(|e| e.into_inner()).take();
    match seen {
        Some(seen) => Ok((conn, seen)),
        None => bail!("The server sent no certificate"),
    }
}

/// Public certificate authorities and those that this computer trusts, such as the one of a
/// company.
pub fn system() -> std::sync::Arc<rustls::ClientConfig> {
    static CONFIG: std::sync::OnceLock<std::sync::Arc<rustls::ClientConfig>> =
        std::sync::OnceLock::new();
    let make = || {
        let mut roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        #[allow(deprecated)]
        let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("known protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        std::sync::Arc::new(config)
    };
    CONFIG.get_or_init(make).clone()
}
#[cfg(test)]
mod tests {
    use super::*;

    fn unknown(name: &str) -> Identity {
        Identity::Unknown {
            fingerprint: fingerprint("Certificate", name.as_bytes()),
            why: String::new(),
        }
    }
    fn open() -> Identity {
        Identity::Open { why: String::new() }
    }
    fn ask(file: &Path, seen: &Identity) -> Question {
        check(file, "vnc desk:5900", seen)
            .unwrap_err()
            .downcast()
            .unwrap()
    }

    #[test]
    fn trust_asks_once_and_warns_when_the_server_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = &dir.path().join("known_servers.json");
        let first = ask(file, &unknown("a"));
        assert!(!first.changed && first.before.is_none());
        first.accept(file).unwrap();
        check(file, "vnc desk:5900", &unknown("a")).unwrap();
        // The same certificate on another port is another service.
        assert!(check(file, "vnc desk:5901", &unknown("a")).is_err());

        let other = ask(file, &unknown("b"));
        assert!(other.changed && other.title.contains("changed"));
        assert_eq!(other.before, first.fingerprint);
        let open = ask(file, &open());
        assert!(open.changed && open.title.contains("no longer"));
        // Nothing was accepted, so the first certificate is still the known one.
        check(file, "vnc desk:5900", &unknown("a")).unwrap();
        other.accept(file).unwrap();
        check(file, "vnc desk:5900", &unknown("b")).unwrap();
    }

    #[test]
    fn trust_notices_the_loss_of_a_public_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let file = &dir.path().join("known_servers.json");
        let first = ask(file, &open());
        assert!(!first.changed);
        first.accept(file).unwrap();
        check(file, "vnc desk:5900", &open()).unwrap();
        // Encryption is better than before: an unknown certificate is a normal question.
        assert!(!ask(file, &unknown("a")).changed);
        check(file, "vnc desk:5900", &Identity::Authority).unwrap();
        assert!(ask(file, &unknown("a")).changed);
        assert!(ask(file, &open()).changed);
    }

    #[test]
    fn trust_keeps_every_answer_that_is_given_at_the_same_time() {
        let dir = tempfile::tempdir().unwrap();
        let file = &dir.path().join("known_servers.json");
        std::thread::scope(|s| {
            for n in 0..4 {
                s.spawn(move || {
                    for i in 0..5 {
                        let key = format!("vnc desk{n}:{i}");
                        check(file, &key, &Identity::Authority).unwrap();
                        check(file, &key, &Identity::Authority).unwrap();
                    }
                });
            }
        });
        assert_eq!(read(file).unwrap().len(), 20);
    }

    #[test]
    fn trust_does_not_treat_a_damaged_list_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = &dir.path().join("known_servers.json");
        std::fs::write(file, "{broken").unwrap();
        let e = check(file, "vnc desk:5900", &unknown("a")).unwrap_err();
        assert!(e.downcast_ref::<Question>().is_none());
        assert!(e.to_string().contains("known_servers.json"));
        assert_eq!(std::fs::read(file).unwrap(), b"{broken");
    }
}
