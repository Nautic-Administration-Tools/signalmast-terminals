//! Connection profiles and argv generation. No command is passed through a shell.
use serde::{Deserialize, Serialize};

mod check;
mod command;
mod find;
mod grants;

pub use check::{problems, s3_endpoint, validate, Field};
pub use command::{command, remote_command, startable, DEFAULT_KEEPALIVE};
pub use find::{
    installed, missing, requirement, shell_label, shells, wsl_distributions, Requirement, SHELLS,
};

pub use grants::{is_network_file, session_grants, SessionGrants};

#[cfg(test)]
use check::loopback;
#[cfg(test)]
use command::{build, mosh};
#[cfg(test)]
use find::{find, not_found, wsl_names};
#[cfg(test)]
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum Kind {
    Local,
    #[default]
    Ssh,
    Sftp,
    Rdp,
    LocalForward,
    RemoteForward,
    DynamicForward,
    Telnet,
    Rsh,
    Xdmcp,
    Vnc,
    Ftp,
    Serial,
    File,
    Browser,
    Mosh,
    AwsS3,
    Wsl,
    /// A type of session that a plugin adds. `Profile::plugin` names it. It is not in `ALL`.
    Plugin,
}

impl Kind {
    pub const ALL: [Self; 18] = [
        Self::Ssh,
        Self::Telnet,
        Self::Rsh,
        Self::Xdmcp,
        Self::Rdp,
        Self::Vnc,
        Self::Ftp,
        Self::Sftp,
        Self::Serial,
        Self::File,
        Self::Local,
        Self::Browser,
        Self::Mosh,
        Self::AwsS3,
        Self::Wsl,
        Self::LocalForward,
        Self::RemoteForward,
        Self::DynamicForward,
    ];

    pub const fn info(self) -> KindInfo {
        use Capability::*;
        match self {
            Self::Ssh => KindInfo::new("SSH", "Encrypted terminal on a server", 22, Ssh),
            Self::Telnet => KindInfo::new(
                "Telnet",
                "Unencrypted terminal for old devices",
                23,
                BuiltIn,
            ),
            Self::Rsh => KindInfo::new(
                "Rsh",
                "Unencrypted remote shell for old Unix systems",
                514,
                BuiltIn,
            ),
            Self::Xdmcp => {
                KindInfo::new("XDMCP", "Unix desktop with its login screen", 177, BuiltIn)
            }
            Self::Rdp => KindInfo::new("RDP", "Windows Remote Desktop", 3389, Other),
            Self::Vnc => KindInfo::new("VNC", "Screen sharing with a VNC server", 5900, BuiltIn),
            Self::Ftp => KindInfo::new("FTP", "Browse and transfer files over FTP", 21, BuiltIn),
            Self::Sftp => KindInfo::new("SFTP", "Browse and transfer files over SSH", 22, Ssh),
            Self::Serial => {
                KindInfo::new("Serial", "Console on a COM port or USB adapter", 0, BuiltIn)
            }
            Self::File => KindInfo::new("File", "Open a folder in the file manager", 0, External),
            Self::Local => KindInfo::new("Shell", "Terminal on this computer", 0, Other),
            Self::Browser => {
                KindInfo::new("Browser", "Open a web page in your browser", 0, External)
            }
            Self::Mosh => KindInfo::new(
                "Mosh",
                "Terminal that survives roaming and bad networks",
                22,
                BuiltIn,
            ),
            Self::AwsS3 => KindInfo::new("AWS S3", "Browse S3 buckets", 0, BuiltIn),
            Self::Wsl => KindInfo::new("WSL", "Linux terminal on this computer", 0, Other),
            Self::Plugin => KindInfo::new("Plugin", "Session of a plugin", 0, BuiltIn),
            Self::LocalForward => KindInfo::new(
                "Local forwarding",
                "Reach a remote service through a port on this computer",
                22,
                Tunnel,
            ),
            Self::RemoteForward => KindInfo::new(
                "Remote forwarding",
                "Let the server reach a service on your side",
                22,
                Tunnel,
            ),
            Self::DynamicForward => {
                KindInfo::new("SOCKS proxy", "SOCKS proxy through the server", 22, Tunnel)
            }
        }
    }

