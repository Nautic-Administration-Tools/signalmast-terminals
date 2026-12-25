#[cfg(not(windows))]
use super::find::freerdp;
#[cfg(windows)]
use super::find::system_file;
use super::{
    check::{check_device, host_name, serial_settings, validate},
    find::{
        find, installed, not_found, openssh, shell, shell_label, shell_path, wsl, x_server,
        WSL_MISSING,
    },
    Kind, Profile,
};
use anyhow::{bail, ensure, Context, Result};
use std::path::PathBuf;

fn bracket(name: &str) -> String {
    if name.contains(':') {
        format!("[{name}]")
    } else {
        name.into()
    }
}

/// An external mosh for signalmast-cli. The desktop app has its own client.
pub(super) fn mosh(
    native: Option<PathBuf>,
    wsl: Option<PathBuf>,
    port: u16,
    destination: String,
    profile: &Profile,
) -> Result<(String, Vec<String>)> {
    let (program, prefix) = match (native, wsl) {
        (Some(path), _) => (path, vec![]),
        // --exec passes the arguments on without a Linux shell.
        (None, Some(path)) => (path, vec!["--exec".to_owned(), "mosh".to_owned()]),
        // The caller reports that it is missing.
        (None, None) => ("mosh".into(), vec![]),
    };
    let mut ssh = format!("ssh -p {port}");
    let jump = profile.jump.trim();
    if !jump.is_empty() {
        ssh += &format!(" -J {jump}");
    }
    let identity = profile.identity.trim();
    if !identity.is_empty() {
        ensure!(
            prefix.is_empty() && !identity.contains(['\'', '\\']),
            "The mosh program cannot use this private key. Open the session in the Signalmast desktop app"
        );
        ssh += &format!(" -i '{identity}'");
    }
    let mut args = prefix;
    args.push(format!("--ssh={ssh}"));
    let udp = profile.mosh_port.trim();
    if !udp.is_empty() {
        args.extend(["-p".into(), udp.into()]);
    }
    args.push(destination);
    if let Some(command) = remote_command(profile) {
        args.extend(["--", "sh", "-c"].map(String::from));
        args.push(command);
    }
    Ok((program.to_string_lossy().into_owned(), args))
}

/// The remote shell runs the user's own text. ssh passes it as one argument.
pub fn remote_command(profile: &Profile) -> Option<String> {
    let startup = profile.startup.trim();
    if startup.is_empty() {
        None
    } else if profile.startup_exit {
        Some(startup.into())
    } else {
        // A new line also ends a comment or a background job, where "; exec" would not.
        Some(format!("{startup}\nexec \"$SHELL\" -l"))
    }
}

/// Seconds between keepalive messages when the profile leaves it at zero.
pub const DEFAULT_KEEPALIVE: u16 = 30;

fn serial(device: &str, profile: &Profile) -> Result<(String, Vec<String>)> {
    check_device(device)?;
    let (data, stop, (parity, pcode), (flow, fcode)) = serial_settings(profile)?;
    let baud = profile.baud;
    let speed = if baud == 0 { 115200 } else { baud };
    if cfg!(windows) {
        Ok((
            "plink.exe".into(),
            vec![
                "-serial".into(),
                device.into(),
                "-sercfg".into(),
                format!("{speed},{data},{pcode},{stop},{fcode}"),
            ],
        ))
    } else {
        Ok((
            "tio".into(),
            vec![
                "-b".into(),
                speed.to_string(),
                "-d".into(),
                data.to_string(),
                "-s".into(),
                stop.to_string(),
                "-p".into(),
                parity.into(),
                "-f".into(),
                flow.into(),
                device.into(),
            ],
        ))
    }
}

/// Program and arguments for this session. Fails when a required program is not installed.
pub fn command(profile: &Profile) -> Result<(String, Vec<String>)> {
    let (program, args) = build(profile)?;
    if profile.kind.built_in() {
        return Ok((program, args));
    }
    Ok((installed(profile.kind, &program)?, args))
}

/// Can the desktop app start this session? It needs no program for the protocols it has itself.
pub fn startable(profile: &Profile) -> Result<()> {
    if profile.kind.built_in() {
        return validate(profile);
    }
    command(profile).map(|_| ())
}

pub(super) fn build(profile: &Profile) -> Result<(String, Vec<String>)> {
    validate(profile)?;
    match profile.kind {
        kind if kind.ssh() => ssh_command(profile),
        Kind::Rdp => rdp_command(profile),
        _ => simple_command(profile),
    }
}

