use crate::{
    protocol::{Kind, Profile},
    vault::Credential,
};
use anyhow::{ensure, Result};
use std::io::Write;
use zeroize::Zeroizing;
#[derive(Default)]
pub struct Access {
    pub key: Option<tempfile::NamedTempFile>,
    pub password: Zeroizing<String>,
}
pub fn supports(k: Kind) -> bool {
    matches!(
        k,
        Kind::Ssh
            | Kind::Sftp
            | Kind::Mosh
            | Kind::LocalForward
            | Kind::RemoteForward
            | Kind::DynamicForward
            | Kind::Rdp
            | Kind::Vnc
            | Kind::Ftp
            | Kind::AwsS3
            | Kind::Plugin
    )
}
fn over_ssh(k: Kind) -> bool {
    !matches!(
        k,
        Kind::Rdp | Kind::Vnc | Kind::Ftp | Kind::AwsS3 | Kind::Plugin
    )
}
/// Whether the session can use this login.
pub fn check(p: &Profile, c: &Credential) -> Result<()> {
    ensure!(
        supports(p.kind),
        "This session type does not use vault logins"
    );
    c.check_for(p)?;
    ensure!(
        !over_ssh(p.kind) || c.password.is_empty() || p.jump.trim().is_empty(),
        "Use an SSH agent for jump connections with a separate login"
    );
    Ok(())
}
pub fn apply(p: &mut Profile, mut c: Credential) -> Result<Access> {
    check(p, &c)?;
    let mut access = Access::default();
    if !c.username.is_empty() {
        p.user = c.username.clone()
    }
    if over_ssh(p.kind) && !c.private_key.is_empty() {
        let mut key = crate::private::file("signalmast-")?;
        writeln!(key, "{}", c.private_key.trim_end())?;
        key.flush()?;
        p.identity = key.path().to_string_lossy().to_string();
        access.key = Some(key);
    }
    access.password = Zeroizing::new(std::mem::take(&mut c.password));
    Ok(access)
}
