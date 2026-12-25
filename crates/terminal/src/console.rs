//! Consoles for local programs and OpenSSH on Windows. The console host of Windows drops
//! pictures. Microsoft's newer one passes them on, so it is used when its two files, conpty.dll
//! and OpenConsole.exe, are beside Signalmast. portable-pty would accept a conpty.dll from the
//! current folder or PATH, so consoles are made here.
use anyhow::{Context, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    ffi::c_void,
    fs::File,
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    sync::OnceLock,
};
use windows::{
    core::{s, HRESULT, PCWSTR, PWSTR},
    Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Console::{
                ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole,
                SetConsoleCtrlHandler, COORD, HPCON,
            },
            LibraryLoader::{
                GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            },
            Pipes::CreatePipe,
            Threading::{
                CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
                TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
                CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
                LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW,
            },
        },
    },
};

const INHERIT_CURSOR: u32 = 1;
const RESIZE_QUIRK: u32 = 2;
const WIN32_INPUT: u32 = 4;
/// Count columns by character, like the screen model, and not by grapheme.
const WIDTH_BY_CHARACTER: u32 = 0x10;

type Create = unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> HRESULT;
type Resize = unsafe extern "system" fn(HPCON, COORD) -> HRESULT;
type Close = unsafe extern "system" fn(HPCON);
/// The console host that comes with Signalmast.
#[derive(Clone, Copy)]
pub struct Host {
    create: Create,
    resize: Resize,
    close: Close,
}
impl Host {
    /// Nothing when the files are missing or unusable. Windows' own host works then.
    pub fn load(folder: &Path) -> Option<Self> {
        let library = folder.join("conpty.dll");
        if !folder.is_absolute() || !library.is_file() || !folder.join("OpenConsole.exe").is_file()
        {
            return None;
        }
        let library = wide(library.as_os_str());
        // SAFETY: the path is absolute, and the functions have the types that Microsoft documents.
        // The library is never unloaded.
        unsafe {
            let library = LoadLibraryExW(
                PCWSTR(library.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .ok()?;
            type Any = unsafe extern "system" fn() -> isize;
            let create = GetProcAddress(library, s!("ConptyCreatePseudoConsole"))?;
            let resize = GetProcAddress(library, s!("ConptyResizePseudoConsole"))?;
            let close = GetProcAddress(library, s!("ConptyClosePseudoConsole"))?;
            Some(Self {
                create: std::mem::transmute::<Any, Create>(create),
                resize: std::mem::transmute::<Any, Resize>(resize),
                close: std::mem::transmute::<Any, Close>(close),
            })
        }
    }
    pub fn bundled() -> Option<Self> {
        static HOST: OnceLock<Option<Host>> = OnceLock::new();
        *HOST.get_or_init(|| Self::load(std::env::current_exe().ok()?.parent()?))
    }
}

pub struct Console {
    pseudo: HPCON,
    host: Option<Host>,
    size: std::cell::Cell<PtySize>,
    output: File,
    input: std::cell::RefCell<Option<File>>,
}
impl Console {
    /// Start a program in a new console. A host that fails is replaced by the one of Windows.
    pub fn start(
        host: Option<Host>,
        command: &CommandBuilder,
        size: PtySize,
    ) -> Result<(Self, Program)> {
        let console = match host.map(|host| Self::open(Some(host), size)) {
            Some(Ok(console)) => console,
            _ => Self::open(None, size)?,
        };
        let program = console.spawn(command)?;
        Ok((console, program))
    }
    fn open(host: Option<Host>, size: PtySize) -> Result<Self> {
        let (input, writer) = pipe()?;
        let (output, sink) = pipe()?;
        let flags = INHERIT_CURSOR | RESIZE_QUIRK | WIN32_INPUT;
        let (read, write) = (HANDLE(input.as_raw_handle()), HANDLE(sink.as_raw_handle()));
        // SAFETY: the host duplicates both handles, which are open during the call.
        let pseudo = unsafe {
            match host {
                Some(host) => {
                    let mut pseudo = HPCON::default();
                    let flags = flags | WIDTH_BY_CHARACTER;
                    (host.create)(coord(size), read, write, flags, &mut pseudo).ok()?;
                    pseudo
                }
                None => CreatePseudoConsole(coord(size), read, write, flags)?,
            }
        };
        Ok(Self {
            pseudo,
            host,
            size: size.into(),
            output: output.into(),
            input: Some(writer.into()).into(),
        })
    }
    /// True when pictures reach the terminal.
    pub fn shows_pictures(&self) -> bool {
        self.host.is_some()
    }
    fn spawn(&self, command: &CommandBuilder) -> Result<Program> {
        let args = command.get_argv();
        let program = find(args.first().context("No program")?.as_ref());
        let mut line = Vec::new();
        for (i, arg) in std::iter::once(program.as_os_str())
            .chain(args.iter().skip(1).map(|a| a.as_os_str()))
            .enumerate()
        {
            if i > 0 {
                line.push(u16::from(b' '));
            }
            quote(arg.encode_wide(), &mut line)?;
        }
        line.push(0);
        let mut variables: Vec<_> = command.iter_full_env_as_str().collect();
        variables.sort_by_key(|(name, _)| name.to_uppercase());
        let mut environment: Vec<u16> = vec![];
        for (name, value) in variables {
            environment.extend(format!("{name}={value}").encode_utf16().filter(|c| *c != 0));
            environment.push(0);
        }
        environment.push(0);
        let home = std::env::var_os("USERPROFILE").filter(|h| Path::new(h).is_dir());
        let folder = command.get_cwd().cloned().or(home).map(|h| wide(&h));
        let program = wide(program.as_os_str());
        // SAFETY: all buffers outlive the call, and the attribute list is as large as asked for.
        // Standard handles are invalid, so that the program uses its console.
        unsafe {
            // Programs inherit it when Signalmast was started with Ctrl+C turned off.
            let _ = SetConsoleCtrlHandler(None, false);
            let mut length = 0;
            let _ = InitializeProcThreadAttributeList(
                LPPROC_THREAD_ATTRIBUTE_LIST::default(),
                1,
                0,
                &mut length,
            );
            let mut list = vec![0_usize; length.div_ceil(size_of::<usize>())];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(list.as_mut_ptr().cast());
            InitializeProcThreadAttributeList(list, 1, 0, &mut length)?;
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
            startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
            startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
            startup.lpAttributeList = list;
            let mut process = PROCESS_INFORMATION::default();
            let result = UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                Some(self.pseudo.0 as *const c_void),
                size_of::<HPCON>(),
                None,
                None,
            )
            .and_then(|_| {
                CreateProcessW(
                    PCWSTR(program.as_ptr()),
                    PWSTR(line.as_mut_ptr()),
                    None,
                    None,
                    false,
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                    Some(environment.as_ptr().cast()),
                    folder
                        .as_ref()
                        .map_or(PCWSTR::null(), |h| PCWSTR(h.as_ptr())),
                    &startup.StartupInfo,
                    &mut process,
                )
            });
            DeleteProcThreadAttributeList(list);
            // Callers explain errors of the system, such as a missing file.
            result.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))?;
            drop(OwnedHandle::from_raw_handle(process.hThread.0));
            Ok(Program(OwnedHandle::from_raw_handle(process.hProcess.0)))
        }
    }
}
// SAFETY: a pseudo console has no thread of its own. Its handle can move between threads.
unsafe impl Send for Console {}
impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: the handle is open and not used again.
        unsafe {
            match self.host {
                Some(host) => (host.close)(self.pseudo),
                None => ClosePseudoConsole(self.pseudo),
            }
        }
    }
}
impl MasterPty for Console {
    fn resize(&self, size: PtySize) -> Result<()> {
        // SAFETY: the handle is open.
        unsafe {
            match self.host {
                Some(host) => (host.resize)(self.pseudo, coord(size)).ok()?,
                None => ResizePseudoConsole(self.pseudo, coord(size))?,
            }
        }
        self.size.set(size);
        Ok(())
    }
    fn get_size(&self) -> Result<PtySize> {
        Ok(self.size.get())
    }
    fn try_clone_reader(&self) -> Result<Box<dyn io::Read + Send>> {
        Ok(Box::new(self.output.try_clone()?))
    }
    fn take_writer(&self) -> Result<Box<dyn io::Write + Send>> {
        let input = self.input.take().context("The input is in use")?;
        Ok(Box::new(input))
    }
}

