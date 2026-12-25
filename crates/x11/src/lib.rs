//! A built-in X server, so that `ssh` with X11 forwarding shows remote programs without other
//! software, and an XDMCP client that shows a remote desktop in a tab.
mod atoms;
mod clipboard;
mod colors;
mod core;
mod draw;
mod ext;
mod font;
mod forward;
mod input;
mod keymap;
#[cfg(test)]
mod limit_tests;
mod model;
#[cfg(windows)]
pub mod native;
mod paint;
mod region;
mod render;
mod server;
#[cfg(test)]
mod tests;
mod tree;
mod view;
mod wire;
mod wm;
mod xdmcp;
mod xi;
mod xkb;
use signalmast_core::{askpass, keys, net, private, protocol};

pub use forward::{built_in, xauth, Display};
pub use view::Desktop;

/// A random MIT-MAGIC-COOKIE-1.
fn cookie() -> anyhow::Result<zeroize::Zeroizing<[u8; 16]>> {
    let mut c = zeroize::Zeroizing::new([0; 16]);
    getrandom::fill(&mut c[..]).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(c)
}
