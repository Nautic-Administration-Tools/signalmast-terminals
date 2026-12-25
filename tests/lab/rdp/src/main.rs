//! RDP server for tests, built on Devolutions' IronRDP. It listens on 127.0.0.1 only, asks for
//! TLS and NLA, shows a drawn screen and logs what the client does.
//!
//! Usage: `signalmast-rdp-lab LOG.jsonl`. The first line in the log has the port. The user is `lab`
//! and the password is `signalmast-lab`; both are fixed test values.
//!
//! Commands on standard input, one per line:
//! - `drop`: break the TCP connection, like a lost network.
//! - `pause` / `accept`: refuse or accept new connections.
//! - `end`: sign the user out. `takeover`: another user took the session.
//! - `clip TEXT`: put text on the server clipboard.
//! - `quit`, or the end of standard input, stops the server.
mod screen;

use anyhow::{Context as _, Result};
use ironrdp_cliprdr::{
    backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory},
    pdu::{
        ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
        FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
        OwnedFormatDataResponse,
    },
};
use ironrdp_core::impl_as_any;
use ironrdp_rdpdr::pdu::efs::*;
use ironrdp_rdpsnd::{
    pdu::{AudioFormat, WaveFormat},
    server::{NegotiatedFormat, RdpsndError},
};
use ironrdp_server::*;
use screen::Screen;
use serde_json::{json, Value};
use std::{
    io::{BufRead, Write},
    net::SocketAddr,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{mpsc::UnboundedSender, Notify},
};

const USER: &str = "lab";
const PASSWORD: &str = "signalmast-lab";
/// Clipboard text without this mark can be the user's own, so only its length is logged.
const MARK: &str = "signalmast-test";

#[derive(Clone)]
pub struct Log(Arc<(Mutex<std::fs::File>, Instant)>);
impl Log {
    pub fn put(&self, event: &str, mut value: Value) {
        value["event"] = event.into();
        value["ms"] = (self.0 .1.elapsed().as_millis() as u64).into();
        let _ = writeln!(self.0 .0.lock().unwrap(), "{value}");
    }
}

/// A TCP connection that can be cut without a goodbye.
struct Line {
    socket: TcpStream,
    cut: Arc<Cut>,
    born: u64,
    wait: Pin<Box<dyn std::future::Future<Output = ()> + Send + Sync>>,
}
#[derive(Default)]
struct Cut {
    generation: AtomicU64,
    paused: AtomicBool,
    notify: Notify,
}
impl Line {
    fn new(socket: TcpStream, cut: Arc<Cut>) -> Self {
        let born = cut.generation.load(Ordering::SeqCst);
        let c = cut.clone();
        let wait = Box::pin(async move {
            loop {
                let next = c.notify.notified();
                if c.generation.load(Ordering::SeqCst) != born {
                    return;
                }
                next.await
            }
        });
        // The reset tells the client at once, without the RDP goodbye.
        #[allow(deprecated)]
        let _ = socket.set_linger(Some(Duration::ZERO));
        Self {
            socket,
            cut,
            born,
            wait,
        }
    }
    fn broken(&mut self, cx: &mut Context<'_>) -> bool {
        self.cut.generation.load(Ordering::SeqCst) != self.born
            || self.wait.as_mut().poll(cx).is_ready()
    }
}
fn reset() -> std::io::Error {
    std::io::ErrorKind::ConnectionReset.into()
}
impl AsyncRead for Line {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.broken(cx) {
            return Poll::Ready(Err(reset()));
        }
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}
impl AsyncWrite for Line {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if self.cut.generation.load(Ordering::SeqCst) != self.born {
            return Poll::Ready(Err(reset()));
        }
        Pin::new(&mut self.socket).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}
struct Source {
    listener: TcpListener,
    cut: Arc<Cut>,
    log: Log,
}
#[async_trait::async_trait]
impl ConnectionSource for Source {
    type Stream = Line;
    async fn accept(&mut self) -> std::io::Result<Option<IncomingConnection<Line>>> {
        loop {
            let (socket, peer) = self.listener.accept().await?;
            if self.cut.paused.load(Ordering::SeqCst) {
                self.log.put("refused", json!({}));
                continue;
            }
            let _ = socket.set_nodelay(true);
            self.log.put("tcp", json!({ "peer": peer.port() }));
            return Ok(Some(IncomingConnection::new(
                Line::new(socket, self.cut.clone()),
                TransportTls::Managed,
                Some(peer),
            )));
        }
    }
}

