//! Hand a web address or a folder to the system. No shell and no command line takes part, so
//! characters such as `=`, `,`, `&` and spaces keep their meaning.
use crate::protocol::{validate, Kind, Profile};
use anyhow::{ensure, Result};
use std::path::{Path, MAIN_SEPARATOR};

/// The checked text to open. It is always a web address or an existing folder.
fn target(p: &Profile) -> Result<String> {
    validate(p)?;
    let value = p.host.trim();
    if p.kind == Kind::Browser {
        // Windows cuts off longer addresses.
        ensure!(value.len() <= 2048, "This web address is too long to open");
        return Ok(value.into());
    }
    ensure!(p.kind == Kind::File, "Not a web page or folder");
    ensure!(
        Path::new(value).is_dir(),
        "This folder does not exist. Enter the absolute path to a folder"
    );
    // Without the separator Windows would prefer a program: C:\Tools could start C:\Tools.exe.
    Ok(if value.ends_with(['/', MAIN_SEPARATOR]) {
        value.into()
    } else {
        format!("{value}{MAIN_SEPARATOR}")
    })
}

#[cfg(windows)]
mod system {
    use super::*;
    use windows::{
        core::{w, HSTRING, PCWSTR},
        Win32::{
            System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
            UI::{
                Shell::{
                    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
                },
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
    };

    /// The target is the object to open, never a parameter of a program.
    pub fn request(target: &HSTRING) -> SHELLEXECUTEINFOW {
        SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("open"),
            lpFile: PCWSTR(target.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        }
    }

    /// Runs on its own thread, because the shell handles window messages while it works.
    pub fn open(target: String) -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let text = HSTRING::from(&target);
            // SAFETY: the strings live until the call returns, and COM stays on this thread.
            let result = unsafe {
                let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let result = ShellExecuteExW(&mut request(&text));
                if com.is_ok() {
                    CoUninitialize()
                }
                result
            };
            let _ = tx.send(result);
        });
        // A slow browser start is not a failure.
        match rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Err(e)) => anyhow::bail!("Windows could not open it: {}", e.message()),
            _ => Ok(()),
        }
    }
}
#[cfg(not(windows))]
mod system {
    use super::*;
    pub fn open(target: String) -> Result<()> {
        let program = if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "xdg-open"
        };
        let mut client = std::process::Command::new(program).arg(target).spawn()?;
        std::thread::spawn(move || client.wait());
        Ok(())
    }
}

/// The same checks as [`open`], without opening anything.
pub fn check(p: &Profile) -> Result<()> {
    target(p).map(|_| ())
}
pub fn open(p: &Profile) -> Result<()> {
    system::open(target(p)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(kind: Kind, host: &str) -> Profile {
        Profile {
            kind,
            host: host.into(),
            ..Default::default()
        }
    }

    #[test]
    fn web_addresses_stay_whole() {
        let url = "https://example.org/a,b?x=1&y=%20,=z&u=\u{e9}#t=/root,1";
        assert_eq!(target(&profile(Kind::Browser, url)).unwrap(), url);
        #[cfg(windows)]
        {
            let text = windows::core::HSTRING::from(url);
            let r = system::request(&text);
            // SAFETY: both strings outlive the request.
            unsafe {
                assert_eq!(r.lpFile.to_string().unwrap(), url);
                assert_eq!(r.lpVerb.to_string().unwrap(), "open");
            }
            assert!(r.lpParameters.is_null() && r.lpClass.is_null());
        }
        let long = format!("https://example.org/{}", "a".repeat(3000));
        for bad in [
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "ms-settings:",
            "C:\\Windows\\System32\\calc.exe",
            "https://user:secret@example.org/",
            "https://example.org/ --flag",
            "https://example.org/\"x",
            &long,
        ] {
            assert!(target(&profile(Kind::Browser, bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn folders_never_start_a_program() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("a, b =c");
        std::fs::create_dir(&folder).unwrap();
        // Windows would run this for the same name without a separator.
        std::fs::write(dir.path().join("a, b =c.exe"), "").unwrap();
        let text = folder.to_string_lossy().into_owned();
        let opened = target(&profile(Kind::File, &text)).unwrap();
        assert_eq!(opened, format!("{text}{MAIN_SEPARATOR}"));
        assert_eq!(target(&profile(Kind::File, &opened)).unwrap(), opened);
        let program = format!("{text}.exe");
        for bad in [program.as_str(), "relative", ""] {
            assert!(target(&profile(Kind::File, bad)).is_err(), "{bad}");
        }
        assert!(target(&profile(Kind::Ssh, "host")).is_err());
    }
}
