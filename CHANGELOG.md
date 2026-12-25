# Changelog

Signalmast Terminals is in alpha. Every release can contain changes that break something. Make a backup before you upgrade.

## 0.16 alpha

The first public release, as part of Nautic Administration Tools (NAT).

- A Windows installer for your own account, without administrator rights. It adds a link in the Start menu under **Nautic Administration Tools**, and can take over the sessions and vault of a portable copy.
- The program is free software under the GNU General Public License, version 3.
- **Help** shows the version, the license and a link to the project.

## 0.15

- Harbor Terminal is now called **Signalmast Terminals**. The programs are `signalmast-term.exe`, `signalmast-cli.exe` and `signalmast-share.exe`. Your sessions, vault and settings work as before. See [the upgrade notes](#upgrading).

## 0.14

- An AI assistant such as Claude Code or Codex can manage your sessions and attach logins of your vault. Choose **Tools → AI assistants** and copy the instructions into its chat. Signalmast asks you to unlock the vault first, and the assistant never gets a password. See [AI assistants](docs/cli.md#using-an-ai-assistant).
- The icons follow the harbor: an anchor for SSH, a lifebuoy for help, a ship's wheel for the settings.

## 0.13

- **Tools → Shared sessions** connects you to a list that your team shares, with your own access key. See who changed what, restore an earlier version, and decide who can view, edit or manage the list.
- The server of that list has people with roles, a history and a health check. Files for Docker Compose with HTTPS and for Kubernetes are in `deploy`. See [storage and sharing](docs/sharing.md).
- The **Tools** side of the sidebar shows every tool with an icon and what runs now. The network and key tools fill in the server of the tab in front, and a session has **Check port** in its menu.

## 0.12

- Plugins can add types of session: terminals, such as a shell in a Docker container, and servers in the file browser, such as a ZIP archive. Four examples are in `examples/plugins`. See [plugins](docs/plugins.md).

## 0.11

- Plugins add commands to the command palette. A plugin is a separate program in any language. It is off until you turn it on. See [plugins](docs/plugins.md).

## 0.10

- A session from a shared catalog asks before it gives the server access to your drives, SSH agent, X11 display and similar.
- An interrupted SFTP or FTP upload leaves the old server file as it was, if your account can create files in that folder.
- Many small files copy faster over SFTP on slow connections. Large catalogs, long transfer lists and VNC respond faster.
- The code is split into modules, and a build can leave some out. See [development](docs/development.md).

## 0.9

- Mosh, XDMCP and an X server for SSH are built in. The X server is for Windows.
- Tabs can move to windows of their own.
- **Tools → Servers** shares one folder over TFTP, FTP or HTTP.
- VNC supports encrypted sign-ins. FTP supports implicit TLS.
- The terminal shows Chinese, Japanese, Korean and emoji, and some inline pictures.
- RDP has more session options.
- MobaXterm import also takes Serial, WSL, Mosh and Bash shell bookmarks, and macros if you ask.

## 0.8

Telnet, rlogin/rsh, serial, VNC, FTP, SFTP and S3 became built in, with a graphical file manager, terminal search and paste checks, MultiExec, macros, a command palette, a toolbox and a tunnel list.

## Upgrading

1. Close Signalmast. Back up `sessions.json`, your vault, `harbor.json` or `signalmast.json`, `appearance.json`, `state.json` and `macros.json` if present.
2. Extract the ZIP file to a new folder. Copy your files beside the new programs, or select their absolute paths in **Settings**.
3. Check the selected catalog and vault paths before you save. Existing bookmarks need no new import.

### Changes in 0.15

- The programs have new names, so change shortcuts and scripts. Remove the old `harbor-*.exe` files when the new ones work. Windows may ask again for firewall permission when you start a server.
- The file `harbor.json` is now `signalmast.json`. The old file is read until you save the settings, and then stays unused.
- Variables such as `HARBOR_SOURCE` and `HARBOR_TOKEN` are now `SIGNALMAST_SOURCE` and `SIGNALMAST_TOKEN`. The old names of the catalog, vault, token and server settings still work.
- Approvals of plugins move to `%APPDATA%\Signalmast Terminals`. The old ones stay valid.
- Older versions can use the same session list and vault.
- For a server in Docker or Kubernetes, the image, the service and the volume in the examples have new names. Compose now reads `SIGNALMAST_DOMAIN`. Keep your own volume name, or the new server starts with an empty list.

### Changes in 0.14

- `signalmast-cli set`, `attach` and `detach` also accept a folder. They then change every session in it.

### Changes in 0.13

- The `SIGNALMAST_TOKEN` of a `signalmast-share` server now also gives the right to manage people. Give every person a key of their own instead. See [storage and sharing](docs/sharing.md).
- The container image reads the path of the list from `SIGNALMAST_CATALOG`.
- `access.json` holds your key for a shared list, encrypted for your Windows account. On another computer, enter the key again.

### Changes in 0.12

- Signalmast 0.11 and older can read a catalog with sessions of plugins but cannot open those sessions. When they save the catalog, those sessions lose their plugin. Upgrade everyone who shares a catalog before you add such sessions.

### Changes in 0.11

- Copy your `plugins` folder as well, if you have one, and turn the plugins on again. Your approvals are in `%APPDATA%\Signalmast Terminals\plugins.json`.

### Changes in 0.10

- Signalmast asks once for each session from a shared catalog that wants more access. `state.json` keeps your answers.
- VNC and FTP on this computer ask again when a server that was encrypted no longer is.
- A server-bound S3 login belongs to its endpoint. Reusable logins work for every endpoint.
- Server-bound FTP logins and S3 logins for a custom endpoint that 0.10 saves do not work in 0.9. When you share a vault, upgrade everyone first.
- Replacing a file over SFTP or FTP makes a new file. It belongs to the login user, and a hard link no longer points to it.

### Changes in 0.9

- SSH X11 forwarding on Windows now uses the built-in X server, with trusted forwarding (`-Y`). To keep your own X server, choose **Settings → Display → Another X server**.
- Mosh and XDMCP no longer start external programs in the desktop app.
- VNC and FTP ask before a saved password goes over an unencrypted connection. VNC also asks before it trusts an unknown certificate or key.
- Signalmast writes `known_servers.json` beside the program. It holds the answers to those questions.
- `state.json` also holds the positions of detached windows.

### Changes since older releases

- **A double-click connects.** One click only selects. To connect with one click, turn on **Settings → Display → Connect with a single click**.
- `state.json` holds window size, panel widths, favorites and recent sessions as hashes.
- `macros.json` holds your macros. It is not encrypted. **A macro may contain a password you typed.** Remove it in the review window before saving. Do not share the file.
- A shared catalog: upgrade everyone before editing. Older releases drop newer session fields when they save.
- A shared vault from before 0.6: the first write upgrades it to version 2. See [vault](docs/vault.md).

If the tree is empty after an upgrade, check **Settings** and `signalmast-cli config` before you import again. A fresh extraction starts with an empty tree.