struct Connections(Log);
impl ConnectionHandler for Connections {
    fn on_connection_info(&mut self, i: &ConnectionInfo) {
        self.0.put(
            "client",
            json!({
                "build": i.client_build,
                "size": [i.client_desktop_size.width, i.client_desktop_size.height],
                "desktop_scale": i.desktop_scale_factor,
                "device_scale": i.device_scale_factor,
                "monitors": i.client_monitors.len(),
                "keyboard_layout": i.keyboard_layout,
                "auto_reconnect": i.auto_reconnect,
                "performance": format!("{:?}", i.performance_flags),
                "flags": format!("{:?}", i.client_info_flags),
                "shell": i.alternate_shell,
                "work_dir": i.work_dir,
                "session": i.redirected_session_id,
            }),
        );
    }
    fn on_authenticated(&mut self, success: bool, reason: Option<&str>) {
        self.0
            .put("login", json!({ "ok": success, "reason": reason }));
    }
    fn on_disconnected(
        &mut self,
        _: SocketAddr,
        duration: Duration,
        error: Option<&ServerError>,
    ) -> PostConnectionAction {
        self.0.put(
            "gone",
            json!({ "after_ms": duration.as_millis() as u64, "error": error.map(|e| format!("{e:?}")) }),
        );
        PostConnectionAction::Continue
    }
}

struct Input {
    log: Log,
    screen: Arc<Screen>,
}
impl RdpServerInputHandler for Input {
    fn keyboard(&mut self, e: KeyboardEvent) {
        match e {
            KeyboardEvent::Pressed { code, extended, .. } => {
                self.screen.key(code);
                self.log.put(
                    "key",
                    json!({ "code": code, "extended": extended, "down": true }),
                )
            }
            KeyboardEvent::Released { code, extended, .. } => self.log.put(
                "key",
                json!({ "code": code, "extended": extended, "down": false }),
            ),
            KeyboardEvent::UnicodePressed(c) => {
                self.log.put("unicode", json!({ "code": c, "down": true }))
            }
            e => self
                .log
                .put("keyboard", json!({ "what": format!("{e:?}") })),
        }
    }
    fn mouse(&mut self, e: MouseEvent) {
        match e {
            MouseEvent::Move { x, y } => self.log.put("move", json!({ "at": [x, y] })),
            MouseEvent::Button {
                x,
                y,
                button,
                pressed,
            } => {
                if pressed {
                    self.screen.click(x, y)
                }
                self.log.put(
                    "button",
                    json!({ "at": [x, y], "button": format!("{button:?}"), "down": pressed }),
                )
            }
            e => self.log.put("mouse", json!({ "what": format!("{e:?}") })),
        }
    }
}

type Sender = Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>;
#[derive(Clone)]
struct Clipboard {
    log: Log,
    text: Arc<Mutex<String>>,
    sender: Sender,
}
impl std::fmt::Debug for Clipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clipboard")
    }
}
impl_as_any!(Clipboard);
impl Clipboard {
    fn send(&self, m: ClipboardMessage) {
        if let Some(s) = &*self.sender.lock().unwrap() {
            let _ = s.send(ServerEvent::Clipboard(m));
        }
    }
    fn offer(&self) {
        self.send(ClipboardMessage::SendInitiateCopy(vec![
            ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
        ]))
    }
}
impl CliprdrBackend for Clipboard {
    fn temporary_directory(&self) -> &str {
        "."
    }
    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }
    fn on_ready(&mut self) {
        self.log.put("clipboard_ready", json!({}))
    }
    fn on_request_format_list(&mut self) {}
    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}
    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        let ids: Vec<u32> = formats.iter().map(|f| f.id.value()).collect();
        self.log.put("clipboard_offer", json!({ "formats": ids }));
        if ids.contains(&ClipboardFormatId::CF_UNICODETEXT.value()) {
            self.send(ClipboardMessage::SendInitiatePaste(
                ClipboardFormatId::CF_UNICODETEXT,
            ))
        }
    }
    fn on_format_data_request(&mut self, r: FormatDataRequest) {
        self.log
            .put("clipboard_read", json!({ "format": r.format.value() }));
        let text = self.text.lock().unwrap().clone();
        self.send(ClipboardMessage::SendFormatData(
            OwnedFormatDataResponse::new_unicode_string(&text),
        ))
    }
    fn on_format_data_response(&mut self, r: FormatDataResponse<'_>) {
        let text = r.to_unicode_string().unwrap_or_default();
        let shown = text.starts_with(MARK).then_some(&text);
        self.log.put(
            "clipboard_text",
            json!({ "length": text.chars().count(), "text": shown }),
        )
    }
    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}
