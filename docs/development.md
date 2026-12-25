# Development and verification

[Home](../README.md) · [Automation reference](cli.md) · [Catalog server](sharing.md)

## Platform focus

Development and testing currently target Windows only. Releases are for Windows only. The code keeps its paths for Linux and macOS: keep platform-specific code behind `cfg` gates and prefer cross-platform libraries. Changes made during this period are not tested on Linux or macOS. The last Linux run was with 0.7.

## Build from source

Run commands from the directory containing Cargo.toml. Use a Rust toolchain with Cargo and support for `File::try_lock` (Rust 1.89 or newer). Dependencies locked in Cargo.lock may require a newer compiler. Windows uses the MSVC toolchain and Windows SDK. On macOS install Xcode Command Line Tools. Linux requires a C toolchain, pkg-config, OpenGL and X11 or Wayland libraries. The Ubuntu test environment used libxkbcommon-x11-0 and libgl1-mesa-dri for X11.

```sh
cargo fmt --check
cargo test --workspace --locked
cargo build --release --locked
```

Cargo builds three binaries in `target/release` unless CARGO_TARGET_DIR overrides the base directory. Use `cargo run --bin signalmast-term` for the desktop or `cargo run --bin signalmast-cli -- schema` for the CLI. Keep binaries together to share the default local settings.

## Modules

The program is a Cargo workspace. `src/` is the app: windows, session tree, tabs, editor and commands. Every other part is a library in `crates/` that compiles and tests without the app. All of them are linked into the same programs, so there are no extra files to ship and no difference between operating systems.

| Crate | Responsibility | Uses |
|---|---|---|
| crates/core | Sessions (`protocol.rs`), catalog and imports, OpenSSH arguments and password helper (`askpass.rs`), files beside the program (`store.rs`), trusted servers, network and time helpers | |
| crates/vault | Vault format, windows, command line, credentials for one connection (`auth.rs`) | core |
| crates/files | File browser, transfers and edit in place (`sftp/`), SFTP, FTP and S3 clients | core |
| crates/terminal | Terminal input, screen, painting, search, paste checks, pictures and logs | core |
| crates/links | Telnet, rlogin/rsh and serial | core |
| crates/mosh | Mosh client | core, terminal |
| crates/vnc | VNC viewer | core |
| crates/x11 | X server, X11 forwarding and XDMCP | core |
| crates/rdp | Windows RDP control, Linux X11 surfaces and external clients | core |
| crates/plugins | Plugins: description, approval of the files, running a command, terminal or file server | core |
| crates/services | Network and key tools, TFTP, FTP and HTTP folder servers | core |

A crate never uses the app. When two crates need the same code, it goes to core. The app gives modules short names in `src/lib.rs`, so app code says `vnc::Vnc` and not `signalmast_vnc::Vnc`.

RDP, VNC, Mosh, the X server and the tools are Cargo features that are on by default. A build can leave them out. Sessions of a missing type then fail with a clear message; `src/off.rs` stands in for the module.

```sh
cargo build --no-default-features --features x11
```

`src/share.rs` and the folder `src/share` use no other module, because the container image compiles only those. A dependency that they need must also be in the list in the Dockerfile.

### The app

| Source | Responsibility |
|---|---|
| src/lib.rs | `App`, startup and the work of every frame |
| src/sessions.rs, src/sync.rs | List of sessions: loading, saving, refreshing, importing; saving to a server in the background |
| src/launch.rs | Starting a session and putting it in a tab |
| src/frame.rs, src/chrome.rs, src/home.rs | Menus, toolbar, status bar, open tab, Home |
| src/icons.rs | Every icon, drawn as shapes |
| src/workspace.rs, src/tabs.rs, src/split.rs, src/windows.rs | Session tree, tab strip, layouts and MultiExec, tabs in windows of their own |
| src/commands.rs, src/palette.rs, src/quick.rs | Commands, shortcuts, command palette, Quick connect |
| src/editor.rs | Session editor |
| src/appearance.rs, src/settings.rs, src/dialogs.rs, src/toast.rs, src/picker.rs | Themes and fonts, settings, dialogs, notices, system file dialogs |
| src/toolpanel.rs, src/sharing.rs, src/sharing_cli.rs | Tools in the sidebar, the window and the commands of a shared list. crates/core `team` talks to its server |
| src/agent.rs, src/agent_cli.rs, src/agent_guide.md | AI assistants: the question and window in the desktop app, the commands of the CLI, the instructions |
| src/desktop.rs, src/files.rs, src/login.rs, src/imported.rs | Recovery of tabs, files beside a terminal, choosing a login, results of an import |
| src/macros.rs, src/tunnels.rs, src/plugins.rs | Macros, tunnel list, window and questions of plugins |
| src/cli.rs | Command line program |
| src/demo.rs | Fictional data for screenshots |