fn simple_command(profile: &Profile) -> Result<(String, Vec<String>)> {
    let kind = profile.kind;
    let value = profile.host.trim();
    let user = profile.user.trim();
    match kind {
        Kind::Local => {
            let name = profile.shell.as_str();
            if matches!(name, "" | "powershell") {
                return Ok(shell());
            }
            let program = shell_path(name)
                .with_context(|| not_found(kind, shell_label(name)))?
                .to_string_lossy()
                .into_owned();
            let args: &[&str] = match name {
                "pwsh" => &["-NoLogo"],
                "cmd" => &["/D"],
                "bash" if cfg!(windows) => &["--login", "-i"],
                _ => &["-i"],
            };
            return Ok((program, args.iter().map(|s| s.to_string()).collect()));
        }
        // These have no client program. See shellopen.rs.
        Kind::File | Kind::Browser => bail!("The system opens web pages and folders"),
        Kind::Plugin => bail!("Open sessions of plugins in the Signalmast desktop app"),
        Kind::Serial => return serial(value, profile),
        Kind::Wsl => {
            ensure!(cfg!(windows), "WSL is available on Windows only");
            let mut args = Vec::new();
            if !value.is_empty() {
                args.extend(["--distribution".into(), value.into()]);
            }
            if !user.is_empty() {
                args.extend(["--user".into(), user.into()]);
            }
            let program = wsl().context(WSL_MISSING)?;
            return Ok((program.to_string_lossy().into_owned(), args));
        }
        Kind::AwsS3 => {
            let mut args = vec!["s3".into(), "ls".into()];
            if !value.is_empty() {
                let bucket = value.strip_prefix("s3://").unwrap_or(value);
                args.push(format!("s3://{bucket}"));
            }
            if !user.is_empty() {
                args.extend(["--profile".into(), user.into()]);
            }
            for (flag, value) in [
                ("--region", profile.s3_region.trim()),
                ("--endpoint-url", profile.s3_endpoint.trim()),
            ] {
                if !value.is_empty() {
                    args.extend([flag.into(), value.into()]);
                }
            }
            args.push("--no-cli-pager".into());
            return Ok(("aws".into(), args));
        }
        _ => {}
    }
    let host = host_name(&profile.host)?;
    let port = if profile.port == 0 {
        kind.default_port()
    } else {
        profile.port
    };
    match kind {
        Kind::Telnet | Kind::Ftp => {
            let program = if kind == Kind::Telnet {
                "telnet"
            } else {
                "ftp"
            };
            if kind == Kind::Ftp && cfg!(windows) {
                return Ok((program.into(), vec![host.into()]));
            }
            return Ok((program.into(), vec![host.into(), port.to_string()]));
        }
        Kind::Rsh => {
            let mut args = Vec::new();
            if !user.is_empty() {
                args.extend(["-l".into(), user.into()]);
            }
            args.push(host.into());
            let startup = profile.startup.trim();
            if !startup.is_empty() {
                args.push(startup.into());
            }
            return Ok(("rsh".into(), args));
        }
        Kind::Xdmcp => {
            let name = if cfg!(windows) { "VcXsrv" } else { "Xephyr" };
            let program = x_server().with_context(|| not_found(kind, name))?;
            return Ok((
                program.to_string_lossy().into_owned(),
                vec![
                    ":1".into(),
                    "-port".into(),
                    port.to_string(),
                    "-query".into(),
                    host.into(),
                    "-terminate".into(),
                ],
            ));
        }
        Kind::Vnc => {
            let mut args = vec![format!("{}::{port}", bracket(host))];
            if profile.vnc_view_only {
                args.insert(0, "-ViewOnly".into());
            }
            return Ok(("vncviewer".into(), args));
        }
        Kind::Mosh => {
            let destination = if user.is_empty() {
                host.into()
            } else {
                format!("{user}@{host}")
            };
            return mosh(find("mosh"), wsl(), port, destination, profile);
        }
        _ => unreachable!("SSH and RDP use their own commands"),
    }
}

