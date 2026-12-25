# CLI and automation

[Home](../README.md) · [Storage and sharing](sharing.md) · [Standard logins](vault.md)

Use `.\signalmast-cli.exe` in PowerShell, in the folder of the program. The installer puts it in `%LOCALAPPDATA%\Programs\Signalmast Terminals`. Run `help` for the command list. Automation uses this executable and JSON over standard input and output. Signalmast does not ship an MCP server. To let an AI assistant do the work, see [AI assistants](#using-an-ai-assistant).

## Try a temporary catalog

These examples use a new local file and never connect to the example host. Run them in a fresh shell. Close it afterward to discard the environment override. The final `list` should return `[]`.

### PowerShell

```powershell
$env:SIGNALMAST_SOURCE = Join-Path ([IO.Path]::GetTempPath()) ("signalmast-" + [guid]::NewGuid() + ".json")
$cli = '.\signalmast-cli.exe'
'{"name":"Lab/Build","kind":"Ssh","host":"build.example.org","login":"ops"}' | & $cli put
$session = & $cli get 'Lab/Build' | ConvertFrom-Json
$session.keepalive = 30
$session | ConvertTo-Json -Compress | & $cli put
& $cli move Lab Engineering
& $cli get 'Engineering/Build'
& $cli remove 'Engineering/Build'
& $cli list
```

### Bash

```bash
export SIGNALMAST_SOURCE="$(mktemp -d)/sessions.json"
cli=./signalmast-cli.exe
echo '{"name":"Lab/Build","kind":"Ssh","host":"build.example.org","login":"ops"}' | "$cli" put
"$cli" move Lab Engineering
"$cli" get Engineering/Build
"$cli" remove Engineering/Build
"$cli" list
```

## Command reference

Arguments in capitals are placeholders. Quote names containing spaces. Names and aliases are case-sensitive. Check the exit status before parsing output. Errors go to stderr and return a nonzero exit code.

| Command | Behavior |
|---|---|
| `help`, `--help` or no arguments | Print usage |
| `config` | Print effective source and vault locations as JSON |
| `configure SOURCE VAULT` | Validate locations, read the catalog and persist both paths in signalmast.json |
| `schema` | Print kind names and a default profile as JSON. This is an example object, not a JSON Schema validator |
| `guide` | Print the instructions for an AI assistant |
| `list [FOLDER]` | Return all sessions, or those in one folder, as a JSON array |
| `get NAME` | Return one profile by exact full name |
| `put [NAME]` | Read one JSON object from stdin, up to 1 MiB. Create or replace by name. With NAME, replace that session |
| `set NAME` | Read a JSON object from stdin with only the fields to change. Everything else stays |
| `logins [NAME]` | Print the logins of the vault without their secrets, or only those that the session NAME can use |
| `attach NAME LOGIN` | Let a session use a login. It checks that the login exists and fits |
| `detach NAME` | Take the login away from the session. The vault keeps it |
| `move OLD NEW` | Rename a session and all names beginning with `OLD/`. Reject duplicate names |
| `remove NAME` | Delete one exact match. There is no confirmation prompt |
| `import PATH` | Merge bookmarks from `MobaXterm.ini` or an `.mxtsessions` export. What was left out goes to stderr. Macros are not imported |
| `import-putty` | Merge the SSH, Telnet, rlogin and serial sessions that PuTTY saved for the current Windows user, below the `PuTTY` folder |
| `import-ssh [CONFIG]` | Merge the `Host` blocks of an OpenSSH client configuration, below the `SSH config` folder. The default is `~/.ssh/config` |
| `connect NAME` | Start the configured client, inherit terminal input and output, and wait for exit |
| `vault …` | Manage credentials interactively |
| `shared join URL` | Use the shared list of a server from now on. Reads the access key from a private prompt or stdin |
| `shared leave` | Go back to your own list and forget the key |
| `shared status` | Print the address, your name and your role |
| `shared history`, `shared restore ID` | List the earlier versions, or bring one back for everybody |
| `shared people`, `shared role NAME ROLE`, `shared remove NAME` | For an admin: show people, change a role (`read`, `edit` or `admin`), take access away |
| `shared add NAME ROLE`, `shared key NAME` | For an admin: make an access key. It goes only to a terminal, or to a new file with `--key-file PATH`, never to a pipe |

`set`, `attach` and `detach` also take a folder, such as `Lab/`, and then change every session in it. `attach` leaves out the sessions that cannot use the login and prints why.

An open desktop app on the same list shows a change at once.

Catalog mutations return the resulting **total** in a JSON object such as `{"sessions":12}`. A name matching zero or multiple entries fails for get, remove and connect. For duplicate names, add a number: `Web#2` is the second session called `Web`. A folder is a prefix, so renaming it can affect several profiles.

## Profile fields

Use `schema` on the installed client for exact spellings. A catalog is an array. A **put** request is one object. Missing fields take their defaults. Unknown top-level fields are rejected by put. Put saves a session that cannot connect yet and explains the problem on stderr.

| Fields | Meaning |
|---|---|
| `name`, `kind` | Nonblank name for put, including any folder path. Kind defaults to `Ssh` |
| `host`, `port` | Host without port, or the type-specific target below. Zero selects the default service port |
| `user`, `login` | Username or AWS profile, and optional vault alias |
| `identity`, `jump` | SSH key file path and optional jump chain |
| `compression`, `keepalive` | SSH compression and keepalive seconds. Zero sends an SSH keepalive every 30 seconds and disconnects after 4 missed answers (15 seconds for the SFTP browser). For Telnet and Rsh a nonzero value sets TCP keepalive |
| `agent`, `x11` | Forward SSH agent or X11 for an SSH session |
| `mosh_port` | UDP port or range for `mosh-server`, such as `60001` or `60000:60010`. Empty lets the server choose |
| `startup`, `startup_exit` | One-line command to run after an SSH or Mosh login. A login shell stays open afterward unless `startup_exit` is true. It cannot start with a dash. For Rsh, the remote command |
| `bind_port`, `target_host`, `target_port` | Tunnel listener and destination. Dynamic forwarding uses only the listener |
| `rdp_admin`, `rdp_clipboard`, `rdp_drives`, `rdp_audio` | RDP admin mode and redirection options |
| `rdp_printers`, `rdp_smartcards` | Share local printers and smart cards with the RDP server |
| `rdp_ports`, `rdp_microphone` | Share serial and parallel ports, and the microphone |
| `rdp_colors` | Color depth 15, 16 or 24 bits. Zero selects 32 |
| `rdp_simple` | Leave out wallpaper and animation on a slow connection |
| `rdp_local_keys` | Keep Alt+Tab, the Windows key and similar shortcuts on this computer |
| `rdp_program`, `rdp_folder` | Program to start instead of the desktop, and its folder on the server |
| `rdp_gateway` | Remote Desktop Gateway host without a port. The saved password is never sent to the gateway |
| `vnc_view_only` | Watch a VNC screen without sending input |
| `ftp_tls` | Require TLS for FTP in the desktop app. Explicit unless `ftp_implicit` is set |
| `ftp_implicit` | The server expects TLS from the first byte, usually on port 990. Older releases ignore it and require explicit TLS |
| `s3_region`, `s3_endpoint` | S3 region, and the `https://` address of a compatible service. Empty selects AWS |
| `fullscreen`, `rdp_width`, `rdp_height`, `rdp_all_monitors` | RDP screen options. Use 0 × 0 for automatic sizing or specify both dimensions |
| `notes` | Searchable bookmark comments visible to catalog readers. Keep secrets out |
| `connect_timeout`, `ipv4_only`, `identities_only` | Connect timeout in seconds for SSH, SFTP, Telnet, Rsh and VNC (0 uses the default: OpenSSH's own, 20 for SFTP, 10 for Telnet and Rsh, 15 for VNC), IPv4 only and configured identities only |
| `serial_data_bits`, `serial_stop_bits` | 5–8 data bits and 1 or 2 stop bits. Zero selects defaults |
| `serial_parity`, `serial_flow` | Parity none, even or odd. Flow none, hard or soft |
| `color` | Optional bookmark marker in `#RRGGBB` format. Empty uses the default icon |
| `shell`, `terminal_font` | Shell selection and terminal text size in points. Empty shell uses the system default |
| `baud` | Serial speed. Zero selects 115200 |
| `plugin` | The plugin and its type of session, such as `org.example.containers/docker`. Use it with the kind `Plugin` |

Supported kinds are `Ssh`, `Telnet`, `Rsh`, `Xdmcp`, `Rdp`, `Vnc`, `Ftp`, `Sftp`, `Serial`, `File`, `Local`, `Browser`, `Mosh`, `AwsS3`, `Wsl`, `LocalForward`, `RemoteForward` and `DynamicForward`. The GUI calls `Local` **Shell**. A session of a [plugin](plugins.md) has the kind `Plugin` in `put`. The catalog, `list` and `get` show it as `Browser` with a `plugin` field and `plugin:` before the address, so that older versions can read the catalog. `connect` cannot open it. For Serial, File, Browser, AwsS3 or Wsl, use `host` for the device, directory, URL, S3 location or distribution. See [session requirements](sessions.md).

`schema` also lists the accepted values for `shell`, `serial_parity` and `serial_flow`.

## Import details

Imports read settings only. Passwords, macros, startup commands and proxy commands are never read into a profile. An entry with the same name, type, host, port and username as an existing session is not added again.

- **MobaXterm:** folders, hosts, ports, simple usernames, SSH jump hosts, key paths and RDP and VNC options. Serial bookmarks give port, speed and data bits. WSL gives the distribution, Mosh the host, and Shell imports only for Bash. Rsh, XDMCP, File and S3 bookmarks are skipped because their format is not known. Each bookmark that lost something is listed on stderr.
- **PuTTY:** hosts, ports, usernames, key paths, compression, keepalive and serial settings. A `.ppk` key needs conversion in PuTTYgen with **Conversions, Export OpenSSH key**. The notes of the session say so.
- **OpenSSH:** `HostName`, `User`, `Port`, `IdentityFile` and `ProxyJump`. Wildcard hosts and `Match` blocks are left out. `Include` lines and hosts with a `ProxyCommand` count as skipped.

`connect` starts a command-line client. Telnet, Rsh, VNC, FTP, serial, S3, Mosh and XDMCP are built into the desktop app, but the CLI needs `telnet`, `rsh`, `vncviewer`, `ftp`, `plink` or `tio`, `aws`, `mosh`, and VcXsrv or Xephyr for them. These external clients differ from the desktop app:

- `connect` refuses an FTP session that requires TLS. On Windows it also refuses an FTP port other than 21, because `ftp` is started with the host only.
- `connect` refuses an Rsh session with a port other than 513 or 514. It passes the startup command to `rsh`.
- `aws` only lists (`s3 ls`).
- `mosh` is taken from PATH or the default WSL distribution. Through WSL it cannot use a private key file.
- A vault login is not passed to `vncviewer`, `ftp`, `aws`, `mosh` or `mstsc`. `connect` refuses such sessions. Use the desktop app for them.

## Vault commands

Back up version 1 vaults before CLI changes. The first write upgrades them to version 2. Use the GUI to create server-bound entries and other text keys. The CLI uses the same destination checks for saved logins.

Run `vault create` once for a new file. Use `vault list` for aliases, `vault add ALIAS` to create an entry, `vault update ALIAS` to modify it, `vault info ALIAS` for username and credential presence, and `vault delete ALIAS` to remove it. Deletion requires typing `delete`. These commands use terminal prompts and text output.

When updating, blank username and key paths keep existing values. Enter `-` to clear one. Follow the separate `clear` prompts to remove an existing password or item protection. Master and item passwords are entered without echo. Never put key contents or passwords in catalog JSON.

## Using an AI assistant

Any assistant that can run commands on this computer can manage your sessions, such as Claude Code or Codex.

1. In the desktop app, choose **Tools → AI assistants → Copy instructions** and paste them in the chat. `signalmast-cli guide` prints the same text.
2. Say what you want. For example: put all web servers in the folder Web, and attach the login ops to them.
3. When the assistant needs your logins, Signalmast asks you. Unlock the vault there. This allows it until the vault locks again.

![The question for the login names](../screenshots/windows-agent-question.png)

What the assistant can see and do:

- It reads names, user names and servers of your logins. A login with its own item password shows only its name and server. It never gets a password or a key.
- It reads and changes the sessions, with their hosts and notes, without a question. An online AI service receives what its assistant reads.
- It attaches a login by name. Signalmast still shows you the server and asks before it uses the login for a connection.
- **Don't allow** refuses until you choose **Ask me again** in the same window, or restart Signalmast. A question without an answer ends after 100 seconds.

This permission goes to every program that runs under your account and can start `signalmast-cli`, not to one assistant. **Stop** in the window, or **Lock vault**, ends it.

Signalmast has no undo for a list on this computer. The instructions tell the assistant to save the output of `signalmast-cli list` before large changes. A [shared list](sharing.md) keeps its earlier versions.

Without the desktop app, `logins` and `attach` ask for the master password in the terminal. An assistant cannot answer that, so it needs the desktop app.
