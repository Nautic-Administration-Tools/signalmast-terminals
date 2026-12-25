//! One run of a plugin command: a request goes in, replies come out as lines of JSON.
use super::*;
use serde::Serialize;
use std::{
    io::{self, BufRead, BufReader, Write},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver, Sender},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::Duration,
};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

const MAX_LINE: u64 = 1024 * 1024;
const MAX_REPLIES: usize = 100;
/// Text that a reply can carry.
const MAX_TEXT: usize = 256 * 1024;
const MAX_NOTICE: usize = 500;
const MAX_ERRORS: usize = 4096;
/// Time to read what is left in the pipes after the end.
pub(crate) const DRAIN: Duration = Duration::from_secs(10);

#[derive(Serialize)]
pub struct Request {
    pub protocol: u32,
    /// The id of the command or of the session type.
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<Session>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<Login>,
}
#[derive(Serialize, Clone, Default)]
pub struct Session {
    pub name: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub user: String,
}
/// Wiped from memory after use.
#[derive(Serialize, Zeroize, ZeroizeOnDrop)]
pub struct Login {
    pub username: String,
    pub password: String,
    pub private_key: String,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Reply {
    /// A short text that fades.
    Notice {
        text: String,
    },
    /// A window with text to read or copy.
    Show {
        #[serde(default)]
        title: String,
        text: String,
    },
    /// Text for the terminal, after the user agreed.
    Insert {
        text: String,
    },
    Error {
        text: String,
    },
}
#[derive(Debug, PartialEq)]
pub enum Event {
    Reply(Reply),
    /// The files are not the ones that the user approved. Nothing was started.
    Changed,
    /// The last event. The text tells what went wrong.
    Ended(Result<(), String>),
}

/// A running command. It ends when this is dropped.
pub struct Run {
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}
impl Run {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed)
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        self.stop()
    }
}

#[derive(Clone)]
struct Out {
    events: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
}
impl Out {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
        (self.wake)()
    }
}

