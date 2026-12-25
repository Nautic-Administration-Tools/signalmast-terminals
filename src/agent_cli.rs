//! Commands of `signalmast-cli` that suit an assistant: change a few fields of one session or a whole
//! folder, and attach logins without seeing what is in them.
use crate::{
    agent::{self, Answer, Request},
    catalog::Settings,
    cli,
    protocol::{self, Kind, Profile},
    vault,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Map, Value};
use std::io::IsTerminal;
use zeroize::Zeroizing;

/// The fields that were given, checked for typing mistakes.
pub fn fields(text: &str) -> Result<Map<String, Value>> {
    // Some programs put a mark before UTF-8 text.
    let value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    let Value::Object(given) = value else {
        bail!("Expected a JSON object")
    };
    let known = serde_json::to_value(Profile::default())?;
    for k in given.keys() {
        ensure!(known.get(k).is_some(), "Unknown profile field {k}")
    }
    Ok(given)
}
/// The positions of the sessions in a folder, also those in folders below it.
pub fn folder(rows: &[Profile], name: &str) -> Vec<usize> {
    let start = format!("{}/", name.trim_end_matches('/'));
    let inside = rows
        .iter()
        .enumerate()
        .filter(|(_, p)| p.name.starts_with(&start));
    inside.map(|(i, _)| i).collect()
}
/// One session, or all sessions of a folder. `Lab/` is always the folder.
pub fn targets(rows: &[Profile], name: &str) -> Result<Vec<usize>> {
    let inside = folder(rows, name);
    if name.ends_with('/') {
        ensure!(!inside.is_empty(), "No session is in {name}");
        return Ok(inside);
    }
    if rows.iter().any(|p| p.name == name) {
        ensure!(
            inside.is_empty(),
            "{name} is a session and a folder. Use {name}#1 for the session or {name}/ for the \
             folder"
        );
    } else if !inside.is_empty() {
        return Ok(inside);
    }
    Ok(vec![cli::find(rows, name)?])
}
fn merged(p: &Profile, change: &Map<String, Value>) -> Result<Profile> {
    let mut all = serde_json::to_value(p)?;
    if p.kind == Kind::Plugin {
        // The catalog writes these two in another way for older versions.
        all["kind"] = serde_json::to_value(Kind::Plugin)?;
        all["host"] = p.host.clone().into();
    }
    for (k, v) in change {
        all[k] = v.clone()
    }
    Ok(serde_json::from_value(all)?)
}
pub fn set(rows: &mut [Profile], at: &[usize], change: &Map<String, Value>) -> Result<()> {
    ensure!(!change.is_empty(), "Give the fields to change on stdin");
    if let Some(name) = change.get("name") {
        let name = name.as_str().context("The name is text")?;
        ensure!(!name.trim().is_empty(), "Set a name");
        ensure!(at.len() == 1, "Use move to rename a folder");
        ensure!(
            rows[at[0]].name == name || rows.iter().all(|p| p.name != name),
            "Another session is called {name}"
        );
    }
    for &i in at {
        rows[i] = merged(&rows[i], change)?;
        for (_, message) in protocol::problems(&rows[i]) {
            eprintln!("{} cannot connect yet: {message}", rows[i].name);
        }
    }
    Ok(())
}
/// The desktop knows the open vault. In a terminal the user can type the password instead.
fn look(s: &Settings, login: Option<&str>, sessions: Vec<Profile>) -> Result<Answer> {
    let request = Request::Logins {
        vault: s.vault.clone(),
        login: login.map(str::to_owned),
        sessions,
    };
    if let Some(a) = agent::ask(&agent::place(), &request)? {
        return Ok(a);
    }
    ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        "Open Signalmast Terminals and run this again. It asks the user to unlock the vault"
    );
    let mut v = vault::Vault::new(s.vault.clone().into());
    let password = rpassword::prompt_password("Master password or PIN of the vault: ")?;
    v.unlock(&Zeroizing::new(password))?;
    let Request::Logins { sessions, .. } = request else {
        unreachable!()
    };
    Ok(agent::answer(&v, login, &sessions))
}
pub fn logins(s: &Settings, rows: &[Profile], session: Option<&str>) -> Result<()> {
    let session = session.map(|name| anyhow::Ok(rows[cli::find(rows, name)?].clone()));
    let a = look(s, None, session.transpose()?.into_iter().collect())?;
    println!("{}", serde_json::to_string(&a.logins)?);
    Ok(())
}
pub fn attach(
    s: &Settings,
    rows: &mut [Profile],
    at: Vec<usize>,
    login: &str,
) -> Result<Map<String, Value>> {
    ensure!(!login.is_empty(), "Name the login. detach takes it away");
    let sessions: Vec<_> = at.iter().map(|&i| rows[i].clone()).collect();
    let a = look(s, Some(login), sessions)?;
    ensure!(a.problems.len() == at.len(), "Update Signalmast Terminals");
    let (mut done, mut skipped) = (vec![], vec![]);
    for (i, problem) in at.into_iter().zip(a.problems) {
        match problem {
            None => {
                rows[i].login = login.into();
                done.push(&rows[i].name)
            }
            Some(why) => skipped.push((&rows[i].name, why)),
        }
    }
    if let (true, Some((_, why))) = (done.is_empty(), skipped.first()) {
        bail!("No session can use {login}: {why}")
    }
    let skipped = skipped
        .iter()
        .map(|(name, why)| json!({"name": name, "reason": why}));
    let mut told = Map::new();
    told.insert("attached".into(), json!(done));
    told.insert("skipped".into(), skipped.collect());
    Ok(told)
}
pub fn detach(rows: &mut [Profile], at: Vec<usize>) -> Map<String, Value> {
    let mut done = vec![];
    for i in at {
        if !std::mem::take(&mut rows[i].login).is_empty() {
            done.push(rows[i].name.clone())
        }
    }
    Map::from_iter([("detached".into(), json!(done))])
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rows() -> Vec<Profile> {
        let named = |name: &str| Profile {
            name: name.into(),
            host: "example.invalid".into(),
            login: "ops".into(),
            ..Default::default()
        };
        [
            "Lab",
            "Lab/Web",
            "Lab/In/Db",
            "Labs/Web",
            "Home/A",
            "Home/B",
        ]
        .map(named)
        .into()
    }
    #[test]
    fn a_name_means_a_session_or_a_folder() {
        let r = rows();
        assert_eq!(targets(&r, "Lab/").unwrap(), [1, 2]);
        assert_eq!(targets(&r, "Lab#1").unwrap(), [0]);
        assert_eq!(targets(&r, "Home").unwrap(), [4, 5]);
        assert_eq!(targets(&r, "Lab/Web").unwrap(), [1]);
        for wrong in ["Lab", "La", "None/", "", "/"] {
            assert!(targets(&r, wrong).is_err(), "{wrong}");
        }
    }
    #[test]
    fn set_changes_only_what_is_given() {
        let mut r = rows();
        let all = |text: &str| fields(text).unwrap();
        set(&mut r, &[1, 2], &all("\u{feff}{\"keepalive\":30}")).unwrap();
        assert_eq!(
            (r[1].keepalive, r[2].keepalive, r[3].keepalive),
            (30, 30, 0)
        );
        assert_eq!(
            (r[1].login.as_str(), r[1].host.as_str()),
            ("ops", "example.invalid")
        );
        set(&mut r, &[1], &all(r#"{"name":"Lab/New"}"#)).unwrap();
        assert_eq!(r[1].name, "Lab/New");
        let before = serde_json::to_string(&r).unwrap();
        for (at, wrong) in [
            (&[1][..], r#"{"name":"Home/A"}"#),
            (&[1], r#"{"name":" "}"#),
            (&[1, 2], r#"{"name":"X"}"#),
            (&[1], r#"{"port":"many"}"#),
            (&[1], "{}"),
        ] {
            assert!(set(&mut r, at, &all(wrong)).is_err(), "{wrong}");
        }
        assert_eq!(serde_json::to_string(&r).unwrap(), before);
        assert!(fields(r#"{"hots":"x"}"#).is_err() && fields("[]").is_err());
    }
    #[test]
    fn set_keeps_a_session_of_a_plugin() {
        let p = Profile {
            name: "Box".into(),
            kind: Kind::Plugin,
            plugin: "org.example.containers/docker".into(),
            host: "web-1".into(),
            ..Default::default()
        };
        for (text, host) in [
            (r#"{"notes":"x"}"#, "web-1"),
            (r#"{"host":"web-2"}"#, "web-2"),
        ] {
            let q = merged(&p, &fields(text).unwrap()).unwrap();
            assert_eq!((q.kind, q.host.as_str()), (Kind::Plugin, host));
        }
    }
    #[test]
    fn detach_tells_which_sessions_changed() {
        let mut r = rows();
        r[1].login.clear();
        assert_eq!(detach(&mut r, vec![1, 2])["detached"], json!(["Lab/In/Db"]));
        assert_eq!(r[0].login, "ops");
    }
}
