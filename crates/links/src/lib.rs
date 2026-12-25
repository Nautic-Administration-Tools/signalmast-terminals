//! Built-in Telnet, rlogin, rsh and serial sessions.
pub mod rsh;
pub mod serial;
pub mod telnet;
#[cfg(test)]
use signalmast_core::cygwin;
use signalmast_core::{link, net, protocol, stream};
