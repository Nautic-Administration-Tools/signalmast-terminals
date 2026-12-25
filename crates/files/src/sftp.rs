//! SFTP v3 over an OpenSSH subsystem, and one file browser for every `Remote`.
//! Paths are binary protocol strings, never commands.
mod browser;
mod client;
mod edit;
pub(crate) mod names;
#[cfg(test)]
mod server_tests;
mod ssh;
#[cfg(test)]
mod tests;
mod transfer;
mod worker;
pub use browser::Browser;
