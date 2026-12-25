//! Built-in serial console.
use crate::{
    link::{Input, Link, Worker, BREAK},
    net::clean,
    protocol::Profile,
};
use anyhow::{anyhow, bail, Result};
use serialport::{DataBits, FlowControl, Parity, SerialPort, SerialPortType, StopBits};
use std::{
    io::ErrorKind,
    sync::{
        mpsc::{RecvTimeoutError, TryRecvError, TrySendError},
        Arc, Condvar, LazyLock, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq)]
struct Settings {
    baud: u32,
    data: DataBits,
    parity: Parity,
    stop: StopBits,
    flow: FlowControl,
}

fn settings(p: &Profile) -> Result<Settings> {
    Ok(Settings {
        baud: if p.baud == 0 { 115200 } else { p.baud },
        data: match p.serial_data_bits {
            0 | 8 => DataBits::Eight,
            7 => DataBits::Seven,
            6 => DataBits::Six,
            5 => DataBits::Five,
            _ => bail!("Select 5 to 8 data bits"),
        },
        parity: match p.serial_parity.as_str() {
            "" | "none" => Parity::None,
            "even" => Parity::Even,
            "odd" => Parity::Odd,
            _ => bail!("Unknown serial parity"),
        },
        stop: match p.serial_stop_bits {
            0 | 1 => StopBits::One,
            2 => StopBits::Two,
            _ => bail!("Select one or two stop bits"),
        },
        flow: match p.serial_flow.as_str() {
            "" | "none" => FlowControl::None,
            "hard" => FlowControl::Hardware,
            "soft" => FlowControl::Software,
            _ => bail!("Unknown flow control"),
        },
    })
}

fn device(value: &str) -> Result<&str> {
    let value = value.trim();
    if cfg!(windows) {
        let name = value.strip_prefix(r"\\.\").unwrap_or(value);
        let number = name
            .get(..3)
            .filter(|s| s.eq_ignore_ascii_case("COM"))
            .and_then(|_| name[3..].parse::<u16>().ok());
        if number.is_none_or(|n| n == 0) {
            bail!("Enter a COM port, for example COM3");
        }
    } else if !value.starts_with("/dev/")
        || value.contains("..")
        || value.chars().any(char::is_control)
    {
        bail!("Enter a serial device in /dev/, for example /dev/ttyUSB0");
    }
    Ok(value)
}

/// Serial ports present now, as (name, description).
pub fn ports() -> Vec<(String, String)> {
    let mut ports: Vec<_> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|port| {
            let description = match port.port_type {
                SerialPortType::UsbPort(usb) => usb
                    .product
                    .or(usb.manufacturer)
                    .unwrap_or_else(|| format!("USB serial {:04x}:{:04x}", usb.vid, usb.pid)),
                SerialPortType::BluetoothPort => "Bluetooth serial port".into(),
                SerialPortType::PciPort => "PCI serial port".into(),
                SerialPortType::Unknown => "Serial port".into(),
            };
            (port.port_name, clean(&description))
        })
        .collect();
    // Shorter first keeps COM2 before COM10.
    ports.sort_by(|a, b| (a.0.len(), &a.0).cmp(&(b.0.len(), &b.0)));
    ports
}

fn open_error(name: &str, error: &serialport::Error, ports: &[(String, String)]) -> anyhow::Error {
    let plain = plain(name);
    let listed = ports.iter().any(|(p, _)| p.eq_ignore_ascii_case(plain));
    let name = clean(plain);
    if error.kind == serialport::ErrorKind::Io(ErrorKind::PermissionDenied)
        || (!cfg!(windows) && error.description.contains("denied"))
    {
        return anyhow!("Access to {name} was denied. Add your user to the dialout or uucp group, then sign in again.");
    }
    if listed || (!cfg!(windows) && std::path::Path::new(plain).exists()) {
        return anyhow!(
            "Cannot open {name}: {}. Close other programs that use this port, then try again.",
            clean(&error.description)
        );
    }
    let available: Vec<_> = ports
        .iter()
        .map(|(port, text)| format!("  {port}  {text}"))
        .collect();
    let available = if available.is_empty() {
        "No serial ports were found. Plug in the adapter and check its driver.".to_owned()
    } else {
        format!("Available ports:\r\n{}", available.join("\r\n"))
    };
    anyhow!("Serial port {name} was not found.\r\n{available}")
}

