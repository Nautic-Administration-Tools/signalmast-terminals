//! Where the S3 client finds its proxy, region and keys.
use super::MIB;
use crate::{
    protocol::Profile,
    remote::{Ask, Login},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::{collections::HashMap, fs, io::Read, path::PathBuf};
use zeroize::Zeroizing;

/// The proxy for HTTPS and the hosts that must not use it.
#[derive(Default)]
pub(super) struct Proxy {
    pub(super) server: Option<ureq::Proxy>,
    pub(super) direct: Vec<String>,
}
/// Read HTTPS_PROXY, ALL_PROXY and NO_PROXY like other programs do.
pub(super) fn proxy(env: &dyn Fn(&str) -> Option<String>) -> Result<Proxy> {
    let either = |name: &str| env(name).or_else(|| env(&name.to_ascii_lowercase()));
    let Some(text) = either("HTTPS_PROXY").or_else(|| either("ALL_PROXY")) else {
        return Ok(Proxy::default());
    };
    let text = Zeroizing::new(text.trim().to_string());
    let full = if text.contains("://") {
        text.clone()
    } else {
        Zeroizing::new(format!("http://{}", text.as_str()))
    };
    // The address can hold a password, so no message repeats it.
    let url = url::Url::parse(&full).context("HTTPS_PROXY is not a valid address")?;
    ensure!(
        url.scheme() == "http",
        "Signalmast reaches S3 through http:// proxies only. HTTPS_PROXY names another kind"
    );
    let host = url.host_str().context("HTTPS_PROXY names no host")?;
    ensure!(
        !host.starts_with('['),
        "Use a host name or IPv4 address in HTTPS_PROXY"
    );
    let mut address = Zeroizing::new(String::from("http://"));
    if !url.username().is_empty() {
        let password = url.password().unwrap_or_default();
        for (part, end) in [(url.username(), ":"), (password, "@")] {
            let part = Zeroizing::new(decode(part));
            address.push_str(&part);
            address.push_str(end);
        }
    }
    // An address without a port means 80 for ureq and for the URL standard.
    address.push_str(&format!("{host}:{}", url.port().unwrap_or(80)));
    let server = ureq::Proxy::new(address.as_str())
        .map_err(|_| anyhow!("HTTPS_PROXY is not a valid address"))?;
    let direct = either("NO_PROXY")
        .unwrap_or_default()
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    Ok(Proxy {
        server: Some(server),
        direct,
    })
}
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        let code = text
            .get(i + 1..i + 3)
            .filter(|_| bytes[i] == b'%')
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(code.unwrap_or(bytes[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}
/// `*`, a host name with its subdomains, or an address. A port limits the entry to that port.
pub(super) fn bypassed(list: &[String], url: &url::Url) -> bool {
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let port = url.port_or_known_default();
    list.iter().any(|entry| {
        let (name, only) = match entry.rsplit_once(':') {
            Some((name, p)) if !name.contains(':') || name.ends_with(']') => {
                (name, p.parse::<u16>().ok())
            }
            _ => (entry.as_str(), None),
        };
        let name = name.trim_start_matches("*.").trim_start_matches('.');
        let suffix = host.strip_suffix(name).unwrap_or("-");
        name == "*"
            || !name.is_empty()
                && (suffix.is_empty() || suffix.ends_with('.'))
                && only.is_none_or(|p| Some(p) == port)
    })
}

pub(super) struct Credentials {
    pub(super) access: String,
    pub(super) secret: Zeroizing<String>,
    pub(super) token: Option<Zeroizing<String>>,
    pub(super) region: String,
}

type Section = HashMap<String, Zeroizing<String>>;

/// Read one section of an AWS INI file. Indented sub-settings are ignored.
fn ini_section(text: &str, wanted: &[String]) -> Option<Section> {
    let mut inside = false;
    let mut found = None;
    for line in text.lines() {
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.split_once(']')) {
            let name = name.0.split_whitespace().collect::<Vec<_>>().join(" ");
            inside = wanted.contains(&name);
            if inside {
                found.get_or_insert_with(Section::new);
            }
        } else if inside && !line.starts_with(['#', ';']) {
            if let (Some((key, value)), Some(section)) = (line.split_once('='), &mut found) {
                section.insert(
                    key.trim().to_ascii_lowercase(),
                    Zeroizing::new(value.trim().to_string()),
                );
            }
        }
    }
    found
}

fn aws_file(env: &dyn Fn(&str) -> Option<String>, variable: &str, name: &str) -> Zeroizing<String> {
    let path = env(variable).map(PathBuf::from).or_else(|| {
        let home = env(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
        Some(PathBuf::from(home).join(".aws").join(name))
    });
    let mut text = Zeroizing::new(String::new());
    if let Some(Ok(file)) = path.map(fs::File::open) {
        // A missing or unreadable file simply provides nothing.
        let _ = file.take(MIB).read_to_string(&mut text);
    }
    text
}

/// Vault, then environment, then the AWS files, then ask.
pub(super) fn credentials(
    p: &Profile,
    login: &Login,
    env: &dyn Fn(&str) -> Option<String>,
    ask: &dyn Ask,
) -> Result<Credentials> {
    let profile = Some(p.user.trim().to_string())
        .filter(|u| !u.is_empty() && p.login.is_empty())
        .or_else(|| env("AWS_PROFILE"))
        .unwrap_or_else(|| "default".into());
    let config = ini_section(
        &aws_file(env, "AWS_CONFIG_FILE", "config"),
        &if profile == "default" {
            vec!["default".into(), "profile default".into()]
        } else {
            vec![format!("profile {profile}")]
        },
    )
    .unwrap_or_default();
    let region = Some(p.s3_region.trim().to_string())
        .filter(|r| !r.is_empty())
        .or_else(|| env("AWS_REGION"))
        .or_else(|| env("AWS_DEFAULT_REGION"))
        .or_else(|| config.get("region").map(|r| r.to_string()))
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| "us-east-1".into());
    let done = |access: String, secret: Zeroizing<String>, token: Option<Zeroizing<String>>| {
        // Bad characters would otherwise be echoed by HTTP header errors.
        let printable = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic());
        ensure!(
            printable(&access)
                && printable(&secret)
                && token.as_deref().is_none_or(|t| printable(t)),
            "The AWS credentials contain spaces or invalid characters"
        );
        Ok(Credentials {
            access,
            secret,
            token,
            region: region.clone(),
        })
    };
    let (typed, password) = login.get();
    if !p.login.is_empty() {
        ensure!(
            !p.user.is_empty() && !password.is_empty(),
            "The vault entry needs the access key ID as user name and the secret key as password"
        );
        return done(p.user.clone(), password, None);
    }
    // Keys that the user typed and that worked before in this tab.
    if !typed.is_empty() && !password.is_empty() {
        return done(typed, password, None);
    }
    if let (Some(access), Some(secret)) = (env("AWS_ACCESS_KEY_ID"), env("AWS_SECRET_ACCESS_KEY")) {
        let token = env("AWS_SESSION_TOKEN").map(Zeroizing::new);
        return done(access, Zeroizing::new(secret), token);
    }
    let shared = ini_section(
        &aws_file(env, "AWS_SHARED_CREDENTIALS_FILE", "credentials"),
        std::slice::from_ref(&profile),
    )
    .unwrap_or_default();
    for section in [&shared, &config] {
        if let (Some(access), Some(secret)) = (
            section.get("aws_access_key_id"),
            section.get("aws_secret_access_key"),
        ) {
            let token = section.get("aws_session_token").cloned();
            return done(access.to_string(), secret.clone(), token);
        }
    }
    let has = |key: &str| shared.contains_key(key) || config.contains_key(key);
    if has("sso_session") || has("sso_start_url") {
        bail!(
            "AWS profile {profile} uses single sign-on, which Signalmast cannot do itself. Run \
             `aws configure export-credentials --profile {profile} --format env`, set those \
             variables before starting Signalmast, or store an access key in the vault"
        )
    }
    if has("role_arn") || has("credential_process") || has("source_profile") {
        bail!(
            "AWS profile {profile} assumes a role or runs a program, which Signalmast does not do. \
             Run `aws configure export-credentials --profile {profile} --format env`, set those \
             variables before starting Signalmast, or store an access key in the vault"
        )
    }
    let access = ask.ask("AWS access key ID", false)?;
    let secret = ask.ask("AWS secret access key", true)?;
    let (access, secret) = (access.trim(), Zeroizing::new(secret.trim().to_string()));
    login.offer(access, &secret);
    done(access.to_string(), secret, None)
}