impl CliprdrBackendFactory for Clipboard {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(self.clone())
    }
}
impl ServerEventSender for Clipboard {
    fn set_sender(&mut self, s: UnboundedSender<ServerEvent>) {
        *self.sender.lock().unwrap() = Some(s)
    }
}
impl CliprdrServerFactory for Clipboard {}

/// Accepts one PCM format and logs that. It plays nothing.
#[derive(Clone)]
struct Sound(Log, [AudioFormat; 1]);
impl std::fmt::Debug for Sound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sound")
    }
}
impl RdpsndServerHandler for Sound {
    fn get_formats(&self) -> &[AudioFormat] {
        &self.1
    }
    fn choose_format<'a>(
        &mut self,
        common: &'a [NegotiatedFormat],
    ) -> Option<&'a NegotiatedFormat> {
        common.first()
    }
    fn start(&mut self, _: &NegotiatedFormat) -> Result<(), Box<dyn RdpsndError>> {
        self.0.put("sound", json!({}));
        Ok(())
    }
    fn stop(&mut self) {}
}
impl ServerEventSender for Sound {
    fn set_sender(&mut self, _: UnboundedSender<ServerEvent>) {}
}
impl SoundServerFactory for Sound {
    fn build_backend(&self) -> Box<dyn RdpsndServerHandler> {
        Box::new(self.clone())
    }
}

/// Logs the kinds of devices that the client shares and declines them all, so no file, printer
/// or card of this computer is ever used.
struct Devices(Log);
impl std::fmt::Debug for Devices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Devices")
    }
}
impl_as_any!(Devices);
macro_rules! ignored {
    ($($name:ident: $t:ty),* $(,)?) => {
        $(fn $name(&mut self, _: &$t) -> ironrdp_pdu::PduResult<()> { Ok(()) })*
    };
}
impl RdpdrServerBackend for Devices {
    fn capabilities(&self) -> Capabilities {
        let mut c = Capabilities::new();
        c.add_drive();
        c.add_printer();
        c.add_smartcard();
        c
    }
    fn on_device_announce(&mut self, devices: &[DeviceAnnounceHeader]) -> Vec<(u32, bool)> {
        for d in devices {
            self.0.put(
                "device",
                json!({ "kind": format!("{:?}", d.device_type()) }),
            )
        }
        devices.iter().map(|d| (d.device_id(), false)).collect()
    }
    fn on_device_remove(&mut self, _: &[u32]) {}
    fn on_client_name(&mut self, _: &str) {
        self.0.put("devices_ready", json!({}))
    }
    ignored! {
        on_create_complete: DeviceCreateResponse,
        on_close_complete: DeviceCloseResponse,
        on_read_complete: DeviceReadResponse,
        on_write_complete: DeviceWriteResponse,
        on_flush_buffers_complete: DeviceFlushBuffersResponse,
        on_device_control_complete: DeviceControlResponse,
        on_query_information_complete: ClientDriveQueryInformationResponse,
        on_set_information_complete: ClientDriveSetInformationResponse,
        on_query_directory_complete: ClientDriveQueryDirectoryResponse,
        on_notify_change_directory_complete: ClientDriveNotifyChangeDirectoryResponse,
        on_query_volume_information_complete: ClientDriveQueryVolumeInformationResponse,
        on_lock_control_complete: ClientDriveLockControlResponse,
        on_query_security_complete: ClientDriveQuerySecurityResponse,
        on_set_security_complete: ClientDriveSetSecurityResponse,
    }
}
struct DeviceFactory(Log);
impl ServerEventSender for DeviceFactory {
    fn set_sender(&mut self, _: UnboundedSender<ServerEvent>) {}
}
impl RdpdrServerFactory for DeviceFactory {
    fn build_backend(&self) -> Box<dyn RdpdrServerBackend> {
        Box::new(Devices(self.0.clone()))
    }
}

