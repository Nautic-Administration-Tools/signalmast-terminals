# Plugins

[Home](../README.md) · [Sessions](sessions.md) · [Development](development.md)

A plugin adds commands and types of session to Signalmast. It is a folder with a description and a program in any language. Signalmast reads the description at the start. The program runs only for a command or an open session, so a plugin that you do not use costs no time.

Plugins were tested on Windows only.

## Use a plugin

1. Choose **Tools → Plugins → Open plugins folder**. The folder is `plugins` beside the program.
2. Copy the folder of the plugin into it and choose **Reload**.
3. Choose **Turn on…**. Read what it adds and what it receives. Signalmast cannot check who made it. Then choose **Turn on**.
4. For a command, press **Ctrl+Shift+P** and type its name, or choose **Run** in the Plugins window.
5. For a type of session, open **Session → New** or the session settings. The types of plugins are after the built-in ones.

To try it, copy a folder from `examples/plugins` in this archive:

| Example | Adds |
|---|---|
| `server-facts` | Commands that look up server names, collect errors from a terminal and type selected text again in quotes |
| `containers` | Terminals in a Docker container or a Kubernetes pod. It needs `docker` or `kubectl` |
| `raw-tcp` | A terminal over a plain TCP connection. It is not encrypted |
| `zip-files` | A ZIP archive in the file browser, to read only |

![Plugins window](../screenshots/windows-plugins.png)

**A plugin is a program with your rights.** It can read your files and use the network, and Signalmast cannot prevent that. Turn on only plugins whose maker you trust.

- Every user turns on plugins for themselves. The approval is in your own profile, on Windows in `%APPDATA%\Signalmast Terminals\plugins.json`. A copy of the plugin in another folder needs its own.
- An approval covers every file in the folder. When a file changed, the next command or **Reload** turns the plugin off, and you look at it again. Signalmast runs a private copy of the approved files.
- A command or session that uses a saved login asks every time. It shows the login, the plugin and the server. The plugin then receives the password or private key itself. A password that belongs to another plugin or server is refused.
- Text that a plugin wants to type waits in the terminal until you choose **Type it**. Pressing Enter in the terminal does not accept it. It goes to that terminal only, also during MultiExec.
- A shared catalog cannot add or turn on a plugin. It can have sessions of one. Signalmast asks before it opens such a session for the first time, and again after its address changed. Sessions that you save yourself do not ask.
- Turning a plugin off ends its commands and sessions.

Sessions of plugins are in the catalog like others. Everyone who opens one needs the plugin. Signalmast 0.11 and older show such a session as a web page and cannot open it. When they save any change to the catalog, all sessions of plugins in it lose their plugin, so upgrade everyone who shares it first. `signalmast-cli` lists them as type `Browser` with a `plugin` field, and cannot connect to them.

## Make a plugin

`plugin.json`:

```json
{
  "id": "org.example.server-facts",
  "name": "Server facts",
  "version": "1.0",
  "protocol": 1,
  "program": { "windows": "run.cmd", "linux": "run", "macos": "run" },
  "adds": [
    { "type": "command", "id": "names", "name": "Look up the names of this server", "needs": ["session"] }
  ]
}
```

An `id` has small letters, digits, dots, dashes and underscores. `type` is `command`, `terminal` or `files`. The program must be a file in the folder, on Windows an `.exe`, `.cmd` or `.bat`. The folder can have 2,000 files and 256 MiB, and no links.

### Commands

| `needs` | The command receives | It works in |
|---|---|---|
| `session` | `name`, `kind`, `host`, `port` and `user` of the open session | Every tab |
| `selection` | The selected text | A terminal |
| `output` | All text of the terminal | A terminal |
| `login` | `username`, `password` and `private_key` of the saved login | A session with a saved login |

Signalmast starts the program in a temporary copy of its folder, which goes away at the end. Keep files elsewhere. It writes one line of JSON to its input, in UTF-8. Only what the command needs is in it.

```json
{"protocol":1,"command":"names","session":{"name":"Web","kind":"Ssh","host":"web.example.org","port":22,"user":"ops"}}
```

The program answers with lines of JSON on its output and then ends.

| Answer | Signalmast |
|---|---|
| `{"type":"notice","text":"Done"}` | Shows a short notice |
| `{"type":"show","title":"Names","text":"…"}` | Opens a window with text to read or copy |
| `{"type":"insert","text":"uptime"}` | Offers the text to the terminal where the command began |
| `{"type":"error","text":"No such host"}` | Shows an error |

