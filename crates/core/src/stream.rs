//! Moves data between a socket and a terminal tab for Telnet, rlogin and rsh.
use crate::{
    link::{Input, Worker},
    net,
    protocol::Profile,
};
use anyhow::{anyhow, Result};
use std::{
    io::{ErrorKind, Read, Write},
    net::{Shutdown, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::RecvTimeoutError,
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::Duration,
};

/// Protocol state between the socket and the terminal. Every method only fills buffers.
pub trait Session: Send + 'static {
    /// Bytes from the server: `show` goes to the terminal, `reply` back to the server.
    fn receive(&mut self, bytes: &[u8], show: &mut Vec<u8>, reply: &mut Vec<u8>);
    fn input(&mut self, bytes: &[u8], show: &mut Vec<u8>, send: &mut Vec<u8>) -> Flow;
    fn resize(&mut self, rows: u16, cols: u16, send: &mut Vec<u8>);
}

pub enum Flow {
    Go,
    /// Nothing more to send, but keep receiving.
    EndInput,
    Close,
}

pub struct Wire<S> {
    pub session: S,
    pub socket: TcpStream,
}

impl<S> Wire<S> {
    pub fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.socket.write_all(bytes)
    }
}

pub fn lock<S>(wire: &Mutex<Wire<S>>) -> MutexGuard<'_, Wire<S>> {
    wire.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn wire<S>(stream: TcpStream, p: &Profile, session: S) -> Result<Arc<Mutex<Wire<S>>>> {
    // Reads wait in `pump`. The timeout is for urgent data, which has its own reader in `rsh`.
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let _ = stream.set_nodelay(true);
    if p.keepalive > 0 {
        let time = Duration::from_secs(p.keepalive.into());
        let _ = socket2::SockRef::from(&stream)
            .set_tcp_keepalive(&socket2::TcpKeepalive::new().with_time(time));
    }
    Ok(Arc::new(Mutex::new(Wire {
        session,
        socket: stream,
    })))
}

/// Windows can call a duplicate of a connected socket "not connected". Then only the first one can
/// end the connection. The duplicate goes first, because a stuck write may hold the lock.
fn shut<S>(wire: &Mutex<Wire<S>>, duplicate: &TcpStream, how: Shutdown) {
    if duplicate.shutdown(how).is_err() {
        let _ = lock(wire).socket.shutdown(how);
    }
}

/// Move data until the tab closes or the server does. Sets `stop` when it returns.
pub fn pump<S: Session>(
    w: &Worker,
    wire: &Arc<Mutex<Wire<S>>>,
    stop: &Arc<AtomicBool>,
) -> Result<()> {
    let socket = lock(wire).socket.try_clone()?;
    let done = Arc::new(AtomicBool::new(false));
    let reader = {
        let (wire, stop, done) = (wire.clone(), stop.clone(), done.clone());
        let mut socket = socket.try_clone()?;
        let output = w.output.clone();
        thread::spawn(move || {
            let mut buf = [0; 16384];
            let end = loop {
                if stop.load(Ordering::Relaxed) {
                    break None;
                }
                // Notices a closed tab even if shutdown does not wake a read. A read timeout is no
                // alternative: Windows can fail the read when data arrives as the time ends.
                if !net::ready(&socket, false, Duration::from_millis(200)) {
                    continue;
                }
                match socket.read(&mut buf) {
                    Ok(0) => break Some("Connection closed by remote host.".to_owned()),
                    Ok(n) => {
                        let (mut show, mut reply) = (vec![], vec![]);
                        {
                            let mut wire = lock(&wire);
                            wire.session.receive(&buf[..n], &mut show, &mut reply);
                            if let Err(e) = wire.write(&reply) {
                                break Some(format!("Connection lost: {e}"));
                            }
                        }
                        if !show.is_empty() && output.send(show).is_err() {
                            break None;
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                        ) => {}
                    Err(e) => break Some(format!("Connection lost: {e}")),
                }
            };
            if let Some(message) = end.filter(|_| !stop.load(Ordering::Relaxed)) {
                let _ = output.send(format!("\r\n{message}\r\n").into_bytes());
            }
            done.store(true, Ordering::Relaxed);
        })
    };
    let result = loop {
        if done.load(Ordering::Relaxed) {
            break Ok(());
        }
        let message = match w.input.recv_timeout(Duration::from_millis(100)) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        };
        let (mut show, mut send) = (vec![], vec![]);
        let (flow, written) = {
            let mut wire = lock(wire);
            let flow = match message {
                Input::Data(data) => wire.session.input(&data, &mut show, &mut send),
                Input::Resize { rows, cols } => {
                    wire.session.resize(rows, cols, &mut send);
                    Flow::Go
                }
            };
            (flow, wire.write(&send))
        };
        if !show.is_empty() && w.output.send(show).is_err() {
            break Ok(());
        }
        if let Err(e) = written {
            // The reader reports a closed connection better than a failed write can.
            if !done.load(Ordering::Relaxed) {
                break Err(anyhow!("Connection lost while sending: {e}"));
            }
        }
        match flow {
            Flow::Go => {}
            Flow::EndInput => {
                shut(wire, &socket, Shutdown::Write);
            }
            Flow::Close => break Ok(()),
        }
    };
    stop.store(true, Ordering::Relaxed);
    shut(wire, &socket, Shutdown::Both);
    let _ = reader.join();
    result
}