    /// These modes run the OpenSSH client.
    pub fn ssh(self) -> bool {
        self.info().ssh
    }

    pub fn tunnel(self) -> bool {
        self.info().tunnel
    }

    /// The desktop app speaks this protocol itself. [`command`] describes the CLI client.
    pub fn built_in(self) -> bool {
        self.info().built_in
    }

    pub fn external(self) -> bool {
        self.info().external
    }

    pub fn label(self) -> &'static str {
        self.info().label
    }

    pub fn about(self) -> &'static str {
        self.info().about
    }

    pub fn default_port(self) -> u16 {
        self.info().default_port
    }

    /// Stored in vault targets. These names must never change, even if a UI label changes.
    pub fn vault_name(self) -> &'static str {
        self.info().vault_name
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KindInfo {
    pub label: &'static str,
    pub about: &'static str,
    pub default_port: u16,
    pub ssh: bool,
    pub tunnel: bool,
    pub built_in: bool,
    pub external: bool,
    vault_name: &'static str,
}

enum Capability {
    Ssh,
    Tunnel,
    BuiltIn,
    External,
    Other,
}

impl KindInfo {
    const fn new(
        vault_name: &'static str,
        about: &'static str,
        default_port: u16,
        capability: Capability,
    ) -> Self {
        Self {
            label: vault_name,
            about,
            default_port,
            ssh: matches!(capability, Capability::Ssh | Capability::Tunnel),
            tunnel: matches!(capability, Capability::Tunnel),
            built_in: matches!(capability, Capability::BuiltIn),
            external: matches!(capability, Capability::External),
            vault_name,
        }
    }
}

/// Keep serialized fields in order and append new fields at the end. When adding a field,
/// check the editor, Quick connect and importers for defaults, CLI JSON and catalog round trips,
/// protocol validation and launch settings, and vault targets and shared-session approval.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, remote = "Self")]
pub struct Profile {
    pub name: String,
    /// Optional bookmark color, stored as #RRGGBB.
    pub color: String,
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub identity: String,
    pub jump: String,
    pub bind_port: u16,
    pub target_host: String,
    pub target_port: u16,
    pub fullscreen: bool,
    pub x11: bool,
    pub login: String,
    pub terminal_font: f32,
    pub rdp_width: u16,
    pub rdp_height: u16,
    pub rdp_admin: bool,
    pub rdp_clipboard: bool,
    pub rdp_drives: bool,
    pub rdp_audio: bool,
    pub shell: String,
    pub keepalive: u16,
    pub compression: bool,
    pub agent: bool,
    pub baud: u32,
    pub notes: String,
    pub connect_timeout: u16,
    pub ipv4_only: bool,
    pub identities_only: bool,
    pub serial_parity: String,
    pub serial_stop_bits: u8,
    pub serial_data_bits: u8,
    pub serial_flow: String,
    /// Command to run after an SSH login. The shell stays open unless startup_exit is set.
    pub startup: String,
    pub startup_exit: bool,
    pub rdp_printers: bool,
    pub rdp_smartcards: bool,
    /// Remote Desktop Gateway host.
    pub rdp_gateway: String,
    pub vnc_view_only: bool,
    /// Require TLS for FTP. The client asks for it after connecting, unless `ftp_implicit` is set.
    pub ftp_tls: bool,
    pub s3_region: String,
    /// HTTPS endpoint of an S3-compatible service. Empty selects AWS.
    pub s3_endpoint: String,
    /// The FTP server expects TLS from the first byte, usually on port 990. Older versions ignore
    /// this field and then require explicit TLS, so they never fall back to plain text.
    pub ftp_implicit: bool,
    /// UDP port or range for mosh-server, such as 60001 or 60000:60010. Empty lets it choose.
    pub mosh_port: String,
    /// Color depth in bits: 15, 16 or 24. Zero selects 32.
    pub rdp_colors: u8,
    pub rdp_microphone: bool,
    /// Serial and parallel ports.
    pub rdp_ports: bool,
    /// Leave out wallpaper and animation on a slow connection.
    pub rdp_simple: bool,
    pub rdp_all_monitors: bool,
    /// Keep Alt+Tab, the Windows key and similar shortcuts on this computer.
    pub rdp_local_keys: bool,
    /// Program to start instead of the desktop, and its folder on the server.
    pub rdp_program: String,
    pub rdp_folder: String,
    /// The plugin and its type of session, as `org.example.name/type`.
    pub plugin: String,
}