fn rdp_command(profile: &Profile) -> Result<(String, Vec<String>)> {
    let host = host_name(&profile.host)?;
    let port = profile.effective_port();
    let mut args = vec![format!("/v:{}:{port}", bracket(host))];
    if profile.fullscreen {
        args.push("/f".into());
    } else if profile.rdp_width != 0 || profile.rdp_height != 0 {
        #[cfg(windows)]
        args.extend([
            format!("/w:{}", profile.rdp_width),
            format!("/h:{}", profile.rdp_height),
        ]);
        #[cfg(not(windows))]
        args.push(format!(
            "/size:{}x{}",
            profile.rdp_width, profile.rdp_height
        ));
    }
    if profile.rdp_all_monitors {
        args.push("/multimon".into());
    }
    if profile.rdp_admin {
        args.push("/admin".into());
    }
    let gateway = profile.rdp_gateway.trim();
    if !gateway.is_empty() {
        args.push(format!("/g:{gateway}"));
    }
    #[cfg(windows)]
    return Ok((system_file("mstsc.exe"), args));
    #[cfg(not(windows))]
    {
        args.push(
            if profile.rdp_clipboard {
                "+clipboard"
            } else {
                "-clipboard"
            }
            .into(),
        );
        args.push(
            if profile.rdp_audio {
                "/sound"
            } else {
                "/audio-mode:2"
            }
            .into(),
        );
        if profile.rdp_drives {
            args.push("/home-drive".into());
        }
        if profile.rdp_printers {
            args.push("/printer".into());
        }
        if profile.rdp_smartcards {
            args.push("/smartcard".into());
        }
        let user = profile.user.trim();
        if !user.is_empty() {
            args.push(format!("/u:{user}"));
        }
        return Ok((freerdp()?, args));
    }
}

fn ssh_command(profile: &Profile) -> Result<(String, Vec<String>)> {
    let kind = profile.kind;
    let host = host_name(&profile.host)?;
    let user = profile.user.trim();
    let port = profile.effective_port();
    let sftp = kind == Kind::Sftp;
    let program = openssh(if sftp { "sftp" } else { "ssh" });
    let mut args: Vec<String> = vec![if sftp { "-P" } else { "-p" }.into(), port.to_string()];
    // Live tests keep their host keys away from the known hosts of the user.
    #[cfg(any(test, feature = "testing"))]
    if let Some(file) = crate::testing::var("SIGNALMAST_TEST_KNOWN_HOSTS") {
        args.extend(["-o".into(), format!("UserKnownHostsFile={file}")]);
    }
    let identity = profile.identity.trim();
    if !identity.is_empty() {
        args.extend(["-i".into(), identity.into()]);
    }
    let jump = profile.jump.trim();
    if !jump.is_empty() {
        args.extend(["-J".into(), jump.into()]);
    }
    if kind == Kind::Ssh && profile.x11 {
        args.push("-X".into());
    }
    if kind == Kind::Ssh && profile.agent {
        args.push("-A".into());
    }
    if profile.compression {
        args.push("-C".into());
    }
    if profile.ipv4_only {
        args.push("-4".into());
    }
    if profile.identities_only {
        args.extend(["-o".into(), "IdentitiesOnly=yes".into()]);
    }
    if profile.connect_timeout > 0 {
        args.extend([
            "-o".into(),
            format!("ConnectTimeout={}", profile.connect_timeout),
        ]);
    }
    // Firewalls drop idle connections, so stay active unless the profile says how often.
    let interval = match profile.keepalive {
        0 => DEFAULT_KEEPALIVE,
        n => n,
    };
    args.extend(["-o".into(), format!("ServerAliveInterval={interval}")]);
    if profile.keepalive == 0 {
        args.extend(["-o".into(), "ServerAliveCountMax=4".into()]);
    }
    if kind.tunnel() {
        let listen = format!("127.0.0.1:{}", profile.bind_port);
        args.extend(["-N".into(), "-o".into(), "ExitOnForwardFailure=yes".into()]);
        if kind == Kind::DynamicForward {
            args.extend(["-D".into(), listen]);
        } else {
            let target = bracket(host_name(&profile.target_host)?);
            args.push(
                if kind == Kind::LocalForward {
                    "-L"
                } else {
                    "-R"
                }
                .into(),
            );
            args.push(format!("{listen}:{target}:{}", profile.target_port));
        }
    }
    let mut destination = if sftp { bracket(host) } else { host.into() };
    if !user.is_empty() {
        destination = format!("{user}@{destination}");
    }
    args.push(destination);
    if kind == Kind::Ssh {
        if let Some(command) = remote_command(profile) {
            args.insert(0, "-t".into());
            args.push(command);
        }
    }
    Ok((program, args))
}