A program that ends with an exit code other than 0 without an `error` shows the end of its error output. After a command with a login Signalmast hides that. One command can send 100 answers of up to 1 MiB. Signalmast stops the program, and everything it started, when you choose **Stop** or close Signalmast. Environment variables that begin with `SIGNALMAST_` are not passed on.

### Types of session

![Session of a plugin](../screenshots/windows-plugin-session.png)

An entry with the type `terminal` or `files` can have these fields. The session settings show only the fields that you name.

| Field | Meaning |
|---|---|
| `address` | What the address is called, such as `Container`. Without it there is no address |
| `port` | The usual port. A new session starts with it. Without it there is no port |
| `user` | `true` asks for a user name |
| `needs` | `["login"]` lets the user choose a saved login or type a password |
| `run` | For `terminal` only: an installed program to start, instead of the program of the plugin |

The request is the same as for a command, with the `id` of the type in `command`. `kind` in the session is the id of the plugin and of the type, such as `org.example.raw-tcp/raw`.

**A terminal with `run`** is the easiest. The plugin needs no program.

```json
{ "type": "terminal", "id": "docker", "name": "Docker container", "address": "Container",
  "run": ["docker", "exec", "-it", "{address}", "sh"] }
```

`{address}`, `{port}` and `{user}` are filled in and must not be empty. A value cannot start with a dash and can have only letters, digits and `. _ - : / \ @ + = , ~ [ ]`, because others can edit a shared catalog. The program must be on PATH, without a folder. On Windows it must be an `.exe`. It cannot receive a saved login, because everyone on the computer can read the arguments of a program.

**A terminal with a program** exchanges bytes as base64 until the program ends or the tab closes.

| Signalmast sends | The program sends |
|---|---|
| `{"type":"input","data":"bHMN"}` | `{"type":"output","data":"…"}` |
| `{"type":"resize","rows":30,"cols":100}` | `{"type":"error","text":"No such host"}` |

**Files**: the program first answers `ready` with what it can do: `mkdir`, `rename`, `remove` and `chmod`. Before that it can send `{"type":"ask","text":"Password?","secret":true}`, and Signalmast answers `{"do":"answer","text":"…"}`. After that Signalmast sends one question at a time and waits for exactly one answer. Any answer can be an `error`. The connection then stays open.

```json
{"type":"ready","can":["mkdir","rename","remove","chmod"]}
```

| Question | Answer |
|---|---|
| `{"do":"list","path":"."}` | `{"type":"list","path":"/home","entries":[…]}` with the full path |
| `{"do":"stat","path":"/a"}` | `{"type":"entry","entry":{…}}` or `{"type":"missing"}` |
| `{"do":"get","path":"/a"}` | `{"type":"done","size":9}`. The file is open. Give the size when you know it, because Signalmast then refuses a file that is not complete |
| `{"do":"more"}` | `{"type":"data","data":"…"}` in base64. Empty is the end |
| `{"do":"put","path":"/a","size":9,"overwrite":false}` | `done`, or an error when the file exists and `overwrite` is false |
| `{"do":"data","data":"…"}` | `done` |
| `{"do":"end"}` | `done` when the new file is complete |
| `{"do":"stop"}` | `done`. The user canceled the `get` or `put`. Keep the old file. After an error Signalmast ends the connection |
| `{"do":"mkdir","path":"/a"}` | `done` |
| `{"do":"rename","from":"/a","to":"/b"}` | `done`. Never replace a file |
| `{"do":"remove","path":"/a","folder":false}` | `done`. One file, or one empty folder. For a link, only the link |
| `{"do":"chmod","path":"/a","mode":420}` | `done`. The number is decimal |

`done` is short for `{"type":"done"}`. An entry has `name` and can have `folder`, `link`, `size`, `modified` in Unix seconds and `mode`. The first path is `.`, the start folder. Mark links, because Signalmast deletes everything inside a folder that is not one. An answer can have 64 MiB, and must come within two minutes. An `error` text must not have a password. Signalmast hides it when it finds one.

Never write a password to a file, an argument or an answer.

## Why a separate program

A library file (DLL, .so, .dylib) would run inside Signalmast, could read the unlocked vault and would take Signalmast down when it crashes. Rust also has no stable interface between separately built libraries. WebAssembly has no sockets or terminals of its own and adds many megabytes. A separate program works in every language and stays outside the vault.

RDP, VNC, Mosh, the X server and the tools stay modules of the program, see [Modules](development.md#modules).
