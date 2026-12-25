# Sessions

[Home](../README.md) · [Vault](vault.md) · [Profile fields](cli.md#profile-fields)

## Session types

A port of zero selects the default. "Built in" means the desktop app brings the protocol itself. The [CLI](cli.md) uses command-line clients for some of these.

| Session | What to enter | How the desktop app runs it |
|---|---|---|
| SSH | Host, optional user and port (22) | Needs the OpenSSH client. Windows includes it as an optional feature |
| SFTP | SSH host, user and port (22) | Built-in file browser over the OpenSSH client |
| Telnet | Host and port (23) | Built in |
| Rsh | Host, optional user and startup command | Built in. Without a command it is an rlogin shell (port 513). With a command it uses rsh (port 514) |
| Serial | Device such as `COM3` or `/dev/ttyUSB0`, speed (115200) | Built in. The adapter may need a driver |
| VNC | Host and TCP port (5900) | Built in |
| FTP | Host and port (21, or 990 with implicit TLS) | Built-in file browser |
| AWS S3 | Optional `s3://bucket/prefix`, profile, region and endpoint | Built-in file browser |
| RDP | Host, user and port (3389) | Embedded Windows control, or `mstsc.exe`. Linux needs FreeRDP |
| Shell | An installed shell or the system default | PowerShell by default on Windows. Also PowerShell 7, Command Prompt and Git Bash if installed |
| Mosh | Host, optional user and SSH port (22) | Built in. Logs in with the OpenSSH client, then uses UDP. The server needs `mosh-server` |
| XDMCP | Host and port (177) | Built in. The remote desktop opens in a tab |
| WSL | Optional distribution and user | Needs WSL. Windows only |
| File | Absolute path to a folder | Opens the system file manager |
| Browser | HTTP or HTTPS URL | Opens the system web browser |
| Local forwarding, Remote forwarding, SOCKS proxy | SSH server and ports | Needs the OpenSSH client |

Telnet, Rsh, XDMCP, FTP without TLS and many VNC servers send data unencrypted. Prefer SSH or SFTP, or use an SSH tunnel.

## Connect

### Quick connect

Type an address and press Enter. A plain host name uses SSH. Signalmast shows how it reads the text before you connect.

| Example | Result |
|---|---|
| `web01`, `alex@web01:2222` | SSH |
| `ssh alex@web01 -p 2222` | SSH. Also `-l`, `-i`, `-J`, `-X`, `-Y`, `-A`, `-C` and `-4` |
| `sftp://alex@files`, `rdp://desktop`, `ftps://files` | That type. `ftps` requires explicit TLS |
| `ftps://files:990` | FTP with implicit TLS |
| `telnet switch 23` | Telnet |
| `vnc://desktop:1` | VNC. A number below 100 is a display, so this is port 5901 |
| `COM3 9600` | Serial |
| `https://example.org` | Web browser |

Quick connect refuses passwords in addresses. The field suggests earlier addresses from this run.

### Saved sessions

Double-click a session, or select it and press Enter. **Settings → Display → Connect with a single click** changes the mouse behavior. The **···** button and the right-click menu offer Connect, Browse files, favorites, Edit, Duplicate, move, Copy address and Remove.

Favorites and recent sessions appear on Home. They are local to your computer. Recent sessions stay between runs only with session recovery on.

The **command palette** (**Ctrl+Shift+P**) searches sessions, open tabs and commands. An address typed there connects.

### Folders

Enter a folder such as `Europe/Office` when you save a session. Folders nest and disappear when empty. Drag a session onto a folder to move it. A folder menu offers **Open all sessions** (Signalmast asks first above five), **New session in folder**, **Move or rename folder**, and expand or collapse all. A change to a shared catalog affects everyone who uses it.

**Ctrl+Shift+F** filters the tree by names, hosts, types and comments.

## Tabs and layouts

Drag a tab to reorder it. Double-click to rename it for this run. Middle-click to close it. Signalmast asks before it ends a running session. When a terminal session ends, press Enter to reconnect. A dot marks new output in a background tab.

**Split or join terminals** pairs two terminals. **View** and **Ctrl+Alt+1** to **4** select one terminal, two side by side, two stacked or four. Signalmast opens local shells to fill empty panes. Drag a divider to resize; double-click it to center it.

![Four terminals](../screenshots/windows-four.png)

## Windows of their own

Drag a tab out of the tab strip, choose **Move to new window** in the tab menu, or press **Ctrl+Shift+D**. The same shortcut or **Move back** returns it. Closing the window closes the tab. If the session still runs, Signalmast asks and offers **Keep it in the main window**. Signalmast remembers the window position for each session.

A detached tab takes no part in split layouts or MultiExec. On Windows a remote desktop can also move out and back without reconnecting. On other systems it stays in the main window. Screen readers see only the title bar of a detached window.

![A tab in its own window](../screenshots/windows-windows.png)

## Keyboard shortcuts

| Shortcut | Action |
|---|---|
| Ctrl+Shift+P | Command palette |
| Ctrl+Shift+Q | Quick connect |
| Ctrl+Shift+F | Find a saved session |
| Ctrl+Alt+F | Find in terminal |
| Ctrl+Shift+T or Ctrl+Alt+T | Local terminal |
| Ctrl+Shift+N | New SSH session |
| Ctrl+Shift+U | Duplicate tab |
| Ctrl+Shift+D | Move tab to a new window, or back |
| Ctrl+Alt+Q / Ctrl+Alt+W | Close tab / reopen closed tab |
| Ctrl+Tab, Ctrl+Alt+Right, Ctrl+Page Down | Next tab |
| Ctrl+Shift+Tab, Ctrl+Alt+Left, Ctrl+Page Up | Previous tab |
| Ctrl+Shift+S | Split or join |
| Ctrl+Shift+M | MultiExec |
| Ctrl+Alt+1 / 2 / 3 / 4 | Terminal layout |
| Ctrl+Shift+B | Show or hide sidebar |
| Ctrl+Shift+H | Shortcut help |
| F11 | Fullscreen |

Ctrl with a letter, and Escape, go to the terminal. In the session tree, arrows choose, Enter opens, F2 edits and Delete removes.

## Terminal

Drag to select. Double-click selects a word and triple-click a line. **Ctrl+C** copies a selection; without one it interrupts. **Ctrl+Insert** copies and **Shift+Insert** pastes. Right-click opens the menu. Ctrl+wheel changes the font size. Shift+Page Up/Down, Home and End scroll. Hold Shift to select while a program uses the mouse. **Ctrl+click** opens a web address.

Copy joins lines that the terminal wrapped. Alt codes, AltGr and dead keys type their characters. Chinese, Japanese, Korean and emoji use fonts of your system.

Signalmast reads sixel and iTerm2 inline pictures. Telnet, rlogin and serial tabs receive them directly. On Windows, local and SSH tabs use the Microsoft console host that comes with Signalmast. Keep `conpty.dll` and `OpenConsole.exe` beside the program. Without them Signalmast uses the console host of Windows, which removes sixel pictures.

![Unicode text in a terminal](../screenshots/windows-unicode.png)

Signalmast asks before a paste that contains line breaks, control characters or invisible characters. It shows a preview. Enter pastes and Escape cancels. It removes control characters other than tab and line ends.

**Settings → Terminal** sets font size, color scheme, highlighting of errors, warnings and addresses in plain output, copy on select, right-click paste, the paste question, scrollback (10,000 lines by default) and a log folder. Logs are plain text and can contain secrets that a server prints. The **Tab** menu copies or saves all output. It sends a Break to Telnet and serial sessions.

![Terminal settings](../screenshots/windows-terminal-settings.png)

### SSH options

OpenSSH reads its own configuration, known hosts and agent. The session editor offers a private key or vault login, a command to run at login, a jump host (`[user@]host[:port]`, comma-separated), keepalive, connect timeout, IPv4 only, compression, agent forwarding and X11 forwarding. Forward your agent only to a trusted server.

![SSH session settings](../screenshots/windows-ssh.png)

### X11

Turn on **Forward X11** in the session. On Windows, Signalmast has its own X server. Remote windows open as windows on your desktop. The status bar shows how many are open. Use its menu to show or close one.

Signalmast uses trusted forwarding (`-Y`). Programs in one session can see each other's windows and keys. Use it only with servers you trust. While an X window has the keyboard, programs of that session can read the text on your clipboard. Text they copy goes to your clipboard only while one of their windows is in use. The built-in server has no GLX, so 3D programs that need it do not work.

To use another X server, choose **Settings → Display → Another X server** and start that server first. `DISPLAY` names it. Linux and macOS use the X server of the computer.

![SSH session with X11 forwarding](../screenshots/windows-x11.png)

### Mosh

Signalmast logs in over SSH, starts `mosh-server` and then talks UDP. The server needs the `mosh` package and an open UDP port. `mosh-server` normally picks one from 60000 to 61000. Set one port or a range in **UDP port** under Network (`mosh_port`) if the firewall allows only those. A jump host carries the SSH login only, so your computer must reach the server over UDP.

Closing the tab ends the remote shell. Use `tmux` to keep it. A Mosh tab has no scrollback. `signalmast-cli` still needs an external `mosh`.

### XDMCP

The login screen and desktop of the server open in a tab. XDMCP is not encrypted, so others on the network can read what you type, including passwords. XDMCP must be turned on in the display manager. The server must also reach your computer on TCP port 6001 or higher, so Windows Firewall may ask for permission. `signalmast-cli` still needs an external X server.

### MultiExec

**MultiExec** (**Ctrl+Shift+M**) shows all terminal tabs in a grid. What you type or paste in one included terminal goes to all included ones. Untick **Include** to leave one out. **All** and **None** set them together. An orange bar stays visible while it is on. Check the list before you type a destructive command.

![MultiExec](../screenshots/windows-multi.png)

### Macros

Choose **Macros → Record input of this terminal**, type, then stop. Signalmast shows the text for review. Each line end presses Enter. Control keys appear as `\xNN`; write a backslash as `\\`. Play a macro from the **Macros** menu. In MultiExec it goes to all included terminals. **Manage macros** edits or deletes them.

Macros are stored unencrypted in `macros.json` beside the program. **Recording includes passwords that you type.** Remove them before saving.

## Files

SFTP, FTP and S3 use the same file browser. Features depend on the server. S3 has no permissions.

- Open folders, go back, forward, up and home, or type a path. Filter by name, sort by column and show hidden files.
- **Upload** files or folders, or drop them from your computer onto the browser. A drop uploads into the folder on screen at once.
- **Download** the selected files and folders into a local folder.
- Create folders, rename, delete (folders with their contents, after a count), change permissions, copy paths and view properties.
- **Preview** reads a small text file without saving it.

For an existing file, choose **Overwrite**, **Skip** or **Keep both**, for one file or for all conflicts. Transfers show progress and can be canceled and retried. Links and special items are not copied. A download goes to a temporary `.part` file first. An upload that replaces a file over SFTP or FTP goes to a temporary `.signalmast-….part` file beside it first, so an interrupted upload leaves the old file as it was. The new file belongs to the login user. If your account cannot create a file there, Signalmast writes over the old file directly, and an interruption then leaves it incomplete. Signalmast tells you when that happens. Transfers keep the modified time when the server allows it. S3 uploads do not.

A file tab keeps an accepted login until you close it. Locking the vault drops logins that came from it. **Reconnect** then asks you to unlock. The folder and pending edits stay.

Keys: Enter opens, F2 renames, Delete deletes, F5 refreshes, Backspace goes up, Alt+Left/Right goes back and forward, Ctrl+A selects all and Ctrl+F filters.

![File browser](../screenshots/windows-sftp.png)

### Edit in place

Open a file, or choose **Edit**. Signalmast downloads a temporary copy and opens a text editor. On Windows this is the program you chose for `.txt` files, or Notepad. Each save uploads the file. If the server file changed or was deleted since you opened it, choose **Overwrite**, **Save as copy** or **Not now**. The check compares size, time and contents. The limit is 256 MiB and the file must be text. Download larger files to edit them. If a change is not uploaded, Signalmast keeps the local copy and shows where.

### Files beside a terminal

In an SSH tab, choose **Files** to dock the server's files beside the shell. This is a second login, so it can ask for the password again. A vault entry bound to SSH is not reused for SFTP. **Settings → Display** can open files beside every new SSH terminal. **Open in tab** moves the browser to its own tab.

**Go to terminal folder** shows the shell's current folder. **Follow** does so after each change. The shell must report its folder. Run the line for your shell on the server, or add it to the named file to keep it.

`~/.bashrc`:

```bash
PROMPT_COMMAND='printf "\e]7;file://%s%s\e\\" "$HOSTNAME" "$PWD"'
```

`~/.zshrc`:

```zsh
precmd() { printf "\e]7;file://%s%s\e\\" "$HOST" "$PWD" }
```

The line replaces an existing `PROMPT_COMMAND` or `precmd`. Combine them if you have one.

![Files beside a terminal](../screenshots/windows-dock.png)

### SFTP login

Signalmast asks you to trust a new host key and shows its fingerprint. Compare it with the one from the administrator. The connect timeout is 20 seconds unless the session sets one. A vault password cannot be used through a jump host; use an agent.

## FTP and S3

FTP uses passive mode. Set **Encryption** to none, explicit TLS or implicit TLS (port 990). The server certificate must be valid for the host name, and Signalmast does not fall back to plain FTP. Without a user name Signalmast signs in as anonymous.

Some FTP servers do not say whether a file exists. Signalmast then asks before it uploads. It refuses to delete a folder tree when a folder may be a link.

S3 takes credentials from the vault, then the environment (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`), then the AWS files, then asks. The user name field is the AWS profile. Signalmast cannot do single sign-on, assumed roles or credential programs itself. Export the credentials with the AWS CLI or store an access key in the vault. A custom endpoint needs HTTPS, except on this computer. Leave the location empty to list buckets. S3 follows `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`. Only `http://` proxies work.

## VNC

Enter the TCP port, not the display number. Signalmast supports servers without a password, the VNC password, the VeNCrypt X509 types, RSA-AES and the Apple account login. VeNCrypt types without a certificate (anonymous TLS) are refused with advice. Vendor logins such as UltraVNC MS-Logon are not supported; Signalmast says which server setting to change.

The toolbar shows whether the connection is encrypted. Some sign-ins protect only the password, not the screen and keys. Signalmast asks about an unknown certificate or key, and before it sends a password over an unencrypted connection. It remembers the answer in `known_servers.json` beside the program. A changed server asks again, also on this computer when it no longer encrypts.

The toolbar also has **Fit** and **1:1**, **Match tab**, **View only**, **Share clipboard** (on by default), **Send clipboard**, **Ctrl+Alt+Del**, more key combinations, **Screenshot** and **Reconnect**. **Match tab** works only if the server can change its screen size.

## RDP

Windows embeds the Microsoft Remote Desktop control. **Full screen** uses Ctrl+Alt+Break to return. **External client** opens `mstsc.exe` in a window. Menus and dialogs of Signalmast show over a live desktop. After a wrong password Signalmast explains and asks again.

Session settings:

- Share clipboard, local drives, printers, smart cards, serial and parallel ports and microphone, and play sound here. Drives give the server read and write access. New RDP sessions have the clipboard on.
- Color depth, size, full screen and all monitors. Size and full screen also apply inside tabs.
- **Slow connection** leaves out wallpaper and animation. **Keep Windows shortcuts here** keeps Alt+Tab and the Windows key on your computer.
- Start a program instead of the desktop, with a folder on the server.
- **Administrative session**.
- **Remote Desktop Gateway** host. Windows asks for the gateway login. The saved password is never sent to the gateway.

`mstsc.exe` receives the address, size, full screen, all monitors, admin mode and gateway only. It uses its own settings for the rest.

Linux embedding needs X11 or XWayland and `xfreerdp3` or `xfreerdp`; macOS uses an external client. These paths are not tested in 0.16.

## SSH tunnels

Choose **Tools → SSH tunnels** to see saved tunnels, their route and state. Start, stop, edit or duplicate them there, copy the address or check that a local port is free. **Running** means the SSH process is alive; its tab shows any prompt or error.

| Mode | Listener | Where the destination is reached from |
|---|---|---|
| Local forwarding | Your computer | SSH server |
| Remote forwarding | SSH server | Your computer |
| SOCKS proxy | Your computer | Set a program to SOCKS5 on the local port. The program chooses destinations |

Signalmast requests a loopback listener. The server policy can change remote binding. A quiet tunnel tab is normal. Closing it ends the forward.

For RDP through a gateway server, use local forwarding with local port `13389`, target `desktop.internal` and port `3389`. Start the tunnel, then connect RDP to `127.0.0.1:13389`.

![Saved SSH tunnels](../screenshots/windows-tunnels.png)

## Servers

**Tools → Servers** shares one folder over TFTP, FTP or HTTP, for example to give firmware to a switch. Only this computer can connect until you choose a network under **Reachable from**. Windows may then ask for firewall permission. Signalmast does not change the firewall. The traffic is not encrypted. TFTP has no password.

FTP uses a user name and password that Signalmast makes for each run. HTTP asks for them unless you turn that off. Uploads are off until you allow them. Closing the window keeps the servers running; the status bar shows them. You cannot share Signalmast's own folder, or a folder that contains it.

![Folder servers](../screenshots/windows-servers.png)

## Tools

Choose **Tools** in the sidebar for every tool in one place. A word at the right shows what runs now, such as **2 running** beside SSH tunnels.

![Tools in the sidebar](../screenshots/windows-tools.png)

Right-click a saved session and choose **Check port** to see whether its server answers.

**Tools → Network and key tools**:

| Tool | Use |
|---|---|
| Port check | Which TCP ports answer on one server |
| Name lookup | Name to addresses, or address to name |
| Ping | Uses the system ping program |
| Listening ports | Programs on this computer that accept TCP connections |
| SSH keys | List public keys, copy one, or create Ed25519 or RSA 4096 keys with `ssh-keygen` |
| Wake on LAN | Send a wake packet to a MAC address |
| Password generator | Passwords are not saved |

![Network and key tools](../screenshots/windows-toolbox.png)

## Plugins

**Tools → Plugins** lists commands and types of session that separate programs add to Signalmast. A plugin is off until you turn it on. See [plugins](plugins.md).

## Import

| Source | Command | Imports |
|---|---|---|
| MobaXterm `MobaXterm.ini` or `.mxtsessions` | **Session → Import from MobaXterm** | SSH, Telnet, RDP, VNC, FTP, SFTP, web, Serial, WSL, Mosh and Bash shell bookmarks. Macros if you ask |
| PuTTY | **Import from PuTTY** (Windows) | SSH, Telnet, rlogin and serial sessions of the current user, into `PuTTY` |
| OpenSSH | **Import from OpenSSH config** | `Host` blocks from `~/.ssh/config`, into `SSH config` |

Imports merge into the current catalog, including a remote one. Passwords, startup commands and proxy commands are never imported. After a MobaXterm import, Signalmast lists for each bookmark what was left out. Rsh, XDMCP, File and S3 bookmarks are skipped. Macros that wait between steps are skipped too. A `.ppk` key must be exported in OpenSSH format with PuTTYgen. A MobaXterm SSH gateway on a non-SSH session becomes a note; create a tunnel for it. More details are in [CLI import](cli.md#import-details).

## Session recovery

Choose **Recover previous sessions**, or turn it on in **Settings → Display**. Signalmast remembers saved sessions and default local shells that were open. After a restart you reopen them one by one. This starts new processes. Terminal contents are not kept. Changed or missing profiles are skipped. Turning it off clears the history.

## Select a saved login

In the session editor, open the **Saved login** list to choose, unlock or manage a credential. The session stores only the name. See [Standard logins and backups](vault.md).

![Credential picker](../screenshots/windows-picker.png)
