//! The command line program.
use crate::{
    agent, agent_cli, askpass, auth,
    catalog::{Settings, Snapshot},
    import, protocol,
    protocol::{Kind, Profile},
    shellopen, team, vault,
};
use anyhow::{bail, ensure, Context, Result};
use std::{io::Read, path::Path};
pub fn main() {
    askpass::askpass();
    team::take_token();
    if let Err(e) = run() {
        eprintln!("{e:#}");
        std::process::exit(1)
    }
}
/// The position of the session called `name`. Imports can bring several with one name, and
/// `name#2` is the second of those.
pub fn find(profiles: &[Profile], name: &str) -> Result<usize> {
    let named = |name: &str| -> Vec<usize> {
        let all = profiles.iter().enumerate();
        all.filter(|(_, p)| p.name == name)
            .map(|(i, _)| i)
            .collect()
    };
    match named(name)[..] {
        [] => {}
        [i] => return Ok(i),
        ref all => bail!(
            "{} sessions are called {name}. Add #1 to #{} to choose one, in the order of list",
            all.len(),
            all.len()
        ),
    }
    let numbered = name
        .rsplit_once('#')
        .and_then(|(name, n)| Some((named(name), n.parse::<usize>().ok()?.checked_sub(1)?)));
    numbered
        .and_then(|(all, n)| all.get(n).copied())
        .with_context(|| format!("No session is called {name}"))
}
/// Refuse settings that the external program would ignore without a word.
fn external(p: &Profile) -> Result<()> {
    match p.kind {
        Kind::Ftp => {
            ensure!(
                !p.ftp_tls && !p.ftp_implicit,
                "This session requires encryption and the ftp program has none. Open it in \
                 Signalmast Terminals"
            );
            ensure!(
                !cfg!(windows) || matches!(p.port, 0 | 21),
                "The ftp program of Windows only connects to port 21, and this session uses port \
                 {}. Open it in Signalmast Terminals",
                p.port
            )
        }
        Kind::Rsh => ensure!(
            matches!(p.port, 0 | 513 | 514),
            "The rsh program only connects to its own port, and this session uses port {}. Open \
             it in Signalmast Terminals",
            p.port
        ),
        _ => {}
    }
    Ok(())
}
fn read_object() -> Result<String> {
    let mut b = String::new();
    std::io::stdin().take(1048576).read_to_string(&mut b)?;
    Ok(b)
}
fn run() -> Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| {
        a.get(i)
            .context("Missing argument. Run signalmast-cli help")
    };
    let op = a.first().map(String::as_str).unwrap_or("help");
    if op == "help" || op == "--help" {
        println!("signalmast-cli guide | config | configure SOURCE VAULT | list [FOLDER] | schema | get NAME | put [NAME] | set NAME | remove NAME | move OLD NEW | connect NAME | logins [NAME] | attach NAME LOGIN | detach NAME | import PATH | import-putty | import-ssh [CONFIG] | vault create/list/add/update/info/delete [ALIAS] | {}\nguide explains the work to an AI assistant. put reads a JSON profile on stdin. set reads only the fields that change. set, attach and detach also take a folder, such as Lab/. Use folder/name for nested sessions. NAME#2 is the second of several sessions with that name. move accepts a folder prefix. import reads MobaXterm.ini. import-ssh reads ~/.ssh/config by default. shared works with a list on signalmast-share.", crate::sharing_cli::HELP);
        return Ok(());
    }
    if op == "guide" {
        print!("{}", agent::guide("signalmast-cli"));
        return Ok(());
    }
    if op == "configure" {
        let s = Settings {
            source: arg(1)?.clone(),
            vault: arg(2)?.clone(),
        };
        s.check()?;
        Snapshot::read(&s.source)?;
        return s.save();
    }
    let s = Settings::read()?;
    match op {
        "config" => {
            println!("{}", serde_json::to_string(&s)?);
            return Ok(());
        }
        "schema" => {
            println!(
                "{}",
                serde_json::json!({
                    "kinds": Kind::ALL.iter().chain([&Kind::Plugin]).collect::<Vec<_>>(),
                    "profile": Profile::default(),
                    "shells": protocol::SHELLS,
                    "serial_parity": ["", "none", "even", "odd"],
                    "serial_flow": ["", "none", "hard", "soft"],
                })
            );
            return Ok(());
        }
        "vault" => return vault::cli(s.vault.into(), &a[1..]),
        "shared" => return crate::sharing_cli::run(s, &a[1..]),
        _ => {}
    }
    let read = Snapshot::read(&s.source);
    let mut snapshot = read.map_err(|e| anyhow::anyhow!(team::explain(&e)))?;
    let mut items = snapshot.profiles.clone();
    let mut told = serde_json::Map::new();
    let index = |name: &str| find(&snapshot.profiles, name);
    match op {
        "list" => {
            if let Some(folder) = a.get(1) {
                let rows = agent_cli::folder(&items, folder);
                ensure!(!rows.is_empty(), "No session is in {folder}");
                items = rows.into_iter().map(|i| items[i].clone()).collect()
            }
            println!("{}", serde_json::to_string(&items)?);
            return Ok(());
        }
        "logins" => return agent_cli::logins(&s, &items, a.get(1).map(String::as_str)),
        "set" => {
            let change = agent_cli::fields(&read_object()?)?;
            let rows = agent_cli::targets(&items, arg(1)?)?;
            agent_cli::set(&mut items, &rows, &change)?;
            told.insert("changed".into(), rows.len().into());
        }
        "attach" | "detach" => {
            let rows = agent_cli::targets(&items, arg(1)?)?;
            told = match op {
                "attach" => agent_cli::attach(&s, &mut items, rows, arg(2)?)?,
                _ => agent_cli::detach(&mut items, rows),
            }
        }
        "get" => {
            println!("{}", serde_json::to_string(&items[index(arg(1)?)?])?);
            return Ok(());
        }
        "remove" => {
            items.remove(index(arg(1)?)?);
        }
        "move" => {
            let from = arg(1)?;
            let to = arg(2)?;
            ensure!(!to.trim().is_empty() && !from.is_empty(), "Missing name");
            let mut changed = 0;
            for p in &mut items {
                if p.name == *from || p.name.starts_with(&format!("{from}/")) {
                    p.name = format!("{to}{}", &p.name[from.len()..]);
                    changed += 1
                }
            }
            if changed == 0 {
                items[index(from)?].name = to.clone()
            }
            // Imports can bring repeated names. A move must not add one.
            let names = |rows: &[Profile]| {
                let names: std::collections::HashSet<_> = rows.iter().map(|p| &p.name).collect();
                names.len()
            };
            ensure!(
                names(&items) >= names(&snapshot.profiles),
                "Duplicate name after move"
            )
        }
        "put" => {
            let value = agent_cli::fields(&read_object()?)?.into();
            let p: Profile = serde_json::from_value(value)?;
            ensure!(!p.name.trim().is_empty(), "Set a name");
            let same = items.iter().filter(|q| q.name == p.name).count();
            ensure!(
                a.len() > 1 || same < 2,
                "{same} sessions are called {0}. Use put {0}#1 to put {0}#{same} to choose one, \
                 in the order of list",
                p.name
            );
            for (_, message) in protocol::problems(&p) {
                eprintln!("This session cannot connect yet: {message}");
            }
            if let Some(name) = a.get(1) {
                items[index(name)?] = p
            } else if items.iter().any(|q| q.name == p.name) {
                let i = index(&p.name)?;
                items[i] = p
            } else {
                items.push(p)
            }
        }
        "import" | "import-putty" | "import-ssh" => {
            let (profiles, skipped) = match op {
                "import" => {
                    let report = import::report(Path::new(arg(1)?))?;
                    for l in &report.left {
                        eprintln!("{}: {}", l.name, l.reason)
                    }
                    if !report.macros.is_empty() {
                        eprintln!(
                            "Import the {} macros in the desktop app",
                            report.macros.len()
                        )
                    }
                    let skipped = report.skipped();
                    (report.profiles, skipped)
                }
                "import-putty" => import::putty()?,
                _ => match a.get(1) {
                    Some(path) => import::ssh_config(Path::new(path))?,
                    None => import::ssh_config(&import::ssh_config_path()?)?,
                },
            };
            for p in profiles {
                if !items.iter().any(|q| {
                    p.name == q.name
                        && p.kind == q.kind
                        && p.host == q.host
                        && p.port == q.port
                        && p.user == q.user
                }) {
                    items.push(p)
                }
            }
            eprintln!("Skipped {skipped} unsupported entries");
            let mut names = std::collections::HashMap::new();
            for p in &items {
                *names.entry(&p.name).or_insert(0) += 1
            }
            let double = names.values().filter(|n| **n > 1).count();
            if double > 0 {
                eprintln!(
                    "{double} names are used more than once. Add #1, #2 to the name to choose one"
                )
            }
        }
        "connect" => {
            let mut p = items[index(arg(1)?)?].clone();
            external(&p)?;
            let mut access = auth::Access::default();
            if !p.login.is_empty() {
                ensure!(!matches!(p.kind,Kind::Rdp|Kind::Vnc|Kind::Ftp|Kind::AwsS3|Kind::Mosh|Kind::Plugin),"Open this session in Signalmast Terminals. External clients cannot receive a vault login safely");
                let mut v = vault::Vault::new(s.vault.into());
                let password = zeroize::Zeroizing::new(rpassword::prompt_password(format!(
                    "Unlock {} for {} (vault password): ",
                    p.login, p.host
                ))?);
                v.unlock(&password)?;
                let item = zeroize::Zeroizing::new(if v.protected(&p.login) {
                    rpassword::prompt_password("Item password: ")?
                } else {
                    String::new()
                });
                let c = v.get(&p.login, &item)?;
                access = auth::apply(&mut p, c)?;
            }
            if matches!(p.kind, Kind::File | Kind::Browser) {
                return shellopen::open(&p);
            }
            let (exe, args) = protocol::command(&p)?;
            // Only the desktop app has the built-in clients.
            let exe = protocol::installed(p.kind, &exe)?;
            let vars = askpass::password_env_for(&p, &exe, &args, access.password)?;
            let status = std::process::Command::new(exe)
                .args(args)
                .envs(vars)
                .status()?;
            ensure!(status.success(), "Client exited with {status}");
            return Ok(());
        }
        _ => bail!("Unknown command. Run signalmast-cli help"),
    }
    let saved = snapshot.write(&s.source, items);
    saved.map_err(|e| anyhow::anyhow!(team::explain(&e)))?;
    agent::tell(&s.source);
    told.insert("sessions".into(), snapshot.profiles.len().into());
    println!("{}", serde_json::Value::from(told));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sessions_with_one_name_can_be_told_apart() {
        let named = |name: &str| Profile {
            name: name.into(),
            ..Default::default()
        };
        let all = ["Web", "Db", "Web", "Db#2"].map(named);
        assert_eq!(find(&all, "Db").unwrap(), 1);
        assert_eq!(find(&all, "Web#1").unwrap(), 0);
        assert_eq!(find(&all, "Web#2").unwrap(), 2);
        // A real name goes before a number.
        assert_eq!(find(&all, "Db#2").unwrap(), 3);
        let e = find(&all, "Web").unwrap_err().to_string();
        assert!(e.contains("#1 to #2"), "{e}");
        for missing in ["Web#0", "Web#3", "Web#x", "None"] {
            assert!(find(&all, missing).is_err(), "{missing}");
        }
    }
}
