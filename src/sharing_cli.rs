//! `signalmast-cli shared`: a shared session list without the desktop.
use crate::{
    appearance::Local,
    catalog::{Settings, Snapshot},
    store,
    team::{self, Change, Role},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use std::io::{IsTerminal, Read, Write};
use zeroize::Zeroizing;

pub const HELP: &str = "shared status | join URL | leave | history | restore ID | people | add NAME ROLE [--key-file PATH] | role NAME ROLE | key NAME [--key-file PATH] | remove NAME";

fn role(text: &str) -> Result<Role> {
    serde_json::from_value(json!(text)).context("Choose the role read, edit or admin")
}
/// Never as an argument, which other programs can read.
fn typed_key() -> Result<Zeroizing<String>> {
    let text = if std::io::stdin().is_terminal() {
        Zeroizing::new(rpassword::prompt_password("Access key: ")?)
    } else {
        let mut s = Zeroizing::new(String::new());
        std::io::stdin().take(4096).read_to_string(&mut s)?;
        s
    };
    let key = text.trim();
    ensure!(!key.is_empty(), "Give the access key on stdin");
    Ok(Zeroizing::new(key.to_owned()))
}
pub fn run(mut s: Settings, args: &[String]) -> Result<()> {
    let mut words: Vec<&str> = args.iter().map(String::as_str).collect();
    let file = match words.iter().position(|w| *w == "--key-file") {
        Some(i) => {
            ensure!(i + 2 == words.len(), "--key-file PATH comes last");
            let path = words[i + 1];
            words.truncate(i);
            Some(path)
        }
        None => None,
    };
    if let ["join", url] = words[..] {
        let source = team::address(url)?;
        let key = typed_key()?;
        let (list, me) =
            team::join(&source, &key).map_err(|e| anyhow::anyhow!(team::explain(&e)))?;
        if !crate::catalog::remote(&s.source) {
            let mut local = Local::read();
            local.own_list = s.source.clone();
            local.save()?
        }
        // The key first, so that a failure leaves the list of before.
        team::set_key(&source, &key, true)?;
        s.source = source.clone();
        s.save()?;
        if !team::CAN_REMEMBER {
            eprintln!(
                "Set SIGNALMAST_TOKEN to the key for later commands. This computer cannot keep it."
            )
        }
        println!(
            "{}",
            json!({"list": source, "name": me.map(|m| m.name), "sessions": list.profiles.len()})
        );
        return Ok(());
    }
    if let ["leave"] = words[..] {
        s.source = match Local::read().own_list.as_str() {
            "" => store::file("sessions.json").display().to_string(),
            own => own.to_owned(),
        };
        s.save()?;
        team::forget_key()?;
        println!("{}", json!({ "list": s.source }));
        return Ok(());
    }
    ensure!(
        crate::catalog::remote(&s.source),
        "This computer does not use a shared list. Run signalmast-cli shared join URL"
    );
    let source = s.source.as_str();
    let done = (|| {
        let change = match words[..] {
            [] | ["status"] => {
                let me = team::me(source)?;
                let me = me.map(|m| json!({"name": m.name, "role": m.role}));
                println!("{}", json!({"list": source, "you": me}));
                return Ok(());
            }
            ["history"] => {
                let rows = team::history(source)?;
                let rows = rows.iter().map(|v| {
                    json!({
                        "id": v.id, "time": v.time, "by": v.by, "sessions": v.sessions,
                        "added": v.added, "changed": v.changed, "removed": v.removed,
                        "names": v.names,
                    })
                });
                println!("{}", rows.collect::<serde_json::Value>());
                return Ok(());
            }
            ["restore", id] => {
                team::restore(source, id.parse().context("ID is a number")?)?;
                let now = Snapshot::read(source)?;
                println!("{}", json!({ "sessions": now.profiles.len() }));
                return Ok(());
            }
            ["people"] => {
                let rows = team::people(source)?;
                let rows = rows
                    .iter()
                    .map(|p| json!({"name": p.name, "role": p.role, "seen": p.seen}));
                println!("{}", rows.collect::<serde_json::Value>());
                return Ok(());
            }
            ["add", name, r] => Change::Add {
                name: name.into(),
                role: role(r)?,
            },
            ["role", name, r] => Change::Role {
                name: name.into(),
                role: role(r)?,
            },
            ["key", name] => Change::Key { name: name.into() },
            ["remove", name] => Change::Remove { name: name.into() },
            _ => bail!("{HELP}"),
        };
        let makes_key = matches!(change, Change::Add { .. } | Change::Key { .. });
        // A key in a pipe ends up in logs and in the answers of AI tools.
        ensure!(
            !makes_key || file.is_some() || std::io::stdout().is_terminal(),
            "Add --key-file PATH. The new access key goes only to a terminal or a file"
        );
        let out = match file.filter(|_| makes_key) {
            // Before the change, so that no key is made and then lost.
            Some(path) => Some(
                signalmast_core::private::keep(std::path::Path::new(path))
                    .with_context(|| format!("Cannot create {path}"))?,
            ),
            None => None,
        };
        let key = match team::change(source, &change) {
            Ok(key) => key,
            Err(e) => {
                if let (Some(_), Some(path)) = (out, file) {
                    let _ = std::fs::remove_file(path);
                }
                return Err(e);
            }
        };
        match (key, out) {
            (Some(key), Some(mut f)) => {
                f.write_all(key.as_bytes())?;
                println!("{}", json!({ "key_file": file }))
            }
            (Some(key), None) => {
                eprintln!("The access key. It is not shown again:");
                println!("{}", key.as_str())
            }
            _ => println!("{}", json!({ "done": true })),
        }
        Ok(())
    })();
    done.map_err(|e| anyhow::anyhow!(team::explain(&e)))
}
