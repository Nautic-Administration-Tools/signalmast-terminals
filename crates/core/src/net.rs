//! Reaching a server: names, addresses, time limits and readable errors.
use crate::protocol::Profile;
use anyhow::{anyhow, bail, Result};
use std::{
    io::ErrorKind,
    net::{SocketAddr, ToSocketAddrs},
    time::Duration,
};

/// `connect_timeout` of socket2 also fails when the server accepts the connection and closes it
/// at once. That is a connection, and the server may have said why.
pub fn reach(
    socket: &socket2::Socket,
    address: &SocketAddr,
    timeout: Duration,
) -> std::io::Result<()> {
    match socket.connect_timeout(&(*address).into(), timeout) {
        Err(_) if socket.peer_addr().is_ok() => Ok(()),
        other => other,
    }
}

/// Profile text made safe to print.
pub fn clean(text: &str) -> String {
    text.chars()
        .take(255)
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// The host name without the brackets around an IPv6 address.
pub fn bare_host(host: &str) -> &str {
    let host = host.trim();
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
}

pub fn host(p: &Profile) -> Result<&str> {
    let host = bare_host(&p.host);
    if host.is_empty() {
        bail!("No host is set. Edit the session and enter a host name or IP address.");
    }
    Ok(host)
}

pub fn timeout(p: &Profile) -> Duration {
    Duration::from_secs(match p.connect_timeout {
        0 => 10,
        n => n.into(),
    })
}

pub fn addresses(host: &str, port: u16, ipv4_only: bool) -> Result<Vec<SocketAddr>> {
    let not_found = || {
        anyhow!(
            "Host name \"{}\" was not found. Check the spelling, your DNS or VPN, or use an IP address.",
            clean(host)
        )
    };
    let list: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|_| not_found())?
        .filter(|a| !ipv4_only || a.is_ipv4())
        .collect();
    if list.is_empty() {
        return Err(not_found());
    }
    Ok(list)
}

pub fn connect_error(
    error: Option<std::io::Error>,
    host: &str,
    port: u16,
    timeout: Duration,
) -> anyhow::Error {
    let to = format!("{} port {port}", clean(host));
    let Some(e) = error else {
        return anyhow!("Cannot connect to {to}.");
    };
    match e.kind() {
        ErrorKind::ConnectionRefused => anyhow!(
            "Connection refused by {to}. Check that the service is running and the port is correct."
        ),
        ErrorKind::TimedOut | ErrorKind::WouldBlock => anyhow!(
            "Connection to {to} timed out after {} s. Check the address, network and firewall.",
            timeout.as_secs()
        ),
        ErrorKind::PermissionDenied => anyhow!(
            "Access denied while connecting to {to}. Check the firewall or security software."
        ),
        ErrorKind::AddrInUse => {
            anyhow!("The local port is in use. Wait a minute and connect to {to} again.")
        }
        _ => anyhow!("Cannot connect to {to}: {e}. Check the network or VPN."),
    }
}

/// Wait until the socket has data, or room for data. Socket timeouts are no alternative: Windows
/// can lose a packet that arrives while a blocking read times out.
#[cfg(windows)]
pub fn ready(socket: &impl std::os::windows::io::AsRawSocket, write: bool, time: Duration) -> bool {
    use windows::Win32::Networking::WinSock::{WSAPoll, POLLRDNORM, POLLWRNORM, SOCKET, WSAPOLLFD};
    let mut poll = WSAPOLLFD {
        fd: SOCKET(socket.as_raw_socket() as usize),
        events: if write { POLLWRNORM } else { POLLRDNORM },
        ..Default::default()
    };
    // SAFETY: one valid record, and the socket is open during the call.
    unsafe { WSAPoll(&mut poll, 1, time.as_millis() as i32) != 0 }
}
#[cfg(unix)]
pub fn ready(socket: &impl std::os::fd::AsRawFd, write: bool, time: Duration) -> bool {
    #[repr(C)]
    struct Poll {
        fd: i32,
        events: i16,
        revents: i16,
    }
    #[cfg(target_os = "macos")]
    type Count = u32;
    #[cfg(not(target_os = "macos"))]
    type Count = std::ffi::c_ulong;
    extern "C" {
        fn poll(fds: *mut Poll, count: Count, timeout: i32) -> i32;
    }
    let mut one = Poll {
        fd: socket.as_raw_fd(),
        events: if write { 4 } else { 1 },
        revents: 0,
    };
    // SAFETY: one valid record, and the socket is open during the call.
    unsafe { poll(&mut one, 1, time.as_millis() as i32) != 0 }
}
