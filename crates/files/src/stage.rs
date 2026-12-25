//! Replace a server file through a temporary file beside it, so that an interrupted upload leaves
//! the old file as it was.
use crate::sftp::names;
use anyhow::{ensure, Context, Result};
use std::fmt;

/// Part of every error after which a server file can have only a part of its contents. The
/// browser shows such an error even when the user canceled the upload.
const INCOMPLETE: &str = "incomplete";
/// Part of every error after which a file on the server needs another name.
const LEFT: &str = "still have the name";

/// The user has to put something right on the server, so this error must not get lost.
pub fn matters(error: &str) -> bool {
    [INCOMPLETE, LEFT].iter().any(|text| error.contains(text))
}

/// A new name in the folder of `path`.
pub fn temporary(path: &str) -> Result<String> {
    let mut key = [0; 8];
    getrandom::fill(&mut key).map_err(|e| anyhow::anyhow!("{e}"))?;
    let name = format!(".signalmast-{:016x}.part", u64::from_be_bytes(key));
    Ok(names::join(&names::parent(path), &name))
}

/// The server does not let Signalmast replace the file this way. The old file is still there.
#[derive(Debug)]
pub struct Refused(String);
impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "The server did not let Signalmast replace {}. The old file is unchanged. Try again to \
             write over it directly",
            self.0
        )
    }
}
impl std::error::Error for Refused {}

pub enum Move {
    Done,
    /// The server does not rename this file at all.
    NoSource(anyhow::Error),
    /// The server does not use this new name.
    NoTarget(anyhow::Error),
}
pub trait Stage {
    /// An error means that the connection failed, so that nobody knows the outcome.
    fn move_to(&mut self, from: &str, to: &str) -> Result<Move>;
    /// False when the server refused it.
    fn delete(&mut self, path: &str) -> Result<bool>;
}

/// Give the complete upload `temp` the name `path`. `verified` tells that the server has all of
/// it. Only then may the old file move away, for servers that do not rename over a file. It is
/// deleted when the new one is in its place, and not before.
pub fn settle(s: &mut impl Stage, temp: &str, path: &str, verified: bool) -> Result<()> {
    let name = names::shown(names::base(path));
    let left = format!(
        "The upload is complete, but the new file can {LEFT} {} on the server. Rename it to \
         {name} there",
        names::shown(temp)
    );
    let why = match s.move_to(temp, path).with_context(|| left.clone())? {
        Move::Done => return Ok(()),
        Move::NoSource(e) => return Err(refused(s, temp, name, e)),
        Move::NoTarget(e) => e,
    };
    if !verified {
        return Err(refused(s, temp, name, why));
    }
    let old = temporary(path)?;
    let both = format!("{left}. The old file can {LEFT} {}", names::shown(&old));
    match s.move_to(path, &old).with_context(|| both.clone())? {
        Move::Done => {}
        Move::NoSource(e) | Move::NoTarget(e) => return Err(refused(s, temp, name, e)),
    }
    if let Move::NoSource(e) | Move::NoTarget(e) =
        s.move_to(temp, path).with_context(|| both.clone())?
    {
        return Err(match s.move_to(&old, path).with_context(|| both.clone())? {
            Move::Done => refused(s, temp, name, e),
            _ => e.context(both),
        });
    }
    let kept = || {
        format!(
            "The upload is complete, but the old file can {LEFT} {} on the server. Delete it there",
            names::shown(&old)
        )
    };
    ensure!(s.delete(&old).with_context(kept)?, kept());
    Ok(())
}
fn refused(s: &mut impl Stage, temp: &str, name: String, why: anyhow::Error) -> anyhow::Error {
    discard(s, temp, why.context(Refused(name)))
}
/// Delete an upload that is of no use. The error names it when it stays.
pub fn discard(s: &mut impl Stage, temp: &str, why: anyhow::Error) -> anyhow::Error {
    if matches!(s.delete(temp), Ok(true)) {
        return why;
    }
    why.context(format!(
        "The {INCOMPLETE} file {} is still on the server. Delete it there",
        names::shown(temp)
    ))
}
/// The error of an upload that wrote over the file itself.
pub fn damaged(path: &str, why: anyhow::Error) -> anyhow::Error {
    why.context(format!(
        "The upload stopped and {} on the server may be {INCOMPLETE}",
        names::shown(names::base(path))
    ))
}
