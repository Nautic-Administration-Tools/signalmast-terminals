use super::{s3_endpoint, Kind, Profile};
use sha2::{Digest, Sha256};

/// What a bookmark asks the client to expose, and a key for remembering approval.
#[derive(Debug, PartialEq, Eq)]
pub struct SessionGrants {
    pub labels: Vec<&'static str>,
    pub fingerprint: String,
}

/// Detect a File bookmark that could send credentials as soon as Windows looks it up.
pub fn is_network_file(profile: &Profile) -> bool {
    if profile.kind != Kind::File {
        return false;
    }
    let separator = |c| c == '\\' || c == '/';
    let Some(path) = profile
        .host
        .trim()
        .strip_prefix(separator)
        .and_then(|path| path.strip_prefix(separator))
    else {
        return false;
    };
    let mut parts = path.trim_start_matches(separator).split(separator);
    match parts.next() {
        Some("?" | ".") => {
            parts
                .next()
                .is_some_and(|part| part.eq_ignore_ascii_case("UNC"))
                && parts.next().is_some_and(|server| !server.is_empty())
        }
        Some(server) => !server.is_empty(),
        None => false,
    }
}

/// Summarize the connection and permissions without launching anything or touching the file system.
pub fn session_grants(p: &Profile) -> SessionGrants {
    use Kind::*;
    let mut labels = Vec::new();
    let mut add = |enabled, label| {
        if enabled {
            labels.push(label);
        }
    };
    let ssh = p.kind.ssh() || p.kind == Mosh;
    let rdp = p.kind == Rdp;
    let tunnel = p.kind.tunnel();
    let startup = if matches!(p.kind, Ssh | Mosh | Rsh) {
        p.startup.trim()
    } else {
        ""
    };
    add(p.kind == Ssh && p.agent, "SSH agent forwarding");
    add(ssh && !p.identity.trim().is_empty(), "SSH identity file");
    add(
        p.kind == AwsS3 && !p.s3_endpoint.trim().is_empty(),
        "Custom S3 endpoint",
    );
    add((p.kind == Ssh && p.x11) || p.kind == Xdmcp, "X11 access");
    add(!startup.is_empty(), "Remote startup command");
    add(p.kind == LocalForward, "Local port forwarding");
    add(p.kind == RemoteForward, "Remote port forwarding");
    add(p.kind == DynamicForward, "SOCKS proxy");
    add(p.kind == Vnc && !p.vnc_view_only, "VNC keyboard and mouse");
    add(is_network_file(p), "Windows network sign-in");
    add(p.kind == Plugin, "Plugin program");
    if rdp {
        for (enabled, label) in [
            (p.rdp_clipboard, "RDP clipboard"),
            (p.rdp_drives, "RDP drives"),
            (p.rdp_printers, "RDP printers"),
            (p.rdp_smartcards, "RDP smart cards"),
            (p.rdp_microphone, "RDP microphone"),
            (p.rdp_ports, "RDP serial and parallel ports"),
            (p.rdp_audio, "RDP audio playback"),
            (p.rdp_admin, "RDP administrator session"),
            (!p.rdp_program.trim().is_empty(), "RDP startup program"),
        ] {
            add(enabled, label);
        }
    }
    let host = p.host.trim();
    let host = match p.kind {
        Browser | File | Wsl | Serial | AwsS3 => host.to_owned(),
        Local => String::new(),
        // The address can be a name in capitals. Its place keeps older approvals valid.
        Plugin => format!("{}\n{host}", p.plugin),
        _ => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase(),
    };
    let s3 = (p.kind == AwsS3).then(|| {
        let endpoint = p.s3_endpoint.trim();
        let endpoint = match s3_endpoint(endpoint) {
            Ok(Some(url)) => url.as_str().trim_end_matches('/').to_owned(),
            _ => endpoint.to_owned(),
        };
        (endpoint, p.s3_region.trim())
    });
    // Keep this encoding stable while approvals still use this version.
    let launch = (
        "harbor-session-grants-v1",
        p.kind,
        host,
        p.effective_port(),
        p.user.trim(),
        p.login.as_str(),
        ssh.then(|| (p.jump.trim(), p.identity.trim(), p.identities_only)),
        rdp.then(|| {
            (
                p.rdp_gateway.trim().to_ascii_lowercase(),
                p.rdp_program.trim(),
                p.rdp_folder.trim(),
                p.rdp_local_keys,
            )
        }),
        tunnel.then(|| {
            (
                p.bind_port,
                (p.kind != DynamicForward)
                    .then(|| (p.target_host.trim().to_ascii_lowercase(), p.target_port)),
            )
        }),
        s3,
        (p.kind == Ftp).then(|| (p.ftp_implicit, p.ftp_tls || p.ftp_implicit)),
        (p.kind == Mosh).then(|| p.mosh_port.trim()),
        (p.kind == Local).then(|| p.shell.as_str()),
        (
            startup,
            !startup.is_empty() && p.kind != Rsh && p.startup_exit,
        ),
        &labels,
    );
    let bytes = serde_json::to_vec(&launch).expect("serializable session approval");
    let fingerprint = format!("{:x}", Sha256::digest(bytes));
    SessionGrants {
        labels,
        fingerprint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_file_detection_does_not_need_a_share_to_exist() {
        for path in [
            r"\\server\share",
            "//server",
            r"\\?\UNC\server\share",
            r"\\?\unc\server",
            "//?/UnC/server/share",
            r"\/server\share",
            r"\\.\UNC\server\share",
        ] {
            let profile = Profile {
                kind: Kind::File,
                host: path.into(),
                ..Profile::default()
            };
            assert!(is_network_file(&profile), "{path}");
            assert_eq!(session_grants(&profile).labels, ["Windows network sign-in"]);
            assert!(!is_network_file(&Profile {
                kind: Kind::Ssh,
                ..profile
            }));
        }
        for path in [
            r"C:\folder",
            r"\\?\C:\folder",
            r"\\.\C:\folder",
            r"\\?\UNC",
            r"\\",
            "/tmp/share",
            "relative",
        ] {
            let file = Profile {
                kind: Kind::File,
                host: path.into(),
                ..Profile::default()
            };
            assert!(!is_network_file(&file), "{path}");
        }
    }

    #[test]
    fn approval_depends_on_destination_and_grants() {
        let ssh = Profile {
            host: "Server.example.org".into(),
            agent: true,
            x11: true,
            ..Profile::default()
        };
        let approved = session_grants(&ssh);
        assert_eq!(
            approved.fingerprint,
            "afd6a4543eb362cf12e51e830fe99e3b37c0a65f816cb1a6b637dbc489d89d3f"
        );
        assert_eq!(approved.labels, ["SSH agent forwarding", "X11 access"]);
        for edited in [
            Profile {
                host: "other.example.org".into(),
                ..ssh.clone()
            },
            Profile {
                port: 2202,
                ..ssh.clone()
            },
            Profile {
                jump: "jump.example.org".into(),
                ..ssh.clone()
            },
            Profile {
                user: "other".into(),
                ..ssh.clone()
            },
            Profile {
                login: "other".into(),
                ..ssh.clone()
            },
            Profile {
                x11: false,
                ..ssh.clone()
            },
            Profile {
                agent: false,
                ..ssh.clone()
            },
        ] {
            assert_ne!(session_grants(&edited).fingerprint, approved.fingerprint);
        }
        let renamed = Profile {
            name: "Library/Office".into(),
            notes: "Different description".into(),
            color: "#345678".into(),
            host: ssh.host.to_ascii_lowercase(),
            port: 22,
            ..ssh
        };
        assert_eq!(session_grants(&renamed), approved);
    }

    #[test]
    fn approval_tracks_the_normalized_custom_s3_endpoint() {
        let p = Profile {
            kind: Kind::AwsS3,
            host: "reports".into(),
            s3_endpoint: "https://STORE.example.org:443/base/".into(),
            ..Profile::default()
        };
        let approved = session_grants(&p);
        assert_eq!(approved.labels, ["Custom S3 endpoint"]);
        let equivalent = Profile {
            s3_endpoint: "https://store.example.org/base".into(),
            ..p.clone()
        };
        assert_eq!(session_grants(&equivalent), approved);
        let changed = Profile {
            s3_endpoint: "https://store.example.org/other".into(),
            ..p
        };
        assert_ne!(session_grants(&changed).fingerprint, approved.fingerprint);
    }

    #[test]
    fn approval_lists_rdp_redirection_and_tracks_gateway_and_tunnel_target() {
        let desktop = Profile {
            kind: Kind::Rdp,
            host: "desktop.example.org".into(),
            rdp_clipboard: true,
            rdp_drives: true,
            rdp_printers: true,
            rdp_smartcards: true,
            rdp_microphone: true,
            rdp_ports: true,
            ..Profile::default()
        };
        let grants = session_grants(&desktop);
        assert_eq!(
            grants.labels,
            [
                "RDP clipboard",
                "RDP drives",
                "RDP printers",
                "RDP smart cards",
                "RDP microphone",
                "RDP serial and parallel ports",
            ]
        );
        let moved = Profile {
            rdp_gateway: "gateway.example.org".into(),
            ..desktop
        };
        assert_ne!(session_grants(&moved).fingerprint, grants.fingerprint);
        let tunnel = Profile {
            kind: Kind::RemoteForward,
            host: "gateway.example.org".into(),
            bind_port: 9000,
            target_host: "localhost".into(),
            target_port: 8080,
            ..Profile::default()
        };
        let grants = session_grants(&tunnel);
        assert_eq!(grants.labels, ["Remote port forwarding"]);
        let changed = Profile {
            target_port: 8081,
            ..tunnel
        };
        assert_ne!(session_grants(&changed).fingerprint, grants.fingerprint);
    }
}