pub fn connect(p: &Profile) -> Link {
    let p = p.clone();
    Link::spawn(move |w| run(w, &p, &System, Duration::from_secs(1)))
}

/// How long a new session waits for an old one that still has its port. Reconnecting starts the
/// new session before the old tab closes.
const HANDOVER: Duration = Duration::from_secs(2);

/// Names of the ports that sessions of this program use.
#[derive(Default)]
struct Claims {
    names: Mutex<Vec<String>>,
    released: Condvar,
}
/// Dropping this lets the next session open the port.
struct Claim {
    claims: Arc<Claims>,
    name: String,
}
impl Claims {
    /// `None` when another session keeps the port longer than `patience`.
    fn take(self: &Arc<Self>, name: &str, patience: Duration) -> Option<Claim> {
        let mut name = plain(name).to_owned();
        if cfg!(windows) {
            name.make_ascii_uppercase();
        }
        let names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        let (mut names, _) = self
            .released
            .wait_timeout_while(names, patience, |n| n.contains(&name))
            .unwrap_or_else(|e| e.into_inner());
        if names.contains(&name) {
            return None;
        }
        names.push(name.clone());
        Some(Claim {
            claims: self.clone(),
            name,
        })
    }
}
impl Drop for Claim {
    fn drop(&mut self) {
        let mut names = self.claims.names.lock().unwrap_or_else(|e| e.into_inner());
        names.retain(|n| *n != self.name);
        self.claims.released.notify_all();
    }
}
/// An open port. The order of the fields closes it before others may open it.
struct Open {
    port: Box<dyn SerialPort>,
    _claim: Claim,
}

/// The ports of this computer. Tests use ports in memory.
trait Ports {
    fn claims(&self) -> Arc<Claims>;
    fn list(&self) -> Vec<(String, String)>;
    fn open(&self, name: &str, s: &Settings) -> serialport::Result<Box<dyn SerialPort>>;
}
struct System;
impl Ports for System {
    fn claims(&self) -> Arc<Claims> {
        static CLAIMS: LazyLock<Arc<Claims>> = LazyLock::new(Default::default);
        CLAIMS.clone()
    }
    fn list(&self) -> Vec<(String, String)> {
        ports()
    }
    fn open(&self, name: &str, s: &Settings) -> serialport::Result<Box<dyn SerialPort>> {
        // serialport adds the \\.\ prefix that COM10 and above need.
        let port = serialport::new(name, s.baud)
            .data_bits(s.data)
            .parity(s.parity)
            .stop_bits(s.stop)
            .flow_control(s.flow)
            .timeout(Duration::from_millis(20))
            .open_native()?;
        #[cfg(windows)]
        tune(&port, s.flow == FlowControl::Hardware);
        Ok(Box::new(port))
    }
}

/// serialport keeps RTS on with RTS/CTS flow control, so the device never learns that this
/// computer cannot keep up. Let the driver control RTS, and give it more room for input.
/// Drivers may refuse either one, and the port works without them.
#[cfg(windows)]
fn tune(port: &serialport::COMPort, hardware: bool) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{Devices::Communication as com, Foundation::HANDLE};
    let handle = HANDLE(port.as_raw_handle());
    // SAFETY: the handle belongs to the open port, and `dcb` is a valid structure.
    unsafe {
        let _ = com::SetupComm(handle, 1 << 16, 1 << 14);
        let mut dcb = com::DCB {
            DCBlength: std::mem::size_of::<com::DCB>() as u32,
            ..Default::default()
        };
        if hardware && com::GetCommState(handle, &mut dcb).is_ok() {
            dcb._bitfield = rts_handshake(dcb._bitfield);
            let _ = com::SetCommState(handle, &dcb);
        }
    }
}
/// fRtsControl uses bits 12 and 13 of the DCB flags. RTS_CONTROL_HANDSHAKE is 2.
#[cfg(windows)]
fn rts_handshake(flags: u32) -> u32 {
    flags & !(3 << 12) | 2 << 12
}

/// Many devices stay silent until the terminal signals that it is ready.
fn signal(port: &mut dyn SerialPort, s: &Settings) {
    let _ = port.write_data_terminal_ready(true);
    if s.flow != FlowControl::Hardware {
        let _ = port.write_request_to_send(true);
    }
}

