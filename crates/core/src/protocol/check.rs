use super::{Kind, Profile, SHELLS};
use anyhow::{bail, ensure, Context, Result};
use std::{net::Ipv6Addr, path::Path};

pub(super) fn host_name(value: &str) -> Result<&str> {
    let value = value.trim();
    let bare = value
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(value);
    if bare.parse::<Ipv6Addr>().is_ok() {
        return Ok(bare);
    }
    ensure!(
        !value.is_empty()
            && !value.starts_with('-')
            && value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "Enter a hostname or IP address without a port"
    );
    Ok(value)
}

fn check_user(user: &str) -> Result<()> {
    ensure!(
        !user.is_empty()
            && !user.starts_with('-')
            && user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-\\$".contains(&c)),
        "Use only letters, digits and . _ - \\ $ in the username"
    );
    Ok(())
}

// ProxyJump accepts a comma-separated sequence of [user@]host[:port].
fn check_jump(jump: &str) -> Result<()> {
    for hop in jump.split(',') {
        let address = if let Some((user, address)) = hop.split_once('@') {
            check_user(user)?;
            address
        } else {
            hop
        };
        let name = if address.ends_with(']') {
            address
        } else if let Some((name, port)) = address.rsplit_once(':') {
            ensure!(
                port.parse::<u16>().is_ok_and(|n| n > 0),
                "Invalid jump port"
            );
            name
        } else {
            address
        };
        ensure!(
            name.trim() == name && (!name.contains(':') || name.starts_with('[')),
            "Use [IPv6] for jump addresses and omit spaces"
        );
        host_name(name)?;
    }
    Ok(())
}

fn check_plugin(key: &str) -> Result<()> {
    let known = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-_".contains(c);
    let good = |id: &str| (1..=64).contains(&id.len()) && id.chars().all(known);
    ensure!(
        key.split_once('/').is_some_and(|(a, b)| good(a) && good(b)),
        "Choose a type of session that a plugin adds"
    );
    Ok(())
}

fn check_udp_port(value: &str) -> Result<()> {
    let port = |text: &str| {
        let digits = text.bytes().all(|b| b.is_ascii_digit());
        text.parse::<u16>().ok().filter(|n| digits && *n > 0)
    };
    let good = match value.split_once(':') {
        _ if value.is_empty() => true,
        None => port(value).is_some(),
        Some((low, high)) => port(low)
            .zip(port(high))
            .is_some_and(|(low, high)| low <= high),
    };
    ensure!(good, "Enter a port or a range, e.g. 60001 or 60000:60010");
    Ok(())
}

fn check_startup(value: &str) -> Result<()> {
    let value = value.trim();
    // OpenSSH still reads options after the host name.
    ensure!(
        !value.starts_with('-'),
        "The startup command cannot start with a dash"
    );
    ensure!(
        value.len() <= 4096 && !value.chars().any(char::is_control),
        "Enter the startup command on one line"
    );
    Ok(())
}

fn web_url(value: &str) -> Result<()> {
    let address = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .context("Enter an http:// or https:// URL")?;
    let authority = address.split(['/', '?', '#']).next().unwrap_or_default();
    ensure!(
        !authority.is_empty()
            && !authority.contains('@')
            && !value.contains(['\\', '"'])
            && !value.chars().any(|c| c.is_whitespace() || c.is_control()),
        "Enter a web URL without embedded credentials or spaces"
    );
    Ok(())
}

pub(super) fn check_device(device: &str) -> Result<()> {
    if cfg!(windows) {
        ensure!(
            device
                .to_ascii_uppercase()
                .strip_prefix("COM")
                .is_some_and(|s| s.parse::<u16>().is_ok_and(|n| n > 0)),
            "Enter a COM port, e.g. COM3"
        );
    } else {
        ensure!(
            device.starts_with("/dev/") && !device.contains(".."),
            "Enter a device in /dev/"
        );
    }
    Ok(())
}

type Code = (&'static str, &'static str);

/// Data bits, stop bits, parity and flow control with the names used by tio and plink.
pub(super) fn serial_settings(profile: &Profile) -> Result<(u8, u8, Code, Code)> {
    let data = match profile.serial_data_bits {
        0 => 8,
        n @ 5..=8 => n,
        _ => bail!("Select 5 to 8 data bits"),
    };
    let stop = match profile.serial_stop_bits {
        0 | 1 => 1,
        2 => 2,
        _ => bail!("Select one or two stop bits"),
    };
    let parity = match profile.serial_parity.as_str() {
        "" | "none" => ("none", "n"),
        "even" => ("even", "e"),
        "odd" => ("odd", "o"),
        _ => bail!("Unknown serial parity"),
    };
    let flow = match profile.serial_flow.as_str() {
        "" | "none" => ("none", "N"),
        "hard" => ("hard", "R"),
        "soft" => ("soft", "X"),
        _ => bail!("Unknown flow control"),
    };
    Ok((data, stop, parity, flow))
}

/// The setting that a validation message is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Host,
    User,
    Identity,
    Jump,
    Listener,
    Target,
    TargetPort,
    Shell,
    Serial,
    Startup,
    UdpPort,
    Display,
    Gateway,
    Region,
    Endpoint,
}