### What to change together

The compiler does not find all of these.

- **Field of a session.** Add it at the end of `Profile` in crates/core with a default that means "as before", so older catalogs stay readable. Then: checks and arguments in crates/core `protocol`, the editor, docs/cli.md, and for SSH options the list of fields that Mosh leaves out in crates/mosh `login.rs`. Older versions of Signalmast drop unknown fields when they save. `fingerprints_stay_the_same_in_every_version` in src/desktop.rs must still pass, or updating forgets the open tabs.
- **Session type.** `Kind` in crates/core, `open_session` in src/launch.rs, icon and color in src/icons.rs, `supports` in crates/vault `auth.rs`, `external` and the vault check in src/cli.rs, quick connect prefixes in src/quick.rs. The vault stores the name of the protocol, so never rename an existing one. A new kind makes older versions refuse the whole catalog. `Kind::Plugin` is therefore stored as `Browser` with the field `plugin`.
- **Command.** `Cmd` in src/commands.rs with `all`, `label`, `local`, `available` and `run`, and the menu in src/frame.rs. A toolbar button goes at the end of `BUTTONS` in src/chrome.rs, because settings store positions.
- **Plugin message.** `Request`, `Reply` and `Need` in crates/plugins, `terminal.rs` and `folder.rs` there for sessions, `run_plugin` and `plugin_events` in src/plugins.rs, `open_plugin` in src/launch.rs, and docs/plugins.md. A change that older plugins do not understand needs a new `PROTOCOL`.
- **Vault field.** `Credential` in crates/vault with `#[serde(default)]`, its form, and the command line prompts. Older versions drop the field when they save.
- **Overwriting files.** The transfer asks before it replaces a file. A client reports `Presence::Unknown` when it cannot tell, and then has to check again itself, as FTP does.

Keep credentials out of `Profile`. Use fictional destinations and synthetic secrets in fixtures.

## Tests

```sh
cargo test --workspace --locked          # everything
cargo test --workspace --locked vnc      # tests with vnc in their name
cargo test --locked -p signalmast-vnc        # one crate
cargo test --locked --lib ui_tests       # the app driven through its windows
```

The first `-p` run builds some libraries again, because one crate needs fewer features than all of them together. Later runs only build that crate.

The suite includes unit tests with in-process mock servers, a loopback HTTP test in tests/sharing.rs and a terminal test that starts a local shell. Hooks that tests of other crates need are behind the feature `testing`. Only dev-dependencies turn it on, and it changes behavior only inside a test program (`signalmast_core::testing::on`).

### UI tests

The headless tests in src/ui_tests.rs, and some module tests, use `egui_kittest`, a dev dependency that must match the egui version. They need no window or GPU and run with the normal tests. They find widgets by accessible label and use fictional profiles. They check behavior, not pixels, so inspect screenshots for visual changes.

### Live tests

Tests against real or independent servers are marked `#[ignore]`. The attribute and the comment above each test say what it needs. Do not use `--include-ignored` without those, or the tests fail. All lab servers listen on loopback only; otherwise the firewall asks for an administrator.

tests/lab holds the helpers:

| File | Purpose |
|---|---|
| lab.py | SSH with SFTP and a tunnel, Telnet, FTP, S3 and VNC for src/live_tests.rs |
| files_lab.py, ftpd.sh, sshd.sh | FTP with TLS and links, GNU ftpd and OpenSSH for crates/files/src/sftp/server_tests.rs |
| login.sh | OpenSSH under Cygwin for the Mosh and X11 forwarding tests |
| inetd.py | Hands connections to a real server program |
| vncsec.py | Script for VNC sign-ins that TigerVNC 1.8 lacks |
| xdm.py, xgrab.py | Small XDMCP display manager and X screen grab |
| serve.py | Checks Signalmast's own servers with other clients |
| rdp/ | Independent RDP server on IronRDP. See its README |

