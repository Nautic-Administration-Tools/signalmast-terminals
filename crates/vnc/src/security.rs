//! RFB handshake: version, the choice of a security type, and the sign-in.
use super::{
    decode::{bytes, text, u16, u32, u8},
    secure::{self, Input, Output, With},
};
use crate::trust::{self, Identity};
use anyhow::{bail, ensure, Context, Result};
use des::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use std::{
    fmt,
    io::{self, Read, Write},
    path::Path,
};
use zeroize::Zeroizing;

const NONE: u32 = 1;
const VNC: u32 = 2;
const RSA: u32 = 5;
const RSA_LOGIN: u32 = 6;
const TLS: u32 = 18;
const VENCRYPT: u32 = 19;
const APPLE: u32 = 30;
const RSA_256: u32 = 129;
const RSA_LOGIN_256: u32 = 130;
const PLAIN: u32 = 256;
const TLS_NONE: u32 = 257;
const TLS_VNC: u32 = 258;
const TLS_PLAIN: u32 = 259;
const X509_NONE: u32 = 260;
const X509_VNC: u32 = 261;
const X509_PLAIN: u32 = 262;

/// The user must sign in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Need {
    /// The server wants a user name too.
    pub user: bool,
    /// Classic VNC authentication ignores the rest of a longer password.
    pub eight: bool,
    /// Explains why the last sign-in failed.
    pub reason: String,
}
impl fmt::Display for Need {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.reason)
    }
}
impl std::error::Error for Need {}

/// VeNCrypt hides its own list of types. When the plain list was better, connect again.
#[derive(Debug)]
pub struct WithoutVencrypt;
impl fmt::Display for WithoutVencrypt {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("The server offers a better sign-in without VeNCrypt")
    }
}
impl std::error::Error for WithoutVencrypt {}

/// What the connection protects, with an explanation for the user.
#[derive(Clone, Debug, PartialEq)]
pub enum Safety {
    Encrypted(String),
    Login(String),
    Open(String),
}

pub struct Login<'a> {
    pub host: &'a str,
    pub user: &'a str,
    pub password: &'a str,
    /// Service name in the list of trusted servers.
    pub key: &'a str,
    pub known: &'a Path,
    /// A server on this computer, or the end of an SSH tunnel.
    pub local: bool,
    pub vencrypt: bool,
}

pub struct Init<'a> {
    pub w: u16,
    pub h: u16,
    pub name: String,
    pub safety: Safety,
    pub input: Input<'a>,
    pub output: Output<'a>,
}

/// Best first: encryption, then sign-ins that protect the password, then the others.
/// A user name in the session says that the user has an account on the server.
fn order(user: bool) -> Vec<u32> {
    let pair = |a, b| if user { [a, b] } else { [b, a] };
    let mut order = vec![X509_NONE];
    order.extend(pair(X509_PLAIN, X509_VNC));
    order.extend([RSA_256, RSA, NONE, RSA_LOGIN_256, RSA_LOGIN]);
    order.extend(pair(APPLE, VNC));
    order.push(PLAIN);
    // These use anonymous keys. They work only if the server sends a certificate anyway.
    order.extend([TLS_NONE]);
    order.extend(pair(TLS_PLAIN, TLS_VNC));
    order.push(TLS);
    order
}
fn best(offered: &[u32], user: bool) -> Option<(usize, u32)> {
    order(user)
        .into_iter()
        .enumerate()
        .find(|(_, n)| offered.contains(n))
}
fn anonymous(kind: u32) -> bool {
    matches!(kind, TLS | TLS_NONE..=TLS_PLAIN)
}

