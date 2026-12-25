//! Quick connect. Turns what people paste or remember, an address, a URL or an ssh command,
//! into a session, and always shows how it was understood.
use super::*;
use std::net::Ipv6Addr;

const PASSWORD: &str =
    "Remove the password from the address. Signalmast asks for it, or takes it from the vault.";

fn kind(word: &str) -> Option<Kind> {
    Some(match word.to_ascii_lowercase().as_str() {
        "ssh" => Kind::Ssh,
        "sftp" => Kind::Sftp,
        "rdp" => Kind::Rdp,
        "vnc" => Kind::Vnc,
        "telnet" => Kind::Telnet,
        "ftp" | "ftps" => Kind::Ftp,
        "mosh" => Kind::Mosh,
        "rsh" => Kind::Rsh,
        "s3" => Kind::AwsS3,
        "xdmcp" => Kind::Xdmcp,
        "serial" => Kind::Serial,
        _ => return None,
    })
}
fn number(text: &str) -> Result<u16, String> {
    text.parse::<u16>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("\"{text}\" is not a port. Use a number from 1 to 65535."))
}
/// Split on spaces. Quotes keep a path with spaces together.
fn words(text: &str) -> Result<Vec<String>, String> {
    let (mut out, mut word, mut quoted, mut started) = (vec![], String::new(), false, false);
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    out.push(std::mem::take(&mut word));
                }
                started = false
            }
            c => {
                word.push(c);
                started = true
            }
        }
    }
    if quoted {
        return Err("Close the quotation mark.".into());
    }
    if started {
        out.push(word)
    }
    Ok(out)
}
/// Fill user, host and port from `[user@]host[:port]`.
fn address(p: &mut Profile, text: &str) -> Result<(), String> {
    let host = match text.rsplit_once('@') {
        Some((user, host)) => {
            if user.contains(':') {
                return Err(PASSWORD.into());
            }
            if user.is_empty() {
                return Err("Enter a user name before the @.".into());
            }
            p.user = user.into();
            host
        }
        None => text,
    };
    let (host, port) = if host.parse::<Ipv6Addr>().is_ok() {
        (host, None)
    } else if let Some(rest) = host.strip_prefix('[') {
        let (name, tail) = rest
            .split_once(']')
            .ok_or("Close the IPv6 address with ].")?;
        let port = match tail {
            "" => None,
            t => Some(
                t.strip_prefix(':')
                    .ok_or("Write the port after the bracket, like [::1]:22.")?,
            ),
        };
        name.parse::<Ipv6Addr>()
            .map_err(|_| format!("\"{name}\" is not an IPv6 address."))?;
        (name, port)
    } else if host.matches(':').count() > 1 && !host.contains("::") {
        return Err("Put an IPv6 address in brackets, like [2001:db8::1]:22.".into());
    } else {
        // VNC viewers also write host::port.
        match host.split_once(':') {
            Some((h, port)) => (h, Some(port.strip_prefix(':').unwrap_or(port))),
            None => (host, None),
        }
    };
    p.host = host.into();
    if let Some(port) = port {
        p.port = match port.parse::<u16>() {
            // A small number after a VNC host is a display.
            Ok(n) if p.kind == Kind::Vnc && n < 100 => 5900 + n,
            _ => number(port)?,
        };
    }
    Ok(())
}
fn url(text: &str, scheme: &str, rest: &str) -> Result<Profile, String> {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if matches!(scheme, "http" | "https") {
        if authority.contains('@') {
            return Err("Remove the user name and password from the web address.".into());
        }
        return Ok(Profile {
            kind: Kind::Browser,
            host: text.into(),
            ..Default::default()
        });
    }
    let kind = kind(scheme)
        .filter(|k| *k != Kind::Serial)
        .ok_or_else(|| {
            format!("Signalmast cannot open {scheme}:// addresses. Try ssh, sftp, ftp, rdp, vnc, telnet or https.")
        })?;
    let mut p = Profile {
        kind,
        ftp_tls: scheme == "ftps",
        ..Default::default()
    };
    if kind == Kind::AwsS3 {
        p.host = rest.trim_end_matches('/').into();
        return Ok(p);
    }
    let path = &rest[authority.len()..];
    // Check the user part first, so the message about a password wins.
    address(&mut p, authority)?;
    p.ftp_implicit = p.ftp_tls && p.port == crate::ftp::IMPLICIT_PORT;
    if !matches!(path, "" | "/") {
        return Err("Remove the part after the host. Open the folder after connecting.".into());
    }
    Ok(p)
}
fn command(kind: Kind, args: &[String]) -> Result<Profile, String> {
    let mut p = Profile {
        kind,
        ..Default::default()
    };
    let ssh = matches!(kind, Kind::Ssh | Kind::Sftp | Kind::Mosh);
    let mut target = None;
    let mut port = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if ssh && arg.starts_with('-') {
            let (flag, joined) = arg.split_at(arg.len().min(2));
            let mut value = || {
                if joined.is_empty() {
                    it.next()
                        .cloned()
                        .ok_or_else(|| format!("{flag} needs a value."))
                } else {
                    Ok(joined.to_owned())
                }
            };
            match flag {
                "-p" | "-P" => port = Some(number(&value()?)?),
                "-l" => p.user = value()?,
                "-i" => p.identity = value()?,
                "-J" => p.jump = value()?,
                "-X" | "-Y" if joined.is_empty() => p.x11 = true,
                "-A" if joined.is_empty() => p.agent = true,
                "-C" if joined.is_empty() => p.compression = true,
                "-4" if joined.is_empty() => p.ipv4_only = true,
                _ => {
                    return Err(format!(
                        "Quick connect does not know {arg}. Use New session for more options."
                    ))
                }
            }
        } else if target.is_none() {
            target = Some(arg)
        } else if !ssh && port.is_none() {
            port = Some(number(arg)?)
        } else {
            return Err(format!("Remove \"{arg}\", or use New session."));
        }
    }
    let target = target.ok_or("Enter a host name.")?;
    let user = std::mem::take(&mut p.user);
    address(&mut p, target)?;
    if p.user.is_empty() {
        p.user = user
    }
    if let Some(n) = port {
        p.port = n
    }
    Ok(p)
}
/// COM3, COM3:9600, COM3 9600 or /dev/ttyUSB0 9600
fn serial(args: &[&str]) -> Option<Result<Profile, String>> {
    let first = args.first()?;
    let (device, joined) = match first.split_once([':', ',']) {
        Some((d, b)) => (d, Some(b)),
        None => (*first, None),
    };
    let upper = device.to_ascii_uppercase();
    let com = upper
        .strip_prefix("COM")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if !com && !device.starts_with("/dev/") {
        return None;
    }
    let baud = joined.or(args.get(1).copied());
    let extra = args.len() > if joined.is_some() { 1 } else { 2 };
    Some(match baud.map(str::parse::<u32>) {
        _ if extra => Err("Enter a port and a speed, like COM3 9600.".into()),
        Some(Err(_)) => Err("Enter the speed as a number, like COM3 9600.".into()),
        baud => Ok(Profile {
            kind: Kind::Serial,
            host: if com { upper } else { device.into() },
            baud: baud.and_then(Result::ok).unwrap_or(0),
            ..Default::default()
        }),
    })
}
pub fn parse(text: &str) -> Result<Profile, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Enter an address.".into());
    }
    if text.len() > 2048 || text.chars().any(char::is_control) {
        return Err("Enter one address on one line.".into());
    }
    let p = if let Some((scheme, rest)) = text.split_once("://") {
        url(text, &scheme.to_ascii_lowercase(), rest)?
    } else {
        let args = words(text)?;
        let plain: Vec<_> = args.iter().map(String::as_str).collect();
        if let Some(p) = serial(&plain) {
            p?
        } else if let Some(k) = kind(&args[0]).filter(|_| args.len() > 1) {
            if k == Kind::Serial {
                serial(&plain[1..])
                    .unwrap_or_else(|| Err("Enter a serial port, like COM3 9600.".into()))?
            } else {
                command(k, &args[1..])?
            }
        } else {
            if args.len() > 1 {
                return Err(format!(
                    "Start with a session type, like \"ssh {}\".",
                    args[0]
                ));
            }
            let mut p = Profile::default();
            address(&mut p, &args[0])?;
            p
        }
    };
    check(&p)?;
    Ok(p)
}
// Reuse the rules that guard the real command line. RDP on Linux also looks for an installed
// client there, so check only its address.
fn check(p: &Profile) -> Result<(), String> {
    if matches!(p.kind, Kind::File | Kind::Browser) {
        return shellopen::check(p).map_err(|e| format!("{e}."));
    }
    // The command line of these is for signalmast-cli, which needs other programs.
    if p.kind.built_in() {
        return protocol::validate(p).map_err(|e| format!("{e}."));
    }
    let mut probe = p.clone();
    if p.kind == Kind::Rdp {
        probe.kind = Kind::Telnet;
        if p.user.starts_with('-') || p.user.chars().any(char::is_control) {
            return Err("Check the user name.".into());
        }
    }
    protocol::startable(&probe).map_err(|e| format!("{e}."))
}
pub fn describe(p: &Profile) -> String {
    let port = if p.port == 0 {
        p.default_port()
    } else {
        p.port
    };
    match p.kind {
        Kind::Browser => format!("Open {} in your browser", p.host),
        Kind::Serial => format!(
            "Serial   {}   {} baud",
            p.host,
            if p.baud == 0 { 115200 } else { p.baud }
        ),
        Kind::AwsS3 => format!("S3   {}", p.host),
        k => {
            let mut s = format!("{}   {}", k.label(), p.host);
            if !p.user.is_empty() {
                s += &format!("   as {}", p.user)
            }
            s += &format!("   port {port}");
            if !p.jump.is_empty() {
                s += &format!("   via {}", p.jump)
            }
            if p.ftp_tls {
                s += "   with TLS"
            }
            s
        }
    }
}
type Parsed = (String, Result<Profile, String>);
#[derive(Default)]
pub struct Quick {
    pub text: String,
    parsed: Option<Parsed>,
}
impl Quick {
    fn result(&mut self) -> &Result<Profile, String> {
        if self.parsed.as_ref().is_none_or(|(t, _)| *t != self.text) {
            self.parsed = Some((self.text.clone(), parse(&self.text)));
        }
        &self.parsed.as_ref().unwrap().1
    }
}
impl App {
    /// The address field, its interpretation and earlier addresses. Used in the sidebar and
    /// on the home page.
    pub fn quick_field(&mut self, ui: &mut egui::Ui, home: bool) {
        let mut q = std::mem::take(if home {
            &mut self.find
        } else {
            &mut self.quick
        });
        let hint = if home {
            "user@host, rdp://host, telnet host 23, COM3…"
        } else {
            "Quick connect"
        };
        let mut go = false;
        let mut field = egui::Id::NULL;
        let mut picked = None;
        ui.horizontal(|ui| {
            let button = if home { 84. } else { 34. };
            let r = ui.add_sized(
                [
                    ui.available_width() - button - 6.,
                    if home { 32. } else { 26. },
                ],
                egui::TextEdit::singleline(&mut q.text)
                    .hint_text(hint)
                    .vertical_align(egui::Align::Center)
                    .margin(egui::Margin::symmetric(8, 4)),
            );
            r.widget_info(|| {
                let mut info = egui::WidgetInfo::text_edit(true, "", q.text.as_str());
                info.label = Some(
                    if home {
                        "Address to connect to"
                    } else {
                        "Quick connect"
                    }
                    .into(),
                );
                info
            });
            if !home && self.quick_focus {
                r.request_focus();
                self.quick_focus = false
            }
            field = r.id;
            go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            go |= if home {
                ui.add_sized([button, 32.], egui::Button::new("Connect"))
                    .clicked()
            } else {
                let b = ui.add_sized([button, 26.], egui::Button::new("Go"));
                b.on_hover_text("Connect. A plain host name uses SSH.")
                    .clicked()
            };
            let popup = ui.make_persistent_id(("quick history", home));
            let typed = q.text.trim().to_lowercase();
            let earlier: Vec<_> = self
                .quick_history
                .iter()
                .filter(|h| h.to_lowercase().contains(&typed) && h.trim() != q.text.trim())
                .take(6)
                .cloned()
                .collect();
            if !earlier.is_empty() && (r.gained_focus() || r.changed()) {
                ui.memory_mut(|m| m.open_popup(popup))
            }
            // Leaving with the keyboard closes the list. A press on the list must not.
            let left = r.lost_focus() && !ui.input(|i| i.pointer.any_down());
            if earlier.is_empty() || go || left {
                ui.memory_mut(|m| {
                    if m.is_popup_open(popup) {
                        m.close_popup()
                    }
                })
            }
            egui::popup_below_widget(
                ui,
                popup,
                &r,
                egui::PopupCloseBehavior::CloseOnClick,
                |ui| {
                    ui.small("Earlier in this run");
                    for h in &earlier {
                        if ui.selectable_label(false, h).clicked() {
                            picked = Some(h.clone())
                        }
                    }
                },
            );
        });
        if let Some(h) = picked {
            q.text = h
        }
        if !q.text.trim().is_empty() {
            let (text, color) = match q.result() {
                Ok(p) => (describe(p), appearance::accent(ui)),
                Err(e) => (e.clone(), ui.visuals().warn_fg_color),
            };
            ui.add(egui::Label::new(RichText::new(text).small().color(color)).wrap());
        }
        if go && !q.text.trim().is_empty() {
            if let Ok(p) = q.result().clone() {
                let text = q.text.trim().to_owned();
                self.quick_history.retain(|h| *h != text);
                self.quick_history.insert(0, text);
                self.quick_history.truncate(20);
                q.text.clear();
                self.launch(p)
            } else {
                // Typing continues here and not in the terminal.
                ui.memory_mut(|m| m.request_focus(field))
            }
        }
        *(if home {
            &mut self.find
        } else {
            &mut self.quick
        }) = q;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn ok(text: &str) -> (Kind, String, String, u16) {
        let p = parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        (p.kind, p.user, p.host, p.port)
    }
    fn row(k: Kind, user: &str, host: &str, port: u16) -> (Kind, String, String, u16) {
        (k, user.into(), host.into(), port)
    }
    #[test]
    fn understands_common_addresses() {
        assert_eq!(ok("web01"), row(Kind::Ssh, "", "web01", 0));
        assert_eq!(ok("al@web01:2222"), row(Kind::Ssh, "al", "web01", 2222));
        assert_eq!(
            ok("ssh al@web01 -p 2222"),
            row(Kind::Ssh, "al", "web01", 2222)
        );
        assert_eq!(
            ok("ssh -p2222 -l al web01"),
            row(Kind::Ssh, "al", "web01", 2222)
        );
        assert_eq!(ok("rdp://desk"), row(Kind::Rdp, "", "desk", 0));
        assert_eq!(
            ok(r"rdp://LAB\al@desk:3390"),
            row(Kind::Rdp, r"LAB\al", "desk", 3390)
        );
        assert_eq!(ok("vnc://desk:1"), row(Kind::Vnc, "", "desk", 5901));
        assert_eq!(ok("vnc desk::5905"), row(Kind::Vnc, "", "desk", 5905));
        assert_eq!(ok("telnet sw1 23"), row(Kind::Telnet, "", "sw1", 23));
        assert_eq!(ok("SFTP://al@files/"), row(Kind::Sftp, "al", "files", 0));
        assert_eq!(ok("ftp://files:2121"), row(Kind::Ftp, "", "files", 2121));
        assert!(parse("ftps://files").unwrap().ftp_tls);
        assert!(!parse("ftps://files").unwrap().ftp_implicit);
        assert!(parse("ftps://files:990").unwrap().ftp_implicit);
        assert_eq!(
            ok("https://example.net/a?b=1"),
            row(Kind::Browser, "", "https://example.net/a?b=1", 0)
        );
    }
    #[test]
    fn ipv6_with_and_without_port() {
        assert_eq!(ok("al@[::1]:2222"), row(Kind::Ssh, "al", "::1", 2222));
        assert_eq!(ok("[2001:db8::1]"), row(Kind::Ssh, "", "2001:db8::1", 0));
        assert_eq!(ok("2001:db8::1"), row(Kind::Ssh, "", "2001:db8::1", 0));
        assert_eq!(ok("rdp://[::1]"), row(Kind::Rdp, "", "::1", 0));
        assert!(parse("[::1").is_err());
        assert!(parse("[host]:22").is_err());
        assert!(parse("1:2:3:4").unwrap_err().contains("brackets"));
    }
    #[test]
    fn ssh_options_map_to_the_profile() {
        let p = parse(r#"ssh -A -C -i "C:\my keys\id" -J al@gate web01"#).unwrap();
        assert!(p.agent && p.compression);
        assert_eq!(p.identity, r"C:\my keys\id");
        assert_eq!(p.jump, "al@gate");
        // The built-in client has no trouble with a key that the mosh program cannot use.
        let p = parse(r#"mosh -i "C:\my keys\id" web01"#).unwrap();
        assert_eq!(
            (p.kind, p.identity.as_str()),
            (Kind::Mosh, r"C:\my keys\id")
        );
        assert!(parse("ssh -oProxyCommand=calc web01").is_err());
        assert!(parse("ssh web01 rm").is_err());
        assert!(parse("ssh web01 -p").is_err());
        let p = parse(r"mosh -i C:\keys\id al@web01").unwrap();
        assert_eq!((p.kind, p.identity.as_str()), (Kind::Mosh, r"C:\keys\id"));
        assert_eq!(ok("xdmcp unix1"), row(Kind::Xdmcp, "", "unix1", 0));
        // A host named like a session type still works.
        assert_eq!(ok("ssh"), row(Kind::Ssh, "", "ssh", 0));
    }
    #[test]
    fn passwords_are_refused_without_repeating_them() {
        for text in [
            "ssh://al:hunter2@web01",
            "al:hunter2@web01",
            "ftp://al:hunter2@files/path",
            "ssh al:hunter2@web01",
            "https://al:hunter2@example.net",
        ] {
            let e = parse(text).unwrap_err();
            assert!(e.contains("password"), "{text}: {e}");
            assert!(!e.contains("hunter2"));
        }
    }
    #[test]
    fn bad_input_gets_a_reason() {
        for text in [
            "",
            "web01:0",
            "web01:99999",
            "gopher://web01",
            "sftp://web01/etc",
            "web01 extra",
            "-V",
            "ssh ssh://web01",
            "a\nb",
            "telnet",
            "com3 fast",
        ] {
            // "telnet" alone is a host name and the only valid entry here.
            assert_eq!(parse(text).is_ok(), text == "telnet", "{text}");
        }
    }
    #[cfg(windows)]
    #[test]
    fn serial_ports() {
        let p = parse("com3").unwrap();
        assert_eq!((p.kind, p.host.as_str(), p.baud), (Kind::Serial, "COM3", 0));
        assert_eq!(parse("COM12:9600").unwrap().baud, 9600);
        assert_eq!(parse("serial com4 19200").unwrap().baud, 19200);
        assert_eq!(ok("comet"), row(Kind::Ssh, "", "comet", 0));
    }
}
