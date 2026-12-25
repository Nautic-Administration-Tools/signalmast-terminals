use super::Kind;
#[cfg(not(windows))]
use anyhow::bail;
use anyhow::{ensure, Context, Result};
use std::{
    env,
    path::{Path, PathBuf},
};

#[cfg(windows)]
pub(super) fn system_file(name: &str) -> String {
    PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("System32")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// Locate a program without starting it. Relative PATH entries are ignored, so a file in the
/// working directory is never picked up.
pub(super) fn find(program: &str) -> Option<PathBuf> {
    let direct = Path::new(program);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.into());
    }
    let mut dirs: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect();
    if cfg!(target_os = "macos") {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    let name = if cfg!(windows) && direct.extension().is_none() {
        format!("{program}.exe")
    } else {
        program.into()
    };
    dirs.into_iter().map(|dir| dir.join(&name)).find(|p| {
        // Store apps are reparse points that is_file() cannot follow.
        p.is_file() || (cfg!(windows) && p.symlink_metadata().is_ok_and(|m| !m.is_dir()))
    })
}

#[cfg(windows)]
fn program_files() -> Vec<PathBuf> {
    ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(env::var_os)
        .map(PathBuf::from)
        .chain(env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Programs")))
        .filter(|p| p.is_absolute())
        .collect()
}

/// Git Bash. The `bash.exe` in System32 and WindowsApps starts WSL instead.
#[cfg(windows)]
fn git_bash() -> Option<PathBuf> {
    let installed = program_files()
        .into_iter()
        .map(|dir| dir.join(r"Git\bin\bash.exe"));
    let beside_git = find("git").and_then(|git| {
        let root = git.parent()?.parent()?;
        Some(root.join(r"bin\bash.exe"))
    });
    installed
        .chain(beside_git)
        .find(|p| p.is_file())
        .or_else(|| {
            find("bash").filter(|p| {
                let path = p.to_string_lossy().to_ascii_lowercase();
                !path.contains(r"\system32\") && !path.contains(r"\windowsapps\")
            })
        })
}

pub(super) fn shell_path(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    return match name {
        "cmd" => find(&system_file("cmd.exe")),
        "bash" => git_bash(),
        "pwsh" => find("pwsh").or_else(|| {
            program_files()
                .into_iter()
                .map(|dir| dir.join(r"PowerShell\7\pwsh.exe"))
                .find(|p| p.is_file())
        }),
        _ => find(&shell().0),
    };
    #[cfg(not(windows))]
    find(if name.is_empty() { "/bin/sh" } else { name })
}

/// The shells found on this computer. Reads the disk, so call it from a worker thread.
pub fn shells() -> Vec<&'static str> {
    SHELLS
        .iter()
        .copied()
        .filter(|name| name.is_empty() || shell_path(name).is_some())
        .collect()
}

pub fn shell_label(name: &str) -> &str {
    match name {
        "" => "System default",
        "powershell" => "Windows PowerShell",
        "pwsh" => "PowerShell 7",
        "cmd" => "Command Prompt",
        "bash" if cfg!(windows) => "Git Bash",
        other => other,
    }
}

/// `wsl.exe -l -q` writes UTF-16 unless WSL_UTF8 is set.
pub(super) fn wsl_names(output: &[u8]) -> Vec<String> {
    let text = if output.contains(&0) {
        let units: Vec<_> = output
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(output).into_owned()
    };
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && !s.starts_with('-')
                && !s.starts_with("docker-desktop")
                && !s.chars().any(char::is_control)
        })
        .map(str::to_owned)
        .collect()
}

/// Installed WSL distributions. Blocks for up to five seconds, so call it from a worker thread.
pub fn wsl_distributions() -> Result<Vec<String>> {
    use std::{io::Read, process, time};
    let program = wsl().context(WSL_MISSING)?;
    let mut command = process::Command::new(program);
    command
        .args(["-l", "-q"])
        .stdin(process::Stdio::null())
        .stdout(process::Stdio::piped())
        .stderr(process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn()?;
    let pipe = child.stdout.take().context("No output from WSL")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let result = pipe.take(65536).read_to_end(&mut output).map(|_| output);
        let _ = tx.send(result);
    });
    let output = rx.recv_timeout(time::Duration::from_secs(5));
    // A stuck WSL service must not keep the client alive.
    let mut status = None;
    if output.is_ok() {
        for _ in 0..20 {
            status = child.try_wait()?;
            if status.is_some() {
                break;
            }
            std::thread::sleep(time::Duration::from_millis(50));
        }
    }
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let names = wsl_names(&output.context("WSL did not answer. Try again, or type the name.")??);
    // Without distributions, WSL prints its help instead of names and fails.
    ensure!(
        !names.is_empty() && status.is_some_and(|s| s.success()),
        "No WSL distributions found. Install one with: wsl --install"
    );
    Ok(names)
}