A portable Cygwin provides real servers and X programs.

For src/live_tests.rs:

1. Make a Python venv with `pip install asyncssh pyftpdlib "moto[server,s3]"`.
2. Start `python tests/lab/lab.py FOLDER` with a new throwaway folder. It writes `FOLDER/lab.json` when the servers are ready and stops after 900 seconds (`LAB_SECONDS` changes this).
3. Build the app with `cargo build --locked`.
4. In a second shell set the variables below, then run `cargo test --lib live_tests -- --ignored`.

| Variable | Value |
|---|---|
| `SIGNALMAST_LAB` | The lab folder |
| `SIGNALMAST_TEST_ASKPASS` | Path of a built `signalmast-term.exe` |
| `SIGNALMAST_TEST_KNOWN_HOSTS` | A throwaway file, not your known_hosts |
| `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` | `lab` |

The SSH tests (`live_ssh_terminal`, `live_ssh_startup_command`, `live_tunnel_carries_data` and `live_sftp`) expect the host key question. A known hosts file remembers the key. Run each of these four by name with a new file. Use a new lab folder to repeat the upload tests.

For the other groups:

1. Add `pip install pyopenssl` for files_lab.py and `pip install tftpy` for serve.py.
2. Start each server as the first lines of its file in tests/lab say, in a new folder of its own.
3. Set the variables and run one group by name, for example `cargo test --workspace live_openssh -- --ignored --test-threads 1`. `SIGNALMAST_FTP_LAB`, `SIGNALMAST_FTP_LINKS_LAB`, `SIGNALMAST_FTPD_LAB` and `SIGNALMAST_SSHD_LAB` are the folders given to the servers. `SIGNALMAST_TEST_CA` is `ca.pem` in the first one, and `SIGNALMAST_TEST_KNOWN_HOSTS` for OpenSSH is `known` in the last one.
4. The rlogind test needs the line `127.0.0.1` in `/etc/hosts.equiv` of that Cygwin. Remove it afterward.

| Tests | Variables |
|---|---|
| SFTP with OpenSSH under Cygwin | `SIGNALMAST_SSHD_LAB`, `SIGNALMAST_TEST_KNOWN_HOSTS`, `SIGNALMAST_TEST_ASKPASS` |
| FTP, plain and both TLS modes | `SIGNALMAST_FTP_LAB`, `SIGNALMAST_TEST_CA` |
| FTP with links, GNU ftpd | `SIGNALMAST_FTP_LINKS_LAB`, `SIGNALMAST_FTPD_LAB` |
| telnetd, rlogind, TigerVNC | `SIGNALMAST_CYGWIN`, the folder of the Cygwin. The VNC script test also needs `SIGNALMAST_LAB_PYTHON`. `SIGNALMAST_LAB_OUT` saves pictures |
| Mosh | `SIGNALMAST_MOSH_PORT`, `SIGNALMAST_MOSH_USER`, `SIGNALMAST_MOSH_KEY`, `SIGNALMAST_TEST_KNOWN_HOSTS` |
| RDP | `SIGNALMAST_RDP_LAB` |
| X programs | `SIGNALMAST_X11_BASH`, `SIGNALMAST_X11_SCRIPT`, `SIGNALMAST_X11_OUT` |
| X11 through SSH | `SIGNALMAST_X11_SSH`, `SIGNALMAST_TEST_ASKPASS`, `SIGNALMAST_TEST_KNOWN_HOSTS` |
| XDMCP | `SIGNALMAST_XDMCP` |
| Replay of X11 recordings | `SIGNALMAST_X11_REPLAY` |
| Folder servers | `SIGNALMAST_SERVE_DIR`, set by serve.py |

For Mosh and X11 through SSH, make a throwaway folder and a key with the `ssh-keygen` of Windows: `ssh-keygen -t ed25519 -N "" -f FOLDER/id`. Start `CYGWIN/bin/bash.exe tests/lab/login.sh FOLDER PORT` in another shell and stop it afterwards. Then set:

| Variable | Value |
|---|---|
| `SIGNALMAST_MOSH_PORT`, `SIGNALMAST_MOSH_USER`, `SIGNALMAST_MOSH_KEY` | PORT, your Windows user name, `FOLDER/id` |
| `SIGNALMAST_TEST_KNOWN_HOSTS` | A new file with the line `[127.0.0.1]:PORT` and the first two fields of `FOLDER/host.pub`. The tests do not answer the host key question |
| `SIGNALMAST_X11_SSH` | `PORT;FOLDER/id;echo X11 ready; exec xterm`. The test waits for the text `X11 ready` |

For XDMCP, start `python tests/lab/xdm.py PORT FOLDER CYGWIN/bin/bash.exe` and set `SIGNALMAST_XDMCP` to PORT.

### Other ignored tests

| Test | Needs |
|---|---|
| SFTP round trip with OpenSSH (crates/files/src/sftp/tests.rs) | Ignored on Windows only: default WSL distribution with `/usr/lib/openssh/sftp-server`. Linux runs it normally and skips when the server is missing |
| Import counts (crates/core/src/import.rs) | An INI at `../../original/MobaXterm_Portable_v25.2/MobaXterm.ini` relative to the source root. Do not commit it |
| X11 RDP surface (crates/rdp) | Linux with Xvfb and xfreerdp |
| Terminal flood timing | A quiet machine |

For the Docker smoke test, build the debug CLI with `cargo build --locked`, build the image with `docker build -t signalmast-share:0.16 .` and run `bash tests/docker.sh`. It needs Docker and OpenSSL, a temporary token and an empty catalog.

## Screenshots

Set `SIGNALMAST_SCREENSHOT` to a mode and start the desktop app. It shows fictional data, connects nowhere, writes `windows-<mode>.png` (the OS name and mode) in the working directory and closes. Run it from a clean directory. The guides use `home`, `dark`, `multi`, `sftp`, `dock`, `ssh`, `tunnels`, `palette`, `toolbox`, `terminal-settings`, `picker`, `four`, `servers`, `windows`, `unicode`, `x11`, `plugins`, `plugin-session`, `tools`, `sharing` and `people`; put those files in `screenshots/`. Other new modes include `approve`, `plugin-review`, `windows-dialog`, `pictures`, `mosh` and `xdmcp`. The `windows` modes also write a `-tab` picture of the detached window. src/demo.rs lists all modes.

| Variable | Value |
|---|---|
| `SIGNALMAST_SIZE` | Window size, such as `1150x745`. Screenshot runs only |
| `SIGNALMAST_ZOOM` | Zoom factor, 0.7 to 3. Screenshot runs only |
| `SIGNALMAST_DARK` | Any value selects the dark theme |
| `SIGNALMAST_VNC` | Port of a VNC server on 127.0.0.1 for the `vnc` mode. This mode does connect. Start the lab and use its `vnc` port |
| `SIGNALMAST_XDMCP` | UDP port of tests/lab/xdm.py for the `xdmcp` mode, which also connects |
| `SIGNALMAST_FRAMES` | Frames before the picture is taken, to keep windows open longer |

## Release files

The editable mark is `assets/signalmast-term.svg`. The desktop embeds the PNG for its window and home screen. On Windows, build.rs uses winresource and the Windows SDK to embed the multi-size ICO in the executables. To regenerate the PNG, ICO and light and dark wordmarks, follow the two commands in assets/export.cjs on Windows with Segoe UI installed. Include the PNG, SVG and ICO files in assets/ when packaging.

`installer/package.ps1` makes the files of a release in `target/package`: a portable ZIP file, the installer and `SHA256SUMS.txt`. It takes the programs from `target/release`, downloads Inno Setup from NuGet with a fixed checksum, and stops when the package has a broken link or a private file.

```powershell
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$HOME=~"
cargo build --release --locked
installer\package.ps1
```

The first line keeps your user name out of the programs, because error messages otherwise contain the path of the build folder.

GitHub Actions does the same. `build.yml` tests every change on Windows and tries the container image of the sharing server. `release.yml` builds, tests and publishes a prerelease for a tag such as `v0.16.0-alpha`. The tag must match the version in Cargo.toml.

`python installer/licenses.py` renews `THIRD-PARTY-LICENSES.txt` after a change of dependencies.

`installer/signalmast.iss` is the installer. It never changes or removes sessions, settings and vaults. Keep its `AppId`, because Windows recognizes an update by it.