/// Check the files of `plugin` against the `approved` digest and run one command. `wake` is called after
/// every event, from another thread.
pub fn start(
    plugin: Plugin,
    approved: String,
    request: Request,
    wake: impl Fn() + Send + Sync + 'static,
) -> Run {
    let (events, received) = channel();
    let out = Out {
        events,
        wake: Arc::new(wake),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let halt = stop.clone();
    thread::spawn(move || {
        let end = match work(&plugin, &approved, &request, &halt, &out) {
            Ok(true) => Ok(()),
            Ok(false) => return out.send(Event::Changed),
            Err(e) => Err(format!("{e:#}")),
        };
        out.send(Event::Ended(end))
    });
    Run {
        events: received,
        stop,
    }
}
/// The tab of a session holds this. The program ends when it goes away.
#[derive(Default)]
pub struct Stop(Arc<Signal>);
impl Stop {
    pub(crate) fn signal(&self) -> Arc<Signal> {
        self.0.clone()
    }
    pub fn stop(&self) {
        self.0.stop()
    }
}
/// Ends a program at once, also while nobody waits for it.
#[derive(Default)]
pub(crate) struct Signal {
    flag: AtomicBool,
    group: Mutex<Option<Arc<Group>>>,
}
impl Signal {
    fn group(&self) -> MutexGuard<'_, Option<Arc<Group>>> {
        self.group.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn stop(&self) {
        self.flag.store(true, Ordering::SeqCst);
        if let Some(group) = &*self.group() {
            group.end()
        }
    }
    pub fn stopped(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}
/// Passwords that a program received. Its error messages must not repeat them.
#[derive(Default)]
pub(crate) struct Secrets(pub Vec<Zeroizing<String>>);
impl Secrets {
    pub fn of(login: Option<&Login>) -> Self {
        let password = login.map(|l| Zeroizing::new(l.password.clone()));
        Self(password.into_iter().collect())
    }
    pub fn hide(&self, text: &str) -> String {
        // Hiding every "a" would make a message useless without protecting much.
        let long = self.0.iter().filter(|s| s.len() > 2);
        long.fold(text.to_owned(), |text, s| text.replace(s.as_str(), "•••"))
    }
}
impl Drop for Stop {
    fn drop(&mut self) {
        self.stop()
    }
}
/// The program of a plugin with its pipes. Dropping it ends the program and everything that it
/// started, and then removes the private copy.
pub(crate) struct Program {
    pub child: Child,
    pub group: Arc<Group>,
    signal: Option<Arc<Signal>>,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    _copy: files::Snapshot,
}
impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        self.group.end();
        let _ = self.child.wait();
        // The number of the program can belong to another one from now on.
        if let Some(signal) = &self.signal {
            signal.group().take();
        }
    }
}
/// Check the files against the approval and start the program. Nothing starts when they changed.
pub(crate) fn launch(
    plugin: &Plugin,
    approved: &str,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Program>> {
    // Only these files run, also when someone changes the folder now.
    let copy = files::Snapshot::new(&plugin.folder, stopped)?;
    if copy.digest != approved {
        return Ok(None);
    }
    // The description that Signalmast read at the start can be older than the approved one.
    let current = Plugin {
        folder: plugin.folder.clone(),
        ..read(copy.path())?
    };
    if current != *plugin {
        return Ok(None);
    }
    let program = plugin.program.as_ref();
    let program = program.context("This plugin has no program for this operating system")?;
    let started = spawn(copy.path(), program);
    let (mut child, group) = started.with_context(|| format!("Could not start {}", plugin.name))?;
    Ok(Some(Program {
        stdin: child.stdin.take(),
        stdout: child.stdout.take(),
        stderr: child.stderr.take(),
        child,
        group: Arc::new(group),
        signal: None,
        _copy: copy,
    }))
}
/// The same for a session. When the files changed, the plugin is turned off.
pub(crate) fn launch_session(
    plugin: &Plugin,
    approved: &str,
    stop: &Arc<Signal>,
) -> Result<Program> {
    if let Some(mut program) = launch(plugin, approved, &|| stop.stopped())? {
        program.signal = Some(stop.clone());
        *stop.group() = Some(program.group.clone());
        // It can have come before there was a program to end.
        ensure!(!stop.stopped(), "Stopped");
        return Ok(program);
    }
    changed(plugin)
}
pub(crate) fn changed<T>(plugin: &Plugin) -> Result<T> {
    let _ = Approvals::set(&plugin.folder, None);
    bail!(
        "{} is off, because its files changed. Look at it in Tools, Plugins before you turn it on \
         again",
        plugin.name
    )
}
/// One message as a line of JSON.
pub(crate) fn line(message: &impl Serialize) -> Result<Zeroizing<Vec<u8>>> {
    // A buffer that has to grow would leave parts of a login behind.
    let mut size = Size(0);
    serde_json::to_writer(&mut size, message)?;
    let mut line = Zeroizing::new(Vec::with_capacity(size.0 + 1));
    serde_json::to_writer(&mut *line, message)?;
    line.push(b'\n');
    Ok(line)
}
/// Why a program ended badly, if it did.
pub(crate) fn failure(status: ExitStatus, errors: &str, login: bool) -> Option<String> {
    if status.success() {
        return None;
    }
    let code = status.code().map_or("a signal".into(), |c| c.to_string());
    let more = match login {
        // Programs often repeat their input there.
        true => "Its error output is hidden, because it had a login",
        false => errors.trim(),
    };
    Some(if more.is_empty() {
        format!("The program ended with {code}")
    } else {
        format!("The program ended with {code}: {more}")
    })
}
/// False when the files changed.
fn work(
    plugin: &Plugin,
    approved: &str,
    request: &Request,
    stop: &Arc<AtomicBool>,
    out: &Out,
) -> Result<bool> {
    let stopped = || stop.load(Ordering::Relaxed);
    let Some(mut program) = launch(plugin, approved, &stopped)? else {
        return Ok(false);
    };
    let line = line(request)?;
    let mut stdin = program.stdin.take().context("No input")?;
    let stdout = program.stdout.take().context("No output")?;
    let stderr = program.stderr.take().context("No error output")?;
    thread::spawn(move || {
        // A plugin that needs nothing can end without reading this.
        let _ = stdin.write_all(&line);
    });
    let (replies, halt) = (out.clone(), stop.clone());
    let secrets = Secrets::of(request.login.as_ref());
    let reader = later(move || {
        let result = listen(stdout, &replies, &secrets);
        if result.is_err() {
            halt.store(true, Ordering::Relaxed)
        }
        result
    });
    let errors = later(move || tail(stderr));
    let status = loop {
        if let Some(status) = program.child.try_wait()? {
            break Some(status);
        }
        if stopped() {
            let _ = program.child.kill();
            break None;
        }
        thread::sleep(Duration::from_millis(30))
    };
    // Programs that it left behind would keep the pipes open.
    program.group.end();
    let failed = reader
        .recv_timeout(DRAIN)
        .unwrap_or_else(|_| bail!("The plugin left a program behind that keeps its output open"))?;
    let errors = errors.recv_timeout(DRAIN).unwrap_or_default();
    let Some(status) = status else {
        bail!("Stopped")
    };
    // An error reply already told the user.
    if let Some(why) = failure(status, &errors, request.login.is_some()).filter(|_| !failed) {
        bail!(why)
    }
    Ok(true)
}
/// Counts the bytes that it gets.
struct Size(usize);
impl Write for Size {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0 += data.len();
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
/// The result of work on another thread.
pub(crate) fn later<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = channel();
    thread::spawn(move || tx.send(work()));
    rx
}
fn spawn(folder: &Path, program: &Path) -> Result<(Child, Group)> {
    let mut command = std::process::Command::new(inside(folder, program)?);
    command
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // These can hold the token of a shared catalog.
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_uppercase();
        if ["SIGNALMAST_", "HARBOR_"]
            .iter()
            .any(|s| upper.starts_with(s))
        {
            command.env_remove(name);
        }
    }
    // No console window, and nothing runs before the group holds the program.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000 | 0x4);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    match Group::new(&child) {
        Ok(group) => Ok((child, group)),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(e)
        }
    }
}
/// Pass every reply on. True when one of them was an error.
fn listen(from: impl Read, out: &Out, secrets: &Secrets) -> Result<bool> {
    let mut from = BufReader::new(from);
    let (mut line, mut failed) = (Zeroizing::new(vec![]), false);
    let mut count = 0;
    loop {
        line.clear();
        let n = from.by_ref().take(MAX_LINE).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(failed);
        }
        ensure!(
            line.ends_with(b"\n") || (n as u64) < MAX_LINE,
            "The plugin sent a line that is too long"
        );
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        count += 1;
        ensure!(count <= MAX_REPLIES, "The plugin sent too many messages");
        let reply = serde_json::from_slice(&line)
            .context("The plugin sent something that Signalmast does not understand")?;
        let mut reply = limited(reply);
        if let Reply::Error { text } = &mut reply {
            *text = secrets.hide(text);
            failed = true
        }
        out.send(Event::Reply(reply))
    }
}
fn limited(reply: Reply) -> Reply {
    let cut = |text: String, most: usize| -> String {
        if text.chars().nth(most).is_none() {
            return text;
        }
        text.chars().take(most).chain("…".chars()).collect()
    };
    match reply {
        Reply::Notice { text } => Reply::Notice {
            text: cut(text, MAX_NOTICE),
        },
        Reply::Error { text } => Reply::Error {
            text: cut(text, MAX_NOTICE * 4),
        },
        Reply::Show { title, text } => Reply::Show {
            title: shown(&title),
            text: cut(text, MAX_TEXT),
        },
        // Half a command can do harm, so this one is refused as a whole.
        Reply::Insert { text } if text.len() > MAX_TEXT => Reply::Error {
            text: "The plugin sent too much text for the terminal".into(),
        },
        reply => reply,
    }
}
/// The end of what a program writes to its error output.
pub(crate) fn tail(mut from: impl Read) -> String {
    let (mut kept, mut buffer) = (vec![], [0; 4096]);
    loop {
        match from.read(&mut buffer) {
            Ok(0) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
            Ok(n) => {
                kept.extend_from_slice(&buffer[..n]);
                let extra = kept.len().saturating_sub(MAX_ERRORS);
                kept.drain(..extra);
            }
        }
    }
    let text = String::from_utf8_lossy(&kept);
    let plain = |c: &char| !c.is_control() || *c == '\n';
    text.chars().filter(plain).collect()
}