/// One unknown type would make an older version refuse the whole catalog. It reads a session of a
/// plugin as a web page, and refuses to open it because of the mark before the address.
const PLUGIN_ADDRESS: &str = "plugin:";
impl Serialize for Profile {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        if self.kind != Kind::Plugin {
            return Profile::serialize(self, to);
        }
        let mut p = self.clone();
        p.kind = Kind::Browser;
        p.host.insert_str(0, PLUGIN_ADDRESS);
        Profile::serialize(&p, to)
    }
}
impl<'de> Deserialize<'de> for Profile {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let mut p = Profile::deserialize(from)?;
        if p.kind == Kind::Browser && !p.plugin.is_empty() {
            p.kind = Kind::Plugin;
            if let Some(host) = p.host.strip_prefix(PLUGIN_ADDRESS) {
                p.host = host.into()
            }
        }
        Ok(p)
    }
}

pub const FTP_IMPLICIT_PORT: u16 = 990;

impl Profile {
    /// The implied port, including the transport selected in the profile.
    pub fn default_port(&self) -> u16 {
        if self.kind == Kind::Ftp && self.ftp_implicit {
            FTP_IMPLICIT_PORT
        } else {
            self.kind.default_port()
        }
    }

    pub fn effective_port(&self) -> u16 {
        if self.port == 0 {
            self.default_port()
        } else {
            self.port
        }
    }
}

