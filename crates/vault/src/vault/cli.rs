use super::{format::read_key, Credential, Vault};
use anyhow::{ensure, Result};
use std::{io::Write, path::PathBuf};
use zeroize::{Zeroize, Zeroizing};

fn prompt(label: &str) -> Result<Zeroizing<String>> {
    Ok(Zeroizing::new(rpassword::prompt_password(label)?))
}
fn confirmed(label: &str) -> Result<Zeroizing<String>> {
    let value = prompt(label)?;
    if !value.is_empty() {
        ensure!(
            value == prompt("Confirm password: ")?,
            "Passwords do not match"
        );
    }
    Ok(value)
}
fn line(label: &str) -> Result<String> {
    eprint!("{label}");
    std::io::stderr().flush()?;
    let mut value = String::new();
    ensure!(std::io::stdin().read_line(&mut value)? > 0, "Input closed");
    Ok(value.trim().to_owned())
}
pub fn cli(path: PathBuf, args: &[String]) -> Result<()> {
    let op = args.first().map(String::as_str).unwrap_or("");
    ensure!(
        matches!(
            (op, args.len()),
            ("create" | "list", 1) | ("add" | "update" | "delete" | "info", 2)
        ),
        "Usage: vault create | list | add ALIAS | update ALIAS | delete ALIAS | info ALIAS"
    );
    let mut vault = Vault::new(path);
    if op == "create" {
        eprintln!("Prefer a long passphrase. Short PINs are easier to guess offline.");
        return vault.create(&confirmed("New master password or PIN: ")?);
    }
    vault.unlock(&prompt("Master password or PIN: ")?)?;
    if op == "list" {
        for alias in vault.aliases() {
            println!("{alias}");
        }
        return Ok(());
    }
    let alias = &args[1];
    let protected = vault.protected(alias);
    let mut old = Zeroizing::new(String::new());
    if op == "add" {
        ensure!(!vault.aliases().contains(alias), "Alias already exists");
    } else if protected {
        old = prompt("Current item password: ")?;
    }
    if op == "delete" {
        ensure!(line("Type delete to confirm: ")? == "delete", "Cancelled");
        return vault.remove(alias, &old);
    }
    let mut c = if op == "add" {
        Credential::default()
    } else {
        vault.get(alias, &old)?
    };
    if op == "info" {
        println!("Username: {}\nPassword present: {}\nPrivate key present: {}\nPublic key present: {}\nProtected: {}",
            c.username,!c.password.is_empty(),!c.private_key.is_empty(),!c.public_key.is_empty(),protected);
        return Ok(());
    }
    if op == "update" {
        eprintln!("Blank fields keep existing values. Enter - to clear username or SSH key paths.");
    }
    for (label, field, key) in [
        ("Username: ", &mut c.username, false),
        ("Private key file (optional): ", &mut c.private_key, true),
        ("Public key file (optional): ", &mut c.public_key, true),
    ] {
        let value = line(label)?;
        if value == "-" {
            field.zeroize();
        } else if !value.is_empty() {
            field.zeroize();
            *field = if key { read_key(&value)? } else { value };
        }
    }
    let password = prompt("Password or key passphrase (optional): ")?;
    if !password.is_empty() {
        c.password.zeroize();
        c.password.push_str(&password);
    } else if !c.password.is_empty()
        && line("Type clear to remove existing password, Enter to keep: ")? == "clear"
    {
        c.password.zeroize();
    }
    let mut replacement = confirmed("Separate item password (optional): ")?;
    if protected
        && replacement.is_empty()
        && line("Type clear to remove item protection, Enter to keep: ")? != "clear"
    {
        replacement.push_str(&old);
    }
    vault.save(
        alias,
        c,
        (op == "update").then_some(old.as_str()),
        &replacement,
    )
}