pub(super) const WSL_MISSING: &str =
    "WSL is not installed. Open PowerShell as administrator and run: wsl --install";

pub(super) fn wsl() -> Option<PathBuf> {
    #[cfg(windows)]
    return find(&system_file("wsl.exe"));
    #[cfg(not(windows))]
    None
}

/// An external program that a session type needs on this computer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Requirement {
    pub program: &'static str,
    pub help: &'static str,
}

pub fn requirement(kind: Kind) -> Option<Requirement> {
    let (program, help) = match kind {
        // Mosh starts its server over SSH.
        _ if kind.ssh() || kind == Kind::Mosh => (
            "ssh",
            if cfg!(windows) {
                "Add OpenSSH Client in Windows Settings, Optional features."
            } else {
                "Install the OpenSSH client package."
            },
        ),
        Kind::Wsl => ("wsl", WSL_MISSING),
        Kind::Rdp if !cfg!(windows) => (
            "FreeRDP",
            "Install FreeRDP and put sdl-freerdp or xfreerdp on PATH.",
        ),
        _ => return None,
    };
    Some(Requirement { program, help })
}

pub(super) fn not_found(kind: Kind, program: &str) -> String {
    let name = Path::new(program)
        .file_stem()
        .map_or(program.into(), |s| s.to_string_lossy());
    match requirement(kind) {
        Some(r) if program != "mosh" => {
            format!("{} was not found. {}", r.program, r.help)
        }
        _ if kind == Kind::Local => {
            format!("{name} was not found. Install it or select another shell.")
        }
        _ if kind.built_in() && kind != Kind::Plugin => format!(
            "{name} was not found. Install it, or open this session in the Signalmast desktop app, which needs no extra program."
        ),
        _ => format!("{name} was not found. Install it and put it on PATH."),
    }
}

/// Explain what to install when this session type cannot start here. Reads the disk, so call
/// it from a worker thread.
pub fn missing(kind: Kind) -> Option<String> {
    let found = match kind {
        _ if kind.ssh() || kind == Kind::Mosh => find(&openssh("ssh")).is_some(),
        Kind::Wsl => wsl().is_some(),
        #[cfg(not(windows))]
        Kind::Rdp => freerdp().is_ok(),
        _ => true,
    };
    (!found).then(|| not_found(kind, ""))
}

pub(super) fn x_server() -> Option<PathBuf> {
    #[cfg(windows)]
    return find("vcxsrv").or_else(|| {
        program_files()
            .into_iter()
            .map(|dir| dir.join(r"VcXsrv\vcxsrv.exe"))
            .find(|p| p.is_file())
    });
    #[cfg(not(windows))]
    find("Xephyr")
}

/// Prefer the OpenSSH client that ships with Windows.
pub(super) fn openssh(program: &str) -> String {
    #[cfg(windows)]
    {
        let bundled = system_file(&format!(r"OpenSSH\{program}.exe"));
        if Path::new(&bundled).is_file() {
            return bundled;
        }
    }
    program.to_owned()
}

pub(super) fn shell() -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        (
            system_file(r"WindowsPowerShell\v1.0\powershell.exe"),
            vec!["-NoLogo".into()],
        )
    }
    #[cfg(not(windows))]
    {
        let shell = env::var("SHELL")
            .ok()
            .filter(|s| {
                let p = PathBuf::from(s);
                p.is_absolute() && p.is_file()
            })
            .unwrap_or_else(|| "/bin/sh".into());
        (shell, vec!["-i".into()])
    }
}

#[cfg(not(windows))]
pub(super) fn freerdp() -> Result<String> {
    let mut paths: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect();
    if cfg!(target_os = "macos") {
        paths.extend([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ]);
    }
    for program in ["sdl-freerdp3", "sdl-freerdp", "xfreerdp3", "xfreerdp"] {
        if let Some(path) = paths
            .iter()
            .map(|dir| dir.join(program))
            .find(|p| p.is_file())
        {
            return Ok(path.to_string_lossy().into_owned());
        }
    }
    bail!("Install FreeRDP and put sdl-freerdp or xfreerdp on PATH")
}

#[cfg(windows)]
pub const SHELLS: &[&str] = &["", "powershell", "pwsh", "cmd", "bash"];
#[cfg(not(windows))]
pub const SHELLS: &[&str] = &["", "bash", "zsh", "fish", "sh", "pwsh"];

/// The full path of a program, or an error that says what to install.
pub fn installed(kind: Kind, program: &str) -> Result<String> {
    let path = find(program).with_context(|| not_found(kind, program))?;
    Ok(path.to_string_lossy().into_owned())
}