pub fn handshake<'a>(
    mut r: Input<'a>,
    mut w: Output<'a>,
    login: &Login,
    waiting: impl Fn() -> io::Result<()>,
) -> Result<Init<'a>> {
    let mut banner = [0; 12];
    r.read_exact(&mut banner)?;
    let number = |part: &[u8]| std::str::from_utf8(part).ok()?.parse::<u16>().ok();
    let version = (banner.starts_with(b"RFB ") && banner[7] == b'.' && banner[11] == b'\n')
        .then(|| number(&banner[4..7]).zip(number(&banner[8..11])))
        .flatten()
        .context("This port does not belong to a VNC server. Check the port.")?;
    let minor = match version {
        (0, _) => bail!("This is a VNC repeater. Connect to the VNC server itself."),
        (3, ..=6) | (..=2, _) => 3,
        (3, 7) => 7,
        // Apple reports 3.889 and RealVNC 4 or 5. They accept 3.8.
        _ => 8,
    };
    w.write_all(format!("RFB 003.00{minor}\n").as_bytes())?;

    let user = !login.user.is_empty();
    let mut offered = vec![];
    let mut kind = if minor == 3 {
        match u32(&mut r)? {
            0 => bail!("{}", refusal(&mut r)),
            n @ (NONE | VNC) => {
                check_open(n, login, &[n])?;
                n
            }
            n => bail!("{}", unsupported(&[n])),
        }
    } else {
        offered = types(&mut r)?;
        if login.vencrypt && offered.contains(&VENCRYPT) {
            VENCRYPT
        } else {
            let kind = best(&offered, user)
                .with_context(|| unsupported(&offered))?
                .1;
            check_open(kind, login, &offered)?;
            if matches!(kind, VNC | APPLE) {
                login.need(kind)?;
            }
            kind
        }
    };
    if minor != 3 {
        w.write_all(&[kind as u8])?;
    }
    if kind == VENCRYPT {
        kind = vencrypt(&mut r, &mut w, login, user, &mut offered)?;
    }

    let mut safety = None;
    if anonymous(kind) || (X509_NONE..=X509_PLAIN).contains(&kind) {
        let (conn, identity) = trust::tls(&mut *r, &mut *w, login.host).map_err(|e| {
            if anonymous(kind) && no_certificate(&e) {
                anyhow::anyhow!("{}", unsupported(&offered))
            } else {
                e.context("Could not start encryption")
            }
        })?;
        let version = match conn.protocol_version() {
            Some(rustls::ProtocolVersion::TLSv1_3) => "TLS 1.3",
            _ => "TLS 1.2",
        };
        trust::check(login.known, login.key, &identity)?;
        safety = Some(Safety::Encrypted(match identity {
            Identity::Authority => {
                format!("{version}. A public authority vouches for the certificate.")
            }
            _ => format!("{version}. You chose to trust this certificate."),
        }));
        (r, w) = secure::tls(conn, r, w);
        if kind == TLS {
            // The real sign-in type follows inside the tunnel.
            let inner = types(&mut r)?;
            kind = [NONE, VNC]
                .into_iter()
                .find(|n| inner.contains(n))
                .with_context(|| unsupported(&inner))?;
            w.write_all(&[kind as u8])?;
        }
    }

    match kind {
        RSA | RSA_256 | RSA_LOGIN | RSA_LOGIN_256 => {
            let large = matches!(kind, RSA_256 | RSA_LOGIN_256);
            let server = secure::rsa_server(&mut r)?;
            let short: Vec<_> = <sha1::Sha1 as sha1::Digest>::digest(&server.blob)[..8]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let whole = matches!(kind, RSA | RSA_256);
            // Nothing protects the list of types. A different name makes the weaker one a change.
            let name = if whole {
                "RSA key"
            } else {
                "RSA key for the sign-in only,"
            };
            let identity = Identity::Unknown {
                fingerprint: trust::fingerprint(name, &server.blob),
                why: format!(
                    "The server identifies itself with its own key. VNC programs show this key as {}.",
                    short.join("-")
                ),
            };
            trust::check(login.known, login.key, &identity)?;
            let (reader, writer) = secure::rsa_exchange(&mut r, &mut w, &server, large)?;
            let (mut reader, mut writer) = (With(r, reader), With(w, writer));
            let user = match u8(&mut reader)? {
                1 => true,
                2 => false,
                n => bail!("The server asks for the unknown sign-in {n}"),
            };
            login.ask(user, false)?;
            let mut answer = Zeroizing::new(vec![]);
            for text in [if user { login.user } else { "" }, login.password] {
                let len = u8::try_from(text.len());
                answer.push(len.context("The user name or password is longer than 255 bytes")?);
                answer.extend(text.as_bytes());
            }
            writer.write_all(&answer)?;
            let bits = if large { 256 } else { 128 };
            if whole {
                safety = Some(Safety::Encrypted(format!(
                    "RSA with AES-{bits}. You chose to trust the key of this server."
                )));
                (r, w) = (Box::new(io::BufReader::new(reader)), Box::new(writer));
            } else {
                safety = Some(Safety::Login(format!(
                    "RSA with AES-{bits} protected the sign-in. The screen, keys and clipboard are not encrypted."
                )));
                (r, w) = (reader.0, writer.0);
            }
        }
        APPLE => {
            secure::apple(&mut r, &mut w, login.user, login.password)?;
            safety = Some(Safety::Login(
                "Only the sign-in was encrypted. The screen, keys and clipboard are not encrypted."
                    .into(),
            ));
        }
        VNC | TLS_VNC | X509_VNC => {
            login.need(kind)?;
            let mut challenge = [0; 16];
            r.read_exact(&mut challenge)?;
            w.write_all(&response(login.password, challenge))?;
        }
        PLAIN | TLS_PLAIN | X509_PLAIN => {
            login.need(kind)?;
            let mut answer = Zeroizing::new(vec![]);
            for text in [login.user, login.password] {
                ensure!(text.len() <= 1024, "The user name or password is too long");
                answer.extend((text.len() as u32).to_be_bytes());
            }
            answer.extend(login.user.as_bytes());
            answer.extend(login.password.as_bytes());
            w.write_all(&answer)?;
        }
        _ => {}
    }
    waiting()?;
    let signed = !matches!(kind, NONE | TLS_NONE | X509_NONE);
    if signed || minor == 8 {
        result(&mut r, minor, kind, signed)?;
    }
    // Share the desktop with viewers that are already connected.
    w.write_all(&[1])?;
    let (width, height) = (u16(&mut r)?, u16(&mut r)?);
    r.read_exact(&mut [0; 16])?;
    let len = u32(&mut r)? as usize;
    let name = text(&bytes(&mut r, len, 1 << 20)?);
    let safety = safety.unwrap_or_else(|| {
        let mut why = String::from("VNC sends the screen, keys and clipboard in the clear. Use an SSH tunnel on untrusted networks.");
        if offered.iter().any(|n| anonymous(*n)) {
            why += " The server also offers TLS without a certificate, which Signalmast cannot use. Give the server a certificate to get encryption.";
        }
        Safety::Open(why)
    });
    Ok(Init {
        w: width,
        h: height,
        name,
        safety,
        input: r,
        output: w,
    })
}