fn plain(name: &str) -> &str {
    name.strip_prefix(r"\\.\").unwrap_or(name)
}

/// Wait until an unplugged device returns. `None` means that the tab was closed.
fn wait(w: &Worker, name: &str, s: &Settings, ports: &dyn Ports, pause: Duration) -> Option<Open> {
    let mut next = Instant::now() + pause;
    loop {
        // Input for a missing device has nowhere to go.
        match w
            .input
            .recv_timeout(next.saturating_duration_since(Instant::now()))
        {
            Err(RecvTimeoutError::Disconnected) => return None,
            Ok(_) => continue,
            Err(RecvTimeoutError::Timeout) => next = Instant::now() + pause,
        }
        // Look at the list first, because opening a port can start a slow connection.
        let present = ports
            .list()
            .iter()
            .any(|(p, _)| p.eq_ignore_ascii_case(plain(name)))
            || (!cfg!(windows) && std::path::Path::new(name).exists());
        if present {
            // Another tab may have opened the port meanwhile.
            let Some(claim) = ports.claims().take(name, Duration::ZERO) else {
                continue;
            };
            if let Ok(port) = ports.open(name, s) {
                return Some(Open {
                    port,
                    _claim: claim,
                });
            }
        }
    }
}

fn run(w: &Worker, p: &Profile, ports: &dyn Ports, pause: Duration) -> Result<()> {
    let name = device(&p.host)?;
    let s = settings(p)?;
    w.print(&format!(
        "Opening {} at {} baud...\r\n",
        clean(name),
        s.baud
    ));
    let Some(claim) = ports.claims().take(name, HANDOVER) else {
        bail!(
            "Another tab of Signalmast Terminals uses {}. Close that tab, then try again.",
            clean(plain(name))
        );
    };
    let mut open = Open {
        port: ports
            .open(name, &s)
            .map_err(|e| open_error(name, &e, &ports.list()))?,
        _claim: claim,
    };
    let name = &clean(name);
    let mut short = 0;
    loop {
        signal(open.port.as_mut(), &s);
        w.print(&format!("Connected to {name}.\r\n"));
        let start = Instant::now();
        let Err(e) = session(w, open.port.as_mut()) else {
            return Ok(());
        };
        // Release the port, or Windows keeps the name of the old device in use.
        drop(open);
        short = if start.elapsed() < pause {
            short + 1
        } else {
            0
        };
        if short == 3 {
            bail!("Serial device {name} keeps failing: {e}. Check the cable and the driver, then open the session again.");
        }
        w.print(&format!(
            "\r\nSerial device {name} disconnected: {e}.\r\nWaiting for it to return. Close this tab to stop.\r\n"
        ));
        open = match wait(w, name, &s, ports, pause) {
            Some(open) => open,
            None => return Ok(()),
        };
    }
}

/// One thread does both directions: Windows serializes reads and writes on a
/// serial handle, so a second blocked reader would delay every keystroke.
fn session(w: &Worker, port: &mut dyn SerialPort) -> std::io::Result<()> {
    let mut buf = [0; 4096];
    let mut busy = false;
    loop {
        let message = if busy {
            match w.input.try_recv() {
                Ok(message) => Some(message),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        } else {
            match w.input.recv_timeout(Duration::from_millis(15)) {
                Ok(message) => Some(message),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        };
        match message {
            Some(Input::Data(data)) if data == BREAK.as_bytes() => {
                port.set_break()?;
                thread::sleep(Duration::from_millis(250));
                port.clear_break()?;
            }
            Some(Input::Data(data)) => {
                if !write(w, port, &data)? {
                    w.print("\r\nThe device is not accepting data. Input was dropped. Check the flow control setting.\r\n");
                }
            }
            _ => {}
        }
        // This also fails once the device is unplugged.
        let waiting = port.bytes_to_read()? as usize;
        busy = waiting > 0;
        if busy {
            let want = waiting.min(buf.len());
            match port.read(&mut buf[..want]) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    if w.output.send(buf[..n].to_vec()).is_err() {
                        return Ok(());
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

/// False when the device accepted nothing for 5 seconds, so a closed tab still ends.
fn write(w: &Worker, port: &mut dyn SerialPort, mut data: &[u8]) -> std::io::Result<bool> {
    let mut progress = Instant::now();
    while !data.is_empty() {
        match port.write(data) {
            Ok(n) if n > 0 => {
                data = &data[n..];
                progress = Instant::now();
            }
            Err(e) if !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted) => {
                return Err(e)
            }
            _ => {
                if progress.elapsed() > Duration::from_secs(5) {
                    return Ok(false);
                }
                // The port must not stay in use for a tab that is gone. Empty output shows nothing.
                if let Err(TrySendError::Disconnected(_)) = w.output.try_send(vec![]) {
                    return Ok(true);
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_settings_follow_the_profile() {
        let mut p = Profile::default();
        let s = settings(&p).unwrap();
        assert_eq!(
            (s.baud, s.data, s.parity, s.stop, s.flow),
            (
                115200,
                DataBits::Eight,
                Parity::None,
                StopBits::One,
                FlowControl::None
            )
        );
        p.baud = 9600;
        p.serial_data_bits = 7;
        p.serial_parity = "even".into();
        p.serial_stop_bits = 2;
        p.serial_flow = "hard".into();
        assert_eq!(
            settings(&p).unwrap(),
            Settings {
                baud: 9600,
                data: DataBits::Seven,
                parity: Parity::Even,
                stop: StopBits::Two,
                flow: FlowControl::Hardware
            }
        );
        p.serial_data_bits = 9;
        assert!(settings(&p).is_err());
        p.serial_data_bits = 8;
        p.serial_flow = "dtr".into();
        assert!(settings(&p).is_err());
    }

    #[test]
    fn serial_device_names() {
        if cfg!(windows) {
            for good in ["COM1", "com12", r"\\.\COM10"] {
                assert!(device(good).is_ok(), "{good}");
            }
            for bad in ["", "COM0", "COM", "LPT1", "--help", "é1", r"COM1\..\x"] {
                assert!(device(bad).is_err(), "{bad}");
            }
        } else {
            assert!(device("/dev/ttyUSB0").is_ok());
            assert!(device("/dev/../etc/passwd").is_err());
        }
    }

    /// A port in memory, with the calls it received.
    #[derive(Default)]
    struct Line {
        input: std::collections::VecDeque<u8>,
        sent: Vec<u8>,
        calls: Vec<String>,
        gone: bool,
        full: bool,
        /// Somebody has the port, and Windows then refuses to open it again.
        taken: bool,
        claims: Arc<Claims>,
    }
    type Shared = std::sync::Arc<std::sync::Mutex<Line>>;
    struct Memory(Shared);
    impl Drop for Memory {
        fn drop(&mut self) {
            self.0.lock().unwrap().taken = false;
        }
    }
    impl Memory {
        fn call(&self, text: String) -> serialport::Result<()> {
            let mut line = self.0.lock().unwrap();
            if line.gone {
                // ERROR_BAD_COMMAND, the usual answer of a removed USB adapter.
                return Err(std::io::Error::from_raw_os_error(22).into());
            }
            line.calls.push(text);
            Ok(())
        }
    }
    impl std::io::Read for Memory {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let mut line = self.0.lock().unwrap();
            if line.input.is_empty() {
                return Err(ErrorKind::TimedOut.into());
            }
            std::io::Read::read(&mut line.input, buf)
        }
    }
    impl std::io::Write for Memory {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let mut line = self.0.lock().unwrap();
            if line.gone {
                return Err(ErrorKind::PermissionDenied.into());
            }
            // Slow ports take a part of the data, or nothing before the timeout.
            let n = if line.full { 0 } else { buf.len().min(3) };
            line.sent.extend(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl SerialPort for Memory {
        fn name(&self) -> Option<String> {
            None
        }
        fn baud_rate(&self) -> serialport::Result<u32> {
            Ok(9600)
        }
        fn data_bits(&self) -> serialport::Result<DataBits> {
            Ok(DataBits::Eight)
        }
        fn flow_control(&self) -> serialport::Result<FlowControl> {
            Ok(FlowControl::None)
        }
        fn parity(&self) -> serialport::Result<Parity> {
            Ok(Parity::None)
        }
        fn stop_bits(&self) -> serialport::Result<StopBits> {
            Ok(StopBits::One)
        }
        fn timeout(&self) -> Duration {
            Duration::ZERO
        }
        fn set_baud_rate(&mut self, _: u32) -> serialport::Result<()> {
            Ok(())
        }
        fn set_data_bits(&mut self, _: DataBits) -> serialport::Result<()> {
            Ok(())
        }
        fn set_flow_control(&mut self, _: FlowControl) -> serialport::Result<()> {
            Ok(())
        }
        fn set_parity(&mut self, _: Parity) -> serialport::Result<()> {
            Ok(())
        }
        fn set_stop_bits(&mut self, _: StopBits) -> serialport::Result<()> {
            Ok(())
        }
        fn set_timeout(&mut self, _: Duration) -> serialport::Result<()> {
            Ok(())
        }
        fn write_request_to_send(&mut self, on: bool) -> serialport::Result<()> {
            self.call(format!("rts {on}"))
        }
        fn write_data_terminal_ready(&mut self, on: bool) -> serialport::Result<()> {
            self.call(format!("dtr {on}"))
        }
        fn read_clear_to_send(&mut self) -> serialport::Result<bool> {
            Ok(true)
        }
        fn read_data_set_ready(&mut self) -> serialport::Result<bool> {
            Ok(true)
        }
        fn read_ring_indicator(&mut self) -> serialport::Result<bool> {
            Ok(false)
        }
        fn read_carrier_detect(&mut self) -> serialport::Result<bool> {
            Ok(true)
        }
        fn bytes_to_read(&self) -> serialport::Result<u32> {
            let line = self.0.lock().unwrap();
            if line.gone {
                return Err(std::io::Error::from_raw_os_error(22).into());
            }
            Ok(line.input.len() as u32)
        }
        fn bytes_to_write(&self) -> serialport::Result<u32> {
            Ok(0)
        }
        fn clear(&self, _: serialport::ClearBuffer) -> serialport::Result<()> {
            Ok(())
        }
        fn try_clone(&self) -> serialport::Result<Box<dyn SerialPort>> {
            Ok(Box::new(Memory(self.0.clone())))
        }
        fn set_break(&self) -> serialport::Result<()> {
            self.call("break on".into())
        }
        fn clear_break(&self) -> serialport::Result<()> {
            self.call("break off".into())
        }
    }
    struct Fake(Shared);
    impl Ports for Fake {
        fn claims(&self) -> Arc<Claims> {
            self.0.lock().unwrap().claims.clone()
        }
        fn list(&self) -> Vec<(String, String)> {
            let line = self.0.lock().unwrap();
            if line.gone {
                vec![]
            } else {
                vec![(NAME.into(), "Lab adapter".into())]
            }
        }
        fn open(&self, name: &str, s: &Settings) -> serialport::Result<Box<dyn SerialPort>> {
            if std::mem::replace(&mut self.0.lock().unwrap().taken, true) {
                let kind = serialport::ErrorKind::NoDevice;
                return Err(serialport::Error::new(kind, "Access is denied."));
            }
            let port = Memory(self.0.clone());
            port.call(format!("open {name} {}", s.baud))?;
            Ok(Box::new(port))
        }
    }
    const NAME: &str = if cfg!(windows) {
        "COM7"
    } else {
        "/dev/ttyLab7"
    };
    fn session_on(line: &Shared, flow: &str) -> Link {
        let p = Profile {
            host: NAME.into(),
            baud: 9600,
            serial_flow: flow.into(),
            ..Default::default()
        };
        let ports = Fake(line.clone());
        Link::spawn(move |w| run(w, &p, &ports, Duration::from_millis(50)))
    }
    fn until(line: &Shared, done: impl Fn(&Line) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done(&line.lock().unwrap()) {
            let line = line.lock().unwrap();
            assert!(Instant::now() < end, "{:?} {:?}", line.calls, line.sent);
            drop(line);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn serial_session_moves_data_and_sends_break() {
        let line = Shared::default();
        let link = session_on(&line, "");
        crate::telnet::tests::shown(&link, "Connected");
        line.lock().unwrap().input.extend(b"login: ");
        crate::telnet::tests::shown(&link, "login: ");
        let long = "x".repeat(1000);
        link.input.send(Input::Data(long.clone().into())).unwrap();
        until(&line, |l| l.sent == long.as_bytes());
        link.input.send(Input::Data(BREAK.into())).unwrap();
        until(&line, |l| l.calls.last().is_some_and(|c| c == "break off"));
        let expected = [
            &*format!("open {NAME} 9600"),
            "dtr true",
            "rts true",
            "break on",
            "break off",
        ];
        assert_eq!(line.lock().unwrap().calls, expected);
        assert_eq!(
            line.lock().unwrap().sent.len(),
            1000,
            "a break sends no text"
        );
        // The port is released together with the tab.
        drop(link);
        let end = Instant::now() + Duration::from_secs(5);
        while std::sync::Arc::strong_count(&line) > 1 {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn serial_reconnect_waits_for_the_old_session() {
        let line = Shared::default();
        let old = session_on(&line, "");
        crate::telnet::tests::shown(&old, "Connected");
        let opened = |l: &Line| l.calls.iter().filter(|c| c.starts_with("open")).count();
        // The device takes nothing, which is a common reason to reconnect.
        line.lock().unwrap().full = true;
        old.input.send(Input::Data(b"stuck".to_vec())).unwrap();
        thread::sleep(Duration::from_millis(50));
        // The app starts the new session first and then closes the old tab.
        let new = session_on(&line, "");
        thread::sleep(Duration::from_millis(100));
        assert_eq!(opened(&line.lock().unwrap()), 1);
        drop(old);
        crate::telnet::tests::shown(&new, "Connected");
        assert_eq!(opened(&line.lock().unwrap()), 2);
        // A tab that stays open keeps the port.
        let third = session_on(&line, "");
        crate::telnet::tests::shown(&third, "Another tab");
        assert_eq!(opened(&line.lock().unwrap()), 2);
    }

    #[test]
    fn serial_port_of_another_program_fails_at_once() {
        let line = Shared::default();
        line.lock().unwrap().taken = true;
        let start = Instant::now();
        let link = session_on(&line, "");
        crate::telnet::tests::shown(&link, "denied");
        assert!(start.elapsed() < HANDOVER / 2, "{:?}", start.elapsed());
    }

    #[test]
    fn serial_leaves_rts_to_the_driver_with_hardware_flow_control() {
        let line = Shared::default();
        let link = session_on(&line, "hard");
        crate::telnet::tests::shown(&link, "Connected");
        let calls = line.lock().unwrap().calls.clone();
        assert!(calls.iter().any(|c| c == "dtr true"));
        assert!(!calls.iter().any(|c| c.starts_with("rts")), "{calls:?}");
        #[cfg(windows)]
        {
            // RTS always on becomes RTS handshake. Other flags stay.
            assert_eq!(rts_handshake(0x1005), 0x2005);
            assert_eq!(rts_handshake(0xffff_ffff), 0xffff_efff);
        }
    }

    #[test]
    fn serial_waits_for_an_unplugged_device() {
        let line = Shared::default();
        let link = session_on(&line, "");
        crate::telnet::tests::shown(&link, "Connected");
        thread::sleep(Duration::from_millis(80));
        line.lock().unwrap().gone = true;
        let text = crate::telnet::tests::shown(&link, "Waiting for it to return");
        assert!(text.contains(&format!("{NAME} disconnected")), "{text}");
        link.input.send(Input::Data(b"lost".to_vec())).unwrap();
        thread::sleep(Duration::from_millis(150));
        line.lock().unwrap().gone = false;
        crate::telnet::tests::shown(&link, "Connected");
        link.input.send(Input::Data(b"back".to_vec())).unwrap();
        until(&line, |l| l.sent == b"back");
        let calls = line.lock().unwrap().calls.clone();
        assert_eq!(calls.iter().filter(|c| c.starts_with("open")).count(), 2);
        assert_eq!(calls.last().unwrap(), "rts true");
        // Closing the tab also ends the wait.
        line.lock().unwrap().gone = true;
        crate::telnet::tests::shown(&link, "Waiting for it to return");
        drop(link);
        let end = Instant::now() + Duration::from_secs(5);
        while std::sync::Arc::strong_count(&line) > 1 {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn serial_missing_port_lists_the_others() {
        let missing = if cfg!(windows) {
            "COM9999"
        } else {
            "/dev/ttySignalmastMissing"
        };
        let link = connect(&Profile {
            host: missing.into(),
            ..Default::default()
        });
        let text = crate::telnet::tests::shown(&link, "was not found");
        assert!(text.contains(missing));
        let error = serialport::Error::new(serialport::ErrorKind::NoDevice, "denied");
        let listed = [("COM3".to_owned(), "USB adapter".to_owned())];
        if cfg!(windows) {
            let busy = open_error("com3", &error, &listed).to_string();
            assert!(busy.contains("other programs"), "{busy}");
            let gone = open_error("COM4", &error, &listed).to_string();
            assert!(gone.contains("COM3  USB adapter"), "{gone}");
        }
    }
}