fn identity() -> Result<TlsIdentityCtx> {
    let dir = tempfile::tempdir()?;
    let made = rcgen::generate_simple_self_signed(vec!["signalmast-rdp-lab.invalid".into()])?;
    let (cert, key) = (dir.path().join("cert.pem"), dir.path().join("key.pem"));
    std::fs::write(&cert, made.cert.pem())?;
    std::fs::write(&key, made.signing_key.serialize_pem())?;
    TlsIdentityCtx::init_from_paths(&cert, &key).map_err(|e| anyhow::anyhow!("{e:?}"))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_env("LAB_LOG"))
        .with_writer(std::io::stderr)
        .init();
    let path = std::env::args_os()
        .nth(1)
        .context("Usage: signalmast-rdp-lab LOG.jsonl")?;
    let log = Log(Arc::new((
        Mutex::new(std::fs::File::create(path)?),
        Instant::now(),
    )));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let cut = Arc::new(Cut::default());
    let screen = Arc::new(Screen::new(log.clone()));
    let clipboard = Clipboard {
        log: log.clone(),
        text: Default::default(),
        sender: Default::default(),
    };
    let sound = Sound(
        log.clone(),
        [AudioFormat {
            format: WaveFormat::PCM,
            n_channels: 2,
            n_samples_per_sec: 44100,
            n_avg_bytes_per_sec: 176400,
            n_block_align: 4,
            bits_per_sample: 16,
            data: None,
        }],
    );
    let id = identity()?;
    let acceptor = id.make_acceptor().map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut random_bits = [0; 16];
    getrandom::fill(&mut random_bits).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut server = RdpServer::builder()
        .with_addr(([127, 0, 0, 1], port))
        .with_hybrid(acceptor, id.pub_key)
        .with_input_handler(Input {
            log: log.clone(),
            screen: screen.clone(),
        })
        .with_display_handler(screen::Display(screen.clone()))
        .with_cliprdr_factory(Some(Box::new(clipboard.clone())))
        .with_sound_factory(Some(Box::new(sound)))
        .with_rdpdr_factory(Some(Box::new(DeviceFactory(log.clone()))))
        .with_connection_handler(Some(Box::new(Connections(log.clone()))))
        .with_honor_client_desktop_size(Some(DesktopSize {
            width: 8192,
            height: 8192,
        }))
        .with_auto_reconnect_cookie(Some(ServerAutoReconnect {
            logon_id: 1,
            random_bits,
        }))
        .build();
    server.set_credentials(Some(Credentials {
        username: USER.into(),
        password: PASSWORD.into(),
        domain: None,
    }));
    let handle = server.handle().clone();
    let events = server.event_sender().clone();
    log.put("ready", json!({ "port": port }));
    let mut source = Source {
        listener,
        cut: cut.clone(),
        log: log.clone(),
    };
    let commands = log.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
            commands.put("command", json!({ "word": word }));
            match word {
                "drop" => {
                    cut.generation.fetch_add(1, Ordering::SeqCst);
                    cut.notify.notify_waiters()
                }
                "pause" => cut.paused.store(true, Ordering::SeqCst),
                "accept" => cut.paused.store(false, Ordering::SeqCst),
                "end" => {
                    let _ = events.send(ServerEvent::UserRequestedDisconnect);
                }
                "takeover" => {
                    let _ = events.send(ServerEvent::EvictedByOtherConnection);
                }
                "clip" => {
                    *clipboard.text.lock().unwrap() = rest.into();
                    clipboard.offer()
                }
                "quit" => break,
                _ => {}
            }
        }
        // Also when the test process ended without a goodbye.
        let _ = handle.shutdown("end of the test");
        std::thread::sleep(Duration::from_secs(1));
        std::process::exit(0)
    });
    server
        .serve(&mut source)
        .await
        .map_err(|e| anyhow::anyhow!("{e:?}"))
}