fn types(r: &mut impl Read) -> Result<Vec<u32>> {
    let count = u8(r)? as usize;
    if count == 0 {
        bail!("{}", refusal(r));
    }
    Ok(bytes(r, count, 255)?.into_iter().map(u32::from).collect())
}

/// Agree on version 0.2 and choose one of its types.
fn vencrypt(
    r: &mut impl Read,
    w: &mut impl Write,
    login: &Login,
    user: bool,
    offered: &mut Vec<u32>,
) -> Result<u32> {
    let version = (u8(r)?, u8(r)?);
    ensure!(
        version >= (0, 2),
        "The server uses the outdated VeNCrypt {}.{}. Update the server.",
        version.0,
        version.1
    );
    w.write_all(&[0, 2])?;
    ensure!(u8(r)? == 0, "The server refused VeNCrypt 0.2");
    let count = u8(r)? as usize;
    let inner = (0..count).map(|_| u32(r)).collect::<Result<Vec<_>>>()?;
    let outer: Vec<_> = offered.iter().copied().filter(|n| *n != VENCRYPT).collect();
    let choice = best(&inner, user);
    if let Some((rank, _)) = best(&outer, user) {
        if choice.is_none_or(|(c, _)| rank < c) {
            return Err(WithoutVencrypt.into());
        }
    }
    offered.extend(&inner);
    let kind = choice.with_context(|| unsupported(offered))?.1;
    check_open(kind, login, offered)?;
    // With TLS, the certificate comes first.
    if matches!(kind, VNC | APPLE | PLAIN) {
        login.need(kind)?;
    }
    w.write_all(&kind.to_be_bytes())?;
    if kind > PLAIN {
        ensure!(
            u8(r)? == 1,
            "The server could not start TLS. Check its certificate and key files."
        );
    }
    Ok(kind)
}

/// Ask before a password crosses the network without encryption, and warn when a server
/// that used encryption no longer does.
fn check_open(kind: u32, login: &Login, offered: &[u32]) -> Result<()> {
    let why = match kind {
        NONE => "The server asks for no password now.",
        VNC => "The VNC password is only weakly protected and others on the network can see the screen and what you type.",
        PLAIN => "Others on the network can read your user name and password, see the screen and what you type.",
        APPLE => "The password is encrypted, but nothing proves who the server is, and others on the network can see the screen and what you type.",
        // These types know their own server key.
        _ => return Ok(()),
    };
    let mut why = format!("{why} An SSH tunnel protects the connection.");
    if offered.iter().any(|n| anonymous(*n)) {
        why += " The server could encrypt it if it had a certificate.";
    }
    match trust::check(login.known, login.key, &Identity::Open { why }) {
        // Without a password, or on this computer, there is nothing to protect the first time.
        // A server that used encryption before still asks: another user of this computer can take
        // over its port.
        Err(e)
            if (kind == NONE || login.local)
                && e.downcast_ref::<trust::Question>()
                    .is_some_and(|q| !q.changed) =>
        {
            Ok(())
        }
        other => other,
    }
}

impl Login<'_> {
    fn need(&self, kind: u32) -> Result<()> {
        self.ask(
            matches!(kind, APPLE | PLAIN | TLS_PLAIN | X509_PLAIN),
            matches!(kind, VNC | TLS_VNC | X509_VNC),
        )
    }
    fn ask(&self, user: bool, eight: bool) -> Result<()> {
        if self.password.is_empty() || user && self.user.is_empty() {
            return Err(Need {
                user,
                eight,
                reason: String::new(),
            }
            .into());
        }
        Ok(())
    }
}