#[test]
fn older_versions_can_read_a_catalog_with_a_plugin_session() {
    let p = Profile {
        name: "Web".into(),
        kind: Kind::Plugin,
        host: "https://web-1".into(),
        plugin: "org.example.containers/docker".into(),
        ..Profile::default()
    };
    let text = serde_json::to_string(&p).unwrap();
    assert!(text.contains(r#""kind":"Browser""#), "{text}");
    let back: Profile = serde_json::from_str(&text).unwrap();
    assert_eq!((back.kind, &back.plugin), (Kind::Plugin, &p.plugin));
    assert_eq!(back.host, p.host);
    assert_eq!(serde_json::to_string(&back).unwrap(), text);
    assert!(validate(&back).is_ok());
    // What an older version makes of it.
    let mut old: serde_json::Value = serde_json::from_str(&text).unwrap();
    old["plugin"] = "".into();
    let old: Profile = serde_json::from_value(old).unwrap();
    assert_eq!(old.kind, Kind::Browser);
    assert!(validate(&old).is_err());
    // People and scripts can also write the type itself.
    let text = r#"{"kind":"Plugin","plugin":"a.b/c"}"#;
    let typed: Profile = serde_json::from_str(text).unwrap();
    assert_eq!(typed.kind, Kind::Plugin);
    for bad in ["", "a.b", "a.b/", "/c", "a.b/c/d", "A b/c"] {
        let p = Profile {
            plugin: bad.into(),
            ..p.clone()
        };
        assert!(validate(&p).is_err(), "{bad}");
    }
}

#[test]
fn ftp_effective_port_respects_transport_and_override() {
    let mut profile = Profile {
        kind: Kind::Ftp,
        ..Profile::default()
    };
    assert_eq!(profile.effective_port(), 21);
    profile.ftp_tls = true;
    assert_eq!(profile.effective_port(), 21);
    profile.ftp_implicit = true;
    assert_eq!(profile.effective_port(), 990);
    profile.port = 2121;
    assert_eq!(profile.effective_port(), 2121);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: Kind) -> Profile {
        Profile {
            kind,
            host: "gateway".into(),
            user: "alex".into(),
            bind_port: 8181,
            target_host: "::1".into(),
            target_port: 80,
            ..Default::default()
        }
    }

    #[test]
    fn forwards_only_request_loopback_listeners() {
        for (kind, flag, spec) in [
            (Kind::LocalForward, "-L", "127.0.0.1:8181:[::1]:80"),
            (Kind::RemoteForward, "-R", "127.0.0.1:8181:[::1]:80"),
            (Kind::DynamicForward, "-D", "127.0.0.1:8181"),
        ] {
            let (_, args) = build(&sample(kind)).unwrap();
            assert_eq!(
                args,
                [
                    "-p",
                    "22",
                    "-o",
                    "ServerAliveInterval=30",
                    "-o",
                    "ServerAliveCountMax=4",
                    "-N",
                    "-o",
                    "ExitOnForwardFailure=yes",
                    flag,
                    spec,
                    "alex@gateway"
                ]
            );
        }
    }

    #[test]
    fn sftp_handles_ipv6_keys_and_jump_chains() {
        let p = Profile {
            host: "[::1]".into(),
            port: 2222,
            identity: "my key".into(),
            jump: "alice@internal:2200,[::2]".into(),
            ..sample(Kind::Sftp)
        };
        assert_eq!(
            build(&p).unwrap().1,
            [
                "-P",
                "2222",
                "-i",
                "my key",
                "-J",
                "alice@internal:2200,[::2]",
                "-o",
                "ServerAliveInterval=30",
                "-o",
                "ServerAliveCountMax=4",
                "alex@[::1]"
            ]
        );
    }

    #[test]
    fn optional_ssh_settings_do_not_change_destinations() {
        let p = Profile {
            agent: true,
            x11: true,
            keepalive: 45,
            compression: true,
            ..sample(Kind::Ssh)
        };
        assert_eq!(
            build(&p).unwrap().1,
            [
                "-p",
                "22",
                "-X",
                "-A",
                "-C",
                "-o",
                "ServerAliveInterval=45",
                "alex@gateway"
            ]
        );
    }

    #[test]
    fn external_launchers_reject_unsafe_targets() {
        for value in [
            "file:///tmp/test",
            "https://alice:secret@example.net",
            "javascript:test",
            "http://bad host",
        ] {
            assert!(validate(&Profile {
                host: value.into(),
                ..sample(Kind::Browser)
            })
            .is_err());
        }
        assert!(build(&Profile {
            shell: "custom.sh".into(),
            ..sample(Kind::Local)
        })
        .is_err());
        assert!(build(&Profile {
            host: "--help".into(),
            ..sample(Kind::Serial)
        })
        .is_err());
        assert_eq!(build(&sample(Kind::Vnc)).unwrap().1, ["gateway::5900"]);
    }

    #[test]
    fn aws_listing_keeps_prefix_as_one_argument() {
        let p = Profile {
            host: "s3://docs/team notes".into(),
            ..sample(Kind::AwsS3)
        };
        assert_eq!(
            build(&p).unwrap().1,
            [
                "s3",
                "ls",
                "s3://docs/team notes",
                "--profile",
                "alex",
                "--no-cli-pager"
            ]
        );
    }

    #[test]
    fn serial_framing_and_ssh_options() {
        let mut profile = sample(Kind::Serial);
        profile.host = if cfg!(windows) {
            "COM3"
        } else {
            "/dev/ttyUSB0"
        }
        .into();
        profile.serial_parity = "even".into();
        profile.serial_data_bits = 7;
        let args = build(&profile).unwrap().1;
        if cfg!(windows) {
            assert_eq!(args[3], "115200,7,e,1,N");
        } else {
            assert_eq!(args[3], "7");
            assert_eq!(args[7], "even");
        }
        profile.serial_stop_bits = 3;
        assert!(build(&profile).is_err());
        let profile = Profile {
            connect_timeout: 15,
            ipv4_only: true,
            identities_only: true,
            ..sample(Kind::Sftp)
        };
        assert_eq!(
            build(&profile).unwrap().1,
            [
                "-P",
                "22",
                "-4",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "ConnectTimeout=15",
                "-o",
                "ServerAliveInterval=30",
                "-o",
                "ServerAliveCountMax=4",
                "alex@gateway"
            ]
        );
    }

    #[test]
    fn rejects_options_and_invalid_tunnels() {
        for host in [
            "",
            "-V",
            "-oProxyCommand=test",
            "a\nb",
            "host:80",
            "test@host",
        ] {
            assert!(build(&Profile {
                host: host.into(),
                ..sample(Kind::Ssh)
            })
            .is_err());
        }
        assert!(build(&Profile {
            jump: "jump,-V".into(),
            ..sample(Kind::Ssh)
        })
        .is_err());
        assert!(build(&Profile {
            bind_port: 0,
            ..sample(Kind::DynamicForward)
        })
        .is_err());
        assert!(build(&Profile {
            target_port: 0,
            ..sample(Kind::RemoteForward)
        })
        .is_err());
    }

    #[test]
    fn startup_is_one_argument_after_the_host() {
        let mut p = Profile {
            startup: " cd /srv && make # build & 'test' ".into(),
            ..sample(Kind::Ssh)
        };
        let args = build(&p).unwrap().1;
        assert_eq!(args[0], "-t");
        assert_eq!(args[args.len() - 2], "alex@gateway");
        assert_eq!(
            args.last().unwrap(),
            "cd /srv && make # build & 'test'\nexec \"$SHELL\" -l"
        );
        p.startup_exit = true;
        assert_eq!(
            build(&p).unwrap().1.last().unwrap(),
            "cd /srv && make # build & 'test'"
        );
        // Other modes would run it instead of their own job.
        for kind in [Kind::Sftp, Kind::LocalForward] {
            p.kind = kind;
            let args = build(&p).unwrap().1;
            assert!(!args.iter().any(|a| a == "-t" || a.contains("make")));
        }
        for startup in ["-oProxyCommand=calc", "  -V", "a\nb", "a\0b"] {
            assert!(build(&Profile {
                startup: startup.into(),
                ..sample(Kind::Ssh)
            })
            .is_err());
        }
    }

    #[test]
    fn mosh_prefers_a_native_client_and_never_uses_a_shell() {
        let run = |native: Option<&str>, wsl: Option<&str>| {
            mosh(
                native.map(Into::into),
                wsl.map(Into::into),
                2200,
                "alex@gateway".into(),
                &Profile::default(),
            )
        };
        let (program, args) = run(Some("mosh"), Some("wsl.exe")).unwrap();
        assert_eq!(program, "mosh");
        assert_eq!(args, ["--ssh=ssh -p 2200", "alex@gateway"]);
        let (program, args) = run(None, Some("wsl.exe")).unwrap();
        assert_eq!(program, "wsl.exe");
        assert_eq!(
            args,
            ["--exec", "mosh", "--ssh=ssh -p 2200", "alex@gateway"]
        );
        assert_eq!(run(None, None).unwrap().0, "mosh");
        let error = not_found(Kind::Mosh, "mosh");
        assert!(error.contains("mosh") && error.contains("desktop app"));
        let mut p = sample(Kind::Mosh);
        for (port, good) in [
            ("", true),
            ("60001", true),
            ("60000:60010", true),
            ("0", false),
            ("60010:60000", false),
            ("+1", false),
            ("1 -x", false),
            ("1:2:3", false),
        ] {
            p.mosh_port = port.into();
            assert_eq!(problems(&p).is_empty(), good, "{port}");
        }
        for host in ["--server=x", "a b", "$(id)", "a;id"] {
            assert!(build(&Profile {
                host: host.into(),
                ..sample(Kind::Mosh)
            })
            .is_err());
        }
    }

    #[test]
    fn missing_programs_are_named() {
        let name = "signalmast-no-such-program";
        assert!(find(name).is_none());
        let error = installed(Kind::Telnet, name).unwrap_err().to_string();
        assert!(error.contains(name) && error.contains("desktop app"));
        let error = not_found(Kind::Mosh, "");
        assert!(error.contains(requirement(Kind::Mosh).unwrap().program));
        for kind in Kind::ALL.into_iter().filter(|k| k.built_in()) {
            // Mosh starts its server with OpenSSH.
            let needs = (kind == Kind::Mosh).then_some("ssh");
            assert_eq!(requirement(kind).map(|r| r.program), needs);
            assert!(needs.is_some() || missing(kind).is_none());
        }
    }

    #[test]
    fn detected_shells_can_be_started() {
        let shells = shells();
        assert!(shells.contains(&""));
        for shell in shells {
            let (program, _) = command(&Profile {
                kind: Kind::Local,
                shell: shell.into(),
                ..Default::default()
            })
            .unwrap();
            assert!(Path::new(&program).is_absolute());
            if shell == "bash" && cfg!(windows) {
                let path = program.to_ascii_lowercase();
                assert!(!path.contains("system32") && !path.contains("windowsapps"));
            }
        }
    }

    #[test]
    fn reads_wsl_names_in_both_encodings() {
        let text = "Ubuntu-24.04\r\ndocker-desktop\r\n\r\n--exec\r\nDebian Büro\r\n";
        let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for bytes in [&wide[..], text.as_bytes()] {
            assert_eq!(wsl_names(bytes), ["Ubuntu-24.04", "Debian Büro"]);
        }
        assert!(wsl_names(&[]).is_empty());
        assert_eq!(wsl_names(&wide[..wide.len() - 1]).len(), 2);
    }

    #[test]
    fn problems_name_every_wrong_field() {
        let p = Profile {
            host: "gateway:22".into(),
            user: "-l".into(),
            jump: "a b".into(),
            bind_port: 0,
            target_host: "x/y".into(),
            target_port: 0,
            ..sample(Kind::LocalForward)
        };
        let fields: Vec<_> = problems(&p).into_iter().map(|(f, _)| f).collect();
        assert_eq!(
            fields,
            [
                Field::Host,
                Field::User,
                Field::Jump,
                Field::Listener,
                Field::Target,
                Field::TargetPort
            ]
        );
        // Settings of other session types never block this one.
        assert!(problems(&Profile {
            startup: "-V".into(),
            rdp_gateway: "a b".into(),
            s3_endpoint: "x".into(),
            serial_parity: "x".into(),
            ..sample(Kind::Sftp)
        })
        .is_empty());
    }

    #[test]
    fn gateway_and_s3_options_are_checked() {
        let p = |gateway: &str| Profile {
            rdp_gateway: gateway.into(),
            ..sample(Kind::Rdp)
        };
        assert!(validate(&p("rdg.example.org")).is_ok());
        #[cfg(windows)]
        assert!(build(&p("rdg.example.org"))
            .unwrap()
            .1
            .contains(&"/g:rdg.example.org".to_owned()));
        assert!(validate(&p("rdg /admin")).is_err());
        let s3 = |region: &str, endpoint: &str| Profile {
            host: String::new(),
            user: String::new(),
            s3_region: region.into(),
            s3_endpoint: endpoint.into(),
            ..sample(Kind::AwsS3)
        };
        assert_eq!(
            build(&s3("eu-west-1", "https://s3.example.org")).unwrap().1,
            [
                "s3",
                "ls",
                "--region",
                "eu-west-1",
                "--endpoint-url",
                "https://s3.example.org",
                "--no-cli-pager"
            ]
        );
        for (region, endpoint) in [
            ("--debug", ""),
            ("", "http://s3.example.org"),
            ("", "https://key:secret@s3.example.org"),
        ] {
            assert!(validate(&s3(region, endpoint)).is_err());
        }
    }
}
#[test]
fn plain_http_endpoints_stay_on_this_computer() {
    assert!(loopback("http://localhost:9000"));
    assert!(loopback("http://127.0.0.1:9000"));
    assert!(!loopback("http://127.0.0.1.example.org"));
    assert!(!loopback("http://localhost@example.org"));
    assert!(!loopback("ftp://localhost"));
}
#[test]
fn rsh_passes_the_startup_command() {
    let p = Profile {
        kind: Kind::Rsh,
        host: "gateway".into(),
        user: "alex".into(),
        startup: " uptime -p ".into(),
        ..Default::default()
    };
    assert_eq!(build(&p).unwrap().1, ["-l", "alex", "gateway", "uptime -p"]);
}

#[test]
fn protocol_info_preserves_existing_values() {
    let expectations = [
        (
            Kind::Ssh,
            "SSH",
            "Encrypted terminal on a server",
            22,
            true,
            false,
            false,
            false,
        ),
        (
            Kind::Telnet,
            "Telnet",
            "Unencrypted terminal for old devices",
            23,
            false,
            false,
            true,
            false,
        ),
        (
            Kind::Rsh,
            "Rsh",
            "Unencrypted remote shell for old Unix systems",
            514,
            false,
            false,
            true,
            false,
        ),
        (
            Kind::Xdmcp,
            "XDMCP",
            "Unix desktop with its login screen",
            177,
            false,
            false,
            true,
            false,
        ),
        (
            Kind::Rdp,
            "RDP",
            "Windows Remote Desktop",
            3389,
            false,
            false,
            false,
            false,
        ),
        (
            Kind::Vnc,
            "VNC",
            "Screen sharing with a VNC server",
            5900,
            false,
            false,
            true,
            false,
        ),
        (
            Kind::Ftp,
            "FTP",
            "Browse and transfer files over FTP",
            21,
            false,
            false,
            true,
            false,
        ),
        (
            Kind::Sftp,
            "SFTP",
            "Browse and transfer files over SSH",
            22,
            true,
            false,
            false,
            false,
        ),
        (
            Kind::Serial,
            "Serial",
            "Console on a COM port or USB adapter",
            0,
            false,
            false,
            true,
            false,
        ),
        (
            Kind::File,
            "File",
            "Open a folder in the file manager",
            0,
            false,
            false,
            false,
            true,
        ),
        (
            Kind::Local,
            "Shell",
            "Terminal on this computer",
            0,
            false,
            false,
            false,
            false,
        ),
        (
            Kind::Browser,
            "Browser",
            "Open a web page in your browser",
            0,
            false,
            false,
            false,
            true,
        ),
        (
            Kind::Mosh,
            "Mosh",
            "Terminal that survives roaming and bad networks",
            22,
            false,
            false,
            true,
            false,
        ),
        (
            Kind::AwsS3,
            "AWS S3",
            "Browse S3 buckets",
            0,
            false,
            false,
            true,
            false,
        ),
        (
            Kind::Wsl,
            "WSL",
            "Linux terminal on this computer",
            0,
            false,
            false,
            false,
            false,
        ),
        (
            Kind::LocalForward,
            "Local forwarding",
            "Reach a remote service through a port on this computer",
            22,
            true,
            true,
            false,
            false,
        ),
        (
            Kind::RemoteForward,
            "Remote forwarding",
            "Let the server reach a service on your side",
            22,
            true,
            true,
            false,
            false,
        ),
        (
            Kind::DynamicForward,
            "SOCKS proxy",
            "SOCKS proxy through the server",
            22,
            true,
            true,
            false,
            false,
        ),
    ];
    assert_eq!(Kind::ALL, expectations.map(|row| row.0));
    for (kind, label, about, port, ssh, tunnel, built_in, external) in expectations {
        let info = kind.info();
        assert_eq!(
            (
                info.label,
                info.about,
                info.default_port,
                info.ssh,
                info.tunnel,
                info.built_in,
                info.external
            ),
            (label, about, port, ssh, tunnel, built_in, external),
            "{kind:?}"
        );
        assert_eq!(kind.vault_name(), label);
    }
}