/// Check every setting that applies to this session type, without touching the disk.
pub fn problems(p: &Profile) -> Vec<(Field, String)> {
    use Kind::*;
    let mut list = Vec::new();
    let mut check = |field, result: Result<()>| {
        if let Err(e) = result {
            list.push((field, e.to_string()))
        }
    };
    let host = p.host.trim();
    let user = p.user.trim();
    let plain = |value: &str, message: &'static str| {
        ensure!(!value.chars().any(char::is_control), message);
        Ok(())
    };
    check(
        Field::Host,
        match p.kind {
            Local => Ok(()),
            Browser => web_url(host),
            File => plain(host, "Invalid folder").and_then(|()| {
                ensure!(
                    Path::new(host).is_absolute(),
                    "Enter the absolute path to a folder"
                );
                Ok(())
            }),
            Serial => plain(host, "Invalid device").and_then(|()| check_device(host)),
            Wsl => plain(host, "Invalid WSL distribution").and_then(|()| {
                ensure!(!host.starts_with('-'), "Invalid WSL distribution");
                Ok(())
            }),
            AwsS3 if host.is_empty() => Ok(()),
            AwsS3 => plain(host, "Invalid S3 location").and_then(|()| {
                let bucket = host.strip_prefix("s3://").unwrap_or(host);
                host_name(bucket.split('/').next().unwrap_or_default())
                    .map(|_| ())
                    .map_err(|_| anyhow::anyhow!("Enter a bucket as s3://bucket/prefix"))
            }),
            Plugin => check_plugin(&p.plugin).and_then(|()| {
                ensure!(host.len() <= 4096, "The address is too long");
                plain(host, "Invalid address")
            }),
            _ => host_name(&p.host).map(|_| ()),
        },
    );
    if !user.is_empty() {
        if p.kind.ssh() || matches!(p.kind, Mosh | Rsh | Wsl | AwsS3) {
            check(Field::User, check_user(user));
        } else {
            check(Field::User, plain(user, "Invalid username"));
        }
    }
    if p.kind.ssh() || p.kind == Mosh {
        check(
            Field::Identity,
            plain(p.identity.trim(), "Invalid identity path"),
        );
        if !p.jump.trim().is_empty() {
            check(Field::Jump, check_jump(p.jump.trim()));
        }
    }
    if matches!(p.kind, Ssh | Rsh | Mosh) {
        check(Field::Startup, check_startup(&p.startup));
    }
    if p.kind.tunnel() {
        check(
            Field::Listener,
            (p.bind_port != 0)
                .then_some(())
                .context("Enter a listening port"),
        );
        if p.kind != DynamicForward {
            check(Field::Target, host_name(&p.target_host).map(|_| ()));
            check(
                Field::TargetPort,
                (p.target_port != 0)
                    .then_some(())
                    .context("Enter a destination port"),
            );
        }
    }
    match p.kind {
        Local => check(
            Field::Shell,
            SHELLS
                .contains(&p.shell.as_str())
                .then_some(())
                .context("Select a supported shell"),
        ),
        Serial => check(Field::Serial, serial_settings(p).map(|_| ())),
        Mosh => check(Field::UdpPort, check_udp_port(p.mosh_port.trim())),
        Rdp => {
            check(
                Field::Display,
                (p.fullscreen
                    || (p.rdp_width == 0 && p.rdp_height == 0)
                    || (p.rdp_width >= 200 && p.rdp_height >= 200))
                    .then_some(())
                    .context("Set both RDP dimensions to at least 200, or both to zero"),
            );
            if !p.rdp_gateway.trim().is_empty() {
                check(Field::Gateway, host_name(&p.rdp_gateway).map(|_| ()));
            }
        }
        AwsS3 => {
            let region = p.s3_region.trim();
            check(
                Field::Region,
                (!region.starts_with('-')
                    && region
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                .then_some(())
                .context("Enter a region name, e.g. eu-west-1"),
            );
            let endpoint = p.s3_endpoint.trim();
            if !endpoint.is_empty() {
                check(
                    Field::Endpoint,
                    if endpoint.starts_with("https://") || loopback(endpoint) {
                        web_url(endpoint).and_then(|()| s3_endpoint(endpoint).map(drop))
                    } else {
                        Err(anyhow::anyhow!(
                            "Enter an https:// endpoint. http:// works for this computer only"
                        ))
                    },
                );
            }
        }
        _ => {}
    }
    list
}

/// Parse an S3 endpoint the same way for the client and stored login targets.
pub fn s3_endpoint(text: &str) -> Result<Option<url::Url>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let text = if text.contains("://") {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let url = url::Url::parse(&text).context("Invalid S3 endpoint")?;
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "Keep credentials out of the S3 endpoint"
    );
    ensure!(
        url.query().is_none() && url.fragment().is_none() && url.host().is_some(),
        "Invalid S3 endpoint"
    );
    let loopback = match url.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    };
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && loopback),
        "Use HTTPS for an S3 endpoint that is not on this computer"
    );
    Ok(Some(url))
}

/// True for a plain HTTP address of this computer.
pub(super) fn loopback(endpoint: &str) -> bool {
    url::Url::parse(endpoint).is_ok_and(|u| {
        u.scheme() == "http"
            && match u.host() {
                Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                None => false,
            }
    })
}

/// Check the settings without looking for programs or folders. Use this before saving.
pub fn validate(profile: &Profile) -> Result<()> {
    match problems(profile).into_iter().next() {
        Some((_, message)) => bail!(message),
        None => Ok(()),
    }
}