/// Servers end a handshake without a common method with an alert, a plain message or silence.
fn no_certificate(e: &anyhow::Error) -> bool {
    e.downcast_ref::<io::Error>()
        .is_some_and(|e| closed(e.kind()) || e.get_ref().is_some_and(|e| e.is::<rustls::Error>()))
}
fn closed(e: io::ErrorKind) -> bool {
    matches!(
        e,
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
    )
}

fn result(r: &mut impl Read, minor: u8, kind: u32, signed: bool) -> Result<()> {
    let user = matches!(
        kind,
        APPLE | PLAIN | TLS_PLAIN | X509_PLAIN | RSA | RSA_256 | RSA_LOGIN | RSA_LOGIN_256
    );
    let again = |reason: String| {
        Err(Need {
            user,
            eight: matches!(kind, VNC | TLS_VNC | X509_VNC),
            reason,
        }
        .into())
    };
    let result = match u32(r) {
        Err(e)
            if signed
                && e.downcast_ref::<io::Error>()
                    .is_some_and(|e| closed(e.kind())) =>
        {
            return again("The server closed the connection. The password may be wrong.".into())
        }
        other => other?,
    };
    if result == 0 {
        return Ok(());
    }
    let reason = if minor == 8 { reason(r) } else { None };
    if signed && result != 2 {
        return again(match reason {
            Some(reason) => format!("The server refused the password: {reason}"),
            None => "The password is wrong. Try again.".into(),
        });
    }
    bail!(
        "The server refused the connection: {}",
        reason.unwrap_or_else(|| "too many attempts. Wait and try again.".into())
    )
}

fn reason(r: &mut impl Read) -> Option<String> {
    let len = u32(r).ok()? as usize;
    let reason = text(&bytes(r, len, 4096).ok()?);
    (!reason.is_empty()).then_some(reason)
}

fn refusal(r: &mut impl Read) -> String {
    match reason(r) {
        Some(reason) => format!("The server refused the connection: {reason}"),
        None => "The server refused the connection. Check its access settings.".into(),
    }
}

fn unsupported(offered: &[u32]) -> String {
    let names: Vec<_> = offered
        .iter()
        .map(|n| {
            let name = match n {
                5 | 6 | 13 | 129 | 130 | 133 => "RealVNC RSA",
                16 => "Tight",
                17 | 113 => "UltraVNC MS-Logon",
                18 => "TLS",
                19 => "VeNCrypt",
                20 | 263 | 264 => "SASL",
                21 => "MD5",
                22 => "XVP",
                30 | 33 | 35 | 36 => "Apple account",
                257 => "TLSNone",
                258 => "TLSVnc",
                259 => "TLSPlain",
                n => return format!("type {n}"),
            };
            format!("{name} ({n})")
        })
        .collect();
    let has = |list: &[u32]| offered.iter().any(|n| list.contains(n));
    if offered.iter().any(|n| anonymous(*n)) {
        return format!(
            "The server only offers encryption without a certificate, so nothing would prove who the server is: {}. Signalmast does not support this. Give the server a certificate. For TigerVNC, start it with \"-SecurityTypes X509Vnc -X509Cert cert.pem -X509Key key.pem\", or choose RA2_256. You can also allow VncAuth and connect through an SSH tunnel.",
            names.join(", ")
        );
    }
    let hint = if has(&[33, 35, 36]) {
        "On the Mac, open Sharing settings, then the options of Screen Sharing or Remote Management. Turn on \"VNC viewers may control screen with password\"."
    } else if has(&[17, 113]) {
        "In the UltraVNC server settings, turn off \"Require MS Logon\" and set a VNC password."
    } else if has(&[13, 133]) {
        "In the RealVNC server settings, choose VNC password authentication."
    } else {
        "Turn on VNC password authentication (VncAuth) on the server, and use an SSH tunnel on untrusted networks."
    };
    format!(
        "The server only offers sign-in methods that Signalmast does not support: {}. {hint}",
        names.join(", ")
    )
}

/// VNC authentication: DES with the bits of every key byte reversed.
pub fn response(password: &str, challenge: [u8; 16]) -> [u8; 16] {
    let mut key = Zeroizing::new([0; 8]);
    if password.chars().all(|c| (c as u32) < 256) {
        for (k, c) in key.iter_mut().zip(password.chars()) {
            *k = (c as u8).reverse_bits();
        }
    } else {
        for (k, b) in key.iter_mut().zip(password.bytes()) {
            *k = b.reverse_bits();
        }
    }
    let cipher = des::Des::new(GenericArray::from_slice(&*key));
    let mut out = challenge;
    for block in out.chunks_exact_mut(8) {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    out
}