/// A program in a console.
#[derive(Debug)]
pub struct Program(OwnedHandle);
impl Program {
    pub fn wait(&self) {
        // SAFETY: the handle is open.
        unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), INFINITE) };
    }
    #[cfg(test)]
    pub fn code(&self) -> u32 {
        let mut code = 0;
        // SAFETY: the handle is open.
        let result = unsafe {
            windows::Win32::System::Threading::GetExitCodeProcess(
                HANDLE(self.0.as_raw_handle()),
                &mut code,
            )
        };
        result.map_or(u32::MAX, |_| code)
    }
}
impl ChildKiller for Program {
    fn kill(&mut self) -> io::Result<()> {
        // SAFETY: the handle is open.
        Ok(unsafe { TerminateProcess(HANDLE(self.0.as_raw_handle()), 1) }?)
    }
    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        match self.0.try_clone() {
            Ok(handle) => Box::new(Self(handle)),
            Err(_) => Box::new(Gone),
        }
    }
}
#[derive(Debug)]
struct Gone;
impl ChildKiller for Gone {
    fn kill(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(Self)
    }
}

fn coord(size: PtySize) -> COORD {
    COORD {
        X: size.cols as i16,
        Y: size.rows as i16,
    }
}
fn pipe() -> Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: the call sets both handles, which have no other owner.
    unsafe {
        CreatePipe(&mut read, &mut write, None, 0)?;
        Ok((
            OwnedHandle::from_raw_handle(read.0),
            OwnedHandle::from_raw_handle(write.0),
        ))
    }
}
fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}
/// A bare name is looked up in PATH only, and never in the current folder.
fn find(program: &Path) -> PathBuf {
    if program.components().count() > 1 {
        return program.into();
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| {
            let exact = folder.join(program);
            let mut name = exact.clone().into_os_string();
            name.push(".exe");
            [exact, name.into()]
        })
        .find(|p| p.is_file())
        .unwrap_or_else(|| program.into())
}
/// Quote an argument the way that Windows programs split their command line.
fn quote(arg: impl Iterator<Item = u16>, line: &mut Vec<u16>) -> Result<()> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let arg: Vec<u16> = arg.collect();
    anyhow::ensure!(!arg.contains(&0), "An argument has a zero character");
    if !arg.is_empty() && !arg.iter().any(|c| matches!(*c, 9..=13 | 32 | QUOTE)) {
        line.extend(arg);
        return Ok(());
    }
    line.push(QUOTE);
    let mut slashes = 0;
    for c in arg {
        if c == QUOTE {
            // Backslashes before a quote count double.
            line.extend(std::iter::repeat_n(SLASH, slashes + 1));
        }
        slashes = if c == SLASH { slashes + 1 } else { 0 };
        line.push(c);
    }
    line.extend(std::iter::repeat_n(SLASH, slashes));
    line.push(QUOTE);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_the_command_line() {
        use windows::Win32::{
            Foundation::{LocalFree, HLOCAL},
            UI::Shell::CommandLineToArgvW,
        };
        let args = [
            "plain",
            "",
            "two words",
            r"C:\dir\",
            r"C:\my dir\",
            r#"say "hi""#,
            r#"\\"\"#,
            "tab\there",
            r#"-oProxyCommand="C:\a b\x.exe" -W %h:%p"#,
            "日本",
        ];
        let mut line: Vec<u16> = "program".encode_utf16().collect();
        for arg in args {
            line.push(32);
            quote(arg.encode_utf16(), &mut line).unwrap();
        }
        line.push(0);
        let mut count = 0;
        // SAFETY: the line ends with a zero, and the result has `count` strings.
        let found: Vec<String> = unsafe {
            let list = CommandLineToArgvW(PCWSTR(line.as_ptr()), &mut count);
            let found = (1..count as usize)
                .map(|i| (*list.add(i)).to_string().unwrap())
                .collect();
            let _ = LocalFree(HLOCAL(list.cast()));
            found
        };
        assert_eq!(found, args);
        assert!(quote([65, 0].into_iter(), &mut line).is_err());
    }
    #[test]
    fn incomplete_or_damaged_hosts_are_not_used() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Host::load(dir.path()).is_none());
        std::fs::write(dir.path().join("conpty.dll"), "not a library").unwrap();
        assert!(Host::load(dir.path()).is_none());
        std::fs::write(dir.path().join("OpenConsole.exe"), "").unwrap();
        assert!(Host::load(dir.path()).is_none());
        // Another library has none of the functions.
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        std::fs::copy(system.join("version.dll"), dir.path().join("conpty.dll")).unwrap();
        assert!(Host::load(dir.path()).is_none());
        assert!(Host::load(Path::new(".")).is_none());
    }
    #[test]
    fn a_failing_host_is_replaced() {
        unsafe extern "system" fn create(
            _: COORD,
            _: HANDLE,
            _: HANDLE,
            _: u32,
            _: *mut HPCON,
        ) -> HRESULT {
            HRESULT(-1)
        }
        unsafe extern "system" fn resize(_: HPCON, _: COORD) -> HRESULT {
            HRESULT(0)
        }
        unsafe extern "system" fn close(_: HPCON) {}
        let host = Host {
            create,
            resize,
            close,
        };
        let mut command = CommandBuilder::new("cmd.exe");
        command.args(["/D", "/C", "exit 7"]);
        let (console, program) = Console::start(Some(host), &command, PtySize::default()).unwrap();
        assert!(!console.shows_pictures());
        // Windows waits for its output while the console closes.
        let mut reader = console.try_clone_reader().unwrap();
        let mut writer = console.take_writer().unwrap();
        std::thread::spawn(move || io::copy(&mut reader, &mut io::sink()));
        writer.write_all(b"\x1b[1;1R").unwrap();
        program.wait();
        assert_eq!(program.code(), 7);
        assert!(find(Path::new("cmd.exe")).is_absolute());
        assert_eq!(
            find(Path::new("no such program")),
            Path::new("no such program")
        );
        let missing = CommandBuilder::new("no such program");
        let error = Console::start(None, &missing, PtySize::default())
            .err()
            .unwrap();
        let error = error.downcast_ref::<io::Error>().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