/// The program with everything it starts.
#[cfg(windows)]
pub(crate) struct Group(windows::Win32::Foundation::HANDLE);
// SAFETY: a handle of a job object works on every thread.
#[cfg(windows)]
unsafe impl Send for Group {}
// SAFETY: ending the group is the only shared use, and Windows allows it from several threads.
#[cfg(windows)]
unsafe impl Sync for Group {}
#[cfg(windows)]
impl Group {
    /// Put the suspended program in a group and let it run.
    fn new(child: &Child) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, System::JobObjects::*};
        // SAFETY: the structure lives through the call and has the size that is given. The
        // process handle belongs to `child`, which is still there.
        unsafe {
            let group = Self(CreateJobObjectW(None, None)?);
            // Windows also ends the group when Signalmast itself ends in any way.
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                group.0,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            AssignProcessToJobObject(group.0, HANDLE(child.as_raw_handle()))?;
            resume(child.id())?;
            Ok(group)
        }
    }
    pub(crate) fn end(&self) {
        // SAFETY: the handle stays open until this value is dropped.
        let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
    }
}
/// A new program that is suspended has one thread.
#[cfg(windows)]
fn resume(process: u32) -> Result<()> {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::{
            Diagnostics::ToolHelp::*,
            Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
        },
    };
    // SAFETY: the entry has the size that it tells, and every handle is closed once.
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)?;
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let (mut more, mut resumed) = (Thread32First(all, &mut entry).is_ok(), false);
        while more {
            if entry.th32OwnerProcessID == process {
                if let Ok(thread) = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) {
                    resumed |= ResumeThread(thread) != u32::MAX;
                    let _ = CloseHandle(thread);
                }
            }
            more = Thread32Next(all, &mut entry).is_ok()
        }
        let _ = CloseHandle(all);
        ensure!(resumed, "Windows did not let the program run");
    }
    Ok(())
}
#[cfg(windows)]
impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: this is the only owner of the handle.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}
#[cfg(not(windows))]
pub(crate) struct Group(u32);
#[cfg(not(windows))]
impl Group {
    fn new(child: &Child) -> Result<Self> {
        Ok(Self(child.id()))
    }
    pub(crate) fn end(&self) {
        let group = format!("-{}", self.0);
        let _ = std::process::Command::new("kill")
            .args(["-KILL", "--", &group])
            .stderr(Stdio::null())
            .status();
    }
}
