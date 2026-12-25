# MobaXterm comparison and Signalmast 0.16

This compares Signalmast 0.16 with MobaXterm as its public pages describe it. MobaXterm was not run side by side. Its [features](https://mobaxterm.mobatek.net/features.html), [documentation](https://mobaxterm.mobatek.net/documentation.html) and [download and changelog](https://mobaxterm.mobatek.net/download-home-edition.html) pages describe a tabbed terminal, an SFTP sidebar, MultiExec, macros, syntax highlighting, SSH tunnels, an X server and network tools. The 26.x changelog adds paste warnings, more VNC encodings, SFTP overwrite confirmation and Quick connect commands.

## What users say

Sources: [AlternativeTo](https://alternativeto.net/software/mobaxterm/about) and a [Hacker News thread](https://news.ycombinator.com/item?id=22246512).

- Praise: many tools in one program, the X server, SFTP and portability.
- Complaints: heavy and slow, a dated and cluttered interface, high-DPI problems, price and limits of the free edition, and closed source.

This is a summary of opinions, not a measurement. The two linked pages support the praise for combining many tools, and the complaints about price and free limits. The other complaints come from project research and do not appear on those two pages.

## Comparison

| Workflow | Signalmast 0.16 | Remaining difference |
|---|---|---|
| Tabs and layouts | Tabs, rename, reorder, split, four panes, detached windows | Detached tabs take no part in split or MultiExec |
| SSH and keys | OpenSSH in a tab, vault logins, jump hosts, key tool | Needs the OpenSSH client |
| Files beside SSH | Docked SFTP browser, edit in place, overwrite questions | Second login. Follow folder needs a shell line |
| File transfer | SFTP, FTP with explicit or implicit TLS, S3 | S3 has no single sign-on or assumed roles. HTTP proxies only |
| Broadcast and replay | MultiExec and recorded macros | Macros type input only, with no scripting or pauses |
| Terminal output | Search, highlighting, color schemes, logs, paste checks, sixel and iTerm2 pictures | On Windows, local and SSH tabs need `conpty.dll` and `OpenConsole.exe` beside Signalmast for sixel |
| Telnet, Rsh, serial | Built in | |
| VNC | Built-in viewer with VeNCrypt X509, RSA-AES and Apple login | No anonymous TLS or vendor logins such as MS-Logon |
| RDP | Embedded control, gateway, redirection, display options | Linux and macOS behavior is not tested |
| Unix graphics | Built-in X server on Windows, X11 forwarding | No GLX (3D) |
| XDMCP | Built in, in a tab | |
| Mosh | Built in | No scrollback |
| Local servers | TFTP, FTP, HTTP and the catalog server | Fewer server types |
| Network tools | Port check, lookup, ping, listening ports, Wake on LAN | No bundled Unix tools or package manager |
| Moving over | Imports MobaXterm, PuTTY and OpenSSH sessions, MobaXterm macros on request | Passwords are not imported. No Rsh, XDMCP, File or S3 bookmarks |

## Next steps

1. Test RDP redirection and gateways against a real Windows server. Basic RDP use is confirmed.
2. Test serial adapters, AWS, real display managers and macOS VNC.
3. Test Linux and macOS.
4. Check multi-monitor and mixed-DPI setups and large sessions. Measure start time and memory.
5. Make pictures reliable in Windows local and SSH tabs.

## Verification scope

See [development and verification](development.md). Local servers do not show how every real server behaves. Screenshots use sample data and do not show that a connection works.
