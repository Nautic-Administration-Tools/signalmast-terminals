//! Temporary files that only the current user can open.
use std::{io, path::Path};

/// OpenSSH refuses a private key that other accounts can read, and a temporary folder may grant
/// others access. The file therefore gets its own permissions when it is created.
pub fn file(prefix: &str) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new().prefix(prefix).make(create)
}
/// The same with an ending, in a folder of its own that the caller made.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn file_in(folder: &Path, prefix: &str, ending: &str) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(prefix)
        .suffix(ending)
        .make_in(folder, create)
}
/// A new file that stays, such as one with an access key.
pub fn keep(path: &Path) -> io::Result<std::fs::File> {
    create(path)
}
#[cfg(not(windows))]
fn create(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.read(true).write(true).create_new(true).open(path)
}
#[cfg(windows)]
fn create(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
    use windows::{
        core::{HSTRING, PCWSTR, PWSTR},
        Win32::{
            Foundation::{CloseHandle, LocalFree, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL},
            Security::{
                Authorization::{
                    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                    SDDL_REVISION_1,
                },
                GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
                TOKEN_QUERY, TOKEN_USER,
            },
            Storage::FileSystem::{
                CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY, FILE_SHARE_DELETE,
                FILE_SHARE_READ,
            },
            System::Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: every buffer outlives its call, and each allocation is freed once.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        // TOKEN_USER holds a pointer, so the buffer needs its alignment.
        let mut user = [0u64; 32];
        let mut size = 0;
        let read = GetTokenInformation(
            token,
            TokenUser,
            Some(user.as_mut_ptr().cast()),
            std::mem::size_of_val(&user) as u32,
            &mut size,
        );
        let _ = CloseHandle(token);
        read?;
        let mut text = PWSTR::null();
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        ConvertSidToStringSidW(sid, &mut text)?;
        let name = text.to_string();
        LocalFree(HLOCAL(text.0.cast()));
        let name = name.map_err(io::Error::other)?;
        // Owner and full access for this user, nothing inherited from the folder.
        let rules = HSTRING::from(format!("O:{name}D:P(A;;FA;;;{name})"));
        let mut rights = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &rules,
            SDDL_REVISION_1,
            &mut rights,
            None,
        )?;
        let security = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: rights.0,
            bInheritHandle: false.into(),
        };
        let handle = CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            Some(&security),
            CREATE_NEW,
            FILE_ATTRIBUTE_TEMPORARY,
            None,
        );
        LocalFree(HLOCAL(rights.0));
        Ok(std::fs::File::from_raw_handle(handle?.0))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::io::Write;
    #[test]
    fn openssh_accepts_a_key_in_a_folder_that_others_can_read() -> anyhow::Result<()> {
        // Other builds, such as the one in Git for Windows, do not check Windows permissions.
        let system = std::env::var_os("SystemRoot").unwrap_or_default();
        let keygen = std::path::Path::new(&system).join("System32/OpenSSH/ssh-keygen.exe");
        if !keygen.exists() {
            return Ok(());
        }
        let open = tempfile::tempdir()?;
        let run = |program: &std::path::Path, args: &[&str]| {
            let out = std::process::Command::new(program).args(args).output()?;
            let text = [out.stdout, out.stderr].concat();
            anyhow::Ok((
                out.status.success(),
                String::from_utf8_lossy(&text).into_owned(),
            ))
        };
        // Everyone may read what this folder passes on.
        let folder = open.path().display().to_string();
        assert!(
            run(
                "icacls".as_ref(),
                &[&folder, "/grant", "*S-1-1-0:(OI)(CI)(R)"]
            )?
            .0
        );
        let source = open.path().join("source").display().to_string();
        assert!(run(&keygen, &["-q", "-t", "ed25519", "-N", "", "-f", &source])?.0);
        let key = std::fs::read(&source)?;
        let shared = open.path().join("shared");
        std::fs::write(&shared, &key)?;
        let mut own = tempfile::Builder::new().make_in(open.path(), super::create)?;
        own.write_all(&key)?;
        own.flush()?;
        // Printing the public half reads the key with the same check as a login.
        let public =
            |path: &std::path::Path| run(&keygen, &["-y", "-f", &path.display().to_string()]);
        let (_, text) = public(&shared)?;
        assert!(text.contains("UNPROTECTED"), "not open enough: {text}");
        let (accepted, text) = public(own.path())?;
        assert!(accepted && text.starts_with("ssh-ed25519 "), "{text}");
        let path = own.path().to_owned();
        drop(own);
        assert!(!path.exists());
        Ok(())
    }
}
