<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/signalmast-term-logo-dark.png">
    <img src="assets/signalmast-term-logo.png" alt="Signalmast Terminals" width="420">
  </picture>
</p>

<p align="center">
  <b>Terminals, remote desktops, files and tunnels in one window for Windows.</b><br>
  Part of <a href="https://github.com/Nautic-Administration-Tools">Nautic Administration Tools (NAT)</a>
</p>

> [!WARNING]
> **This is alpha software.** Things can break or change between releases, and it has not been used widely yet. Keep a backup of your sessions and your vault. Keep another way to reach your servers. Do not depend on it for critical work yet.

![Home screen with a sample session tree](screenshots/windows-home.png)

## What it does

- **One tree for all servers.** SSH, RDP, VNC, SFTP, FTP, Telnet, rlogin, serial, Mosh, XDMCP, S3, WSL and local shells, in folders and tabs.
- **Files beside the terminal.** Browse, transfer and edit files on the server of an SSH tab.
- **Your logins in one encrypted vault.** Sessions hold only the name of a login. See [logins](docs/vault.md).
- **Sessions shared with a team.** Everybody uses the same list with their own logins. Roles, history and restore are included. See [sharing](docs/sharing.md).
- **AI assistants can help.** Let Claude Code, Codex or another assistant sort sessions and attach logins. It never gets a password. See [AI assistants](docs/cli.md#using-an-ai-assistant).
- **Tools for administrators.** SSH tunnels, typing in all terminals at once, macros, port check, ping, key tools, and a small TFTP, FTP and HTTP server.
- **Graphical programs over SSH.** An X server is built in.
- **Easy to move to.** Imports sessions from MobaXterm, PuTTY and OpenSSH.

| | |
|---|---|
| ![File browser](screenshots/windows-sftp.png) | ![MultiExec with several terminals](screenshots/windows-multi.png) |
| ![Shared sessions](screenshots/windows-sharing.png) | ![Dark workspace](screenshots/windows-dark.png) |

## Install

You need Windows 10 or 11, 64-bit. Other systems are not supported for now, see [other platforms](#other-platforms).

1. Download `Signalmast-Terminals-Setup.exe` from [Releases](https://github.com/Nautic-Administration-Tools/signalmast-terminals/releases).
2. Run it. It installs for your account only and needs no administrator rights.
3. Start **Signalmast Terminals** from the Start menu, in the folder **Nautic Administration Tools**.

The programs are not signed yet, so Windows SmartScreen can warn about an unknown publisher. Compare the file with `SHA256SUMS.txt` of the release before you choose **More info → Run anyway**:

```powershell
Get-FileHash .\Signalmast-Terminals-Setup.exe
```

**Portable copy:** extract `Signalmast-Terminals-Portable.zip` into a folder that you can write to and start `signalmast-term.exe`.

**Where your data is:** sessions, settings and the vault are in the folder of the program. The installer uses `%LOCALAPPDATA%\Programs\Signalmast Terminals`. An update and an uninstall leave your data there.

**Coming from a portable copy?** The installer offers to copy its sessions and vault.

## First steps

1. Type `user@host` in **Quick connect** and press Enter, or choose **New session** to save a server.
2. Double-click a saved session to connect. Check the fingerprint of the server the first time.
3. Open **Vault** to keep passwords and keys. There is no way to recover a lost master password.
4. Press **Ctrl+Shift+P** to find any session, tab or command.

## Guides

| Goal | Guide |
|---|---|
| Connect, transfer files, tunnels, macros, tools, imports | [Sessions](docs/sessions.md) |
| Passwords, SSH keys, backup and restore | [Logins and vault](docs/vault.md) |
| Share sessions with a team, or run the server in Docker or Kubernetes | [Storage and sharing](docs/sharing.md) |
| Scripts, JSON and AI assistants | [Command line](docs/cli.md) |
| Add your own commands and session types | [Plugins](docs/plugins.md) |
| Build and test | [Development](docs/development.md) |
| What differs from MobaXterm | [Comparison](docs/mobaxterm-review.md) |
| What changed, and how to upgrade | [Changelog](CHANGELOG.md) |

## What to expect from the alpha

Tested on Windows with automated tests, and in earlier versions with real SSH, SFTP, FTP, Telnet, VNC, Mosh, RDP and X11 programs. Not tested yet:

- Compose with HTTPS and Kubernetes for the shared list. Only the container image itself is tested
- an RDP gateway, and RDP with printers, drives and smart cards
- serial hardware, Amazon S3 itself, and VNC to a Mac
- several monitors with different scaling

There has been no independent security audit. Please [report a problem](https://github.com/Nautic-Administration-Tools/signalmast-terminals/issues). Report a security problem [in private](SECURITY.md).

## Other platforms

Signalmast is written in Rust with cross-platform libraries, so it should be relatively easy to port to Linux and macOS. The code for Windows is kept apart from the rest, and paths for Linux and macOS are already there. They are not tested at the moment, and there are no downloads for them.

Some parts need more work than others: the embedded RDP window, the built-in X server and the encryption by Windows of saved access keys use Windows itself. Help with a port is welcome, start with [development](docs/development.md).

## Privacy

Signalmast sends no usage data and does not look for updates. It connects to the servers that you choose, and to a shared list if you use one.

## Contributing and license

Ideas, bug reports and code are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

Signalmast Terminals is free software under the [GNU General Public License, version 3](LICENSE). It comes without any warranty. Parts by others keep their own licenses, see [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).

MobaXterm, PuTTY, Windows and other names belong to their owners. This project has no connection with them.
