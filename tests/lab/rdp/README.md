# RDP lab

An independent RDP server for Signalmast's embedded Remote Desktop, built on Devolutions' IronRDP. It is a separate Cargo project and not part of the application. It listens on 127.0.0.1 only and uses TLS and NLA with the user `lab` and the password `signalmast-lab`. It never opens a file, printer or card that the client offers.

```sh
cd tests/lab/rdp
cargo build --locked
```

## Rust tests

Set `SIGNALMAST_RDP_LAB` to the full path of the built `signalmast-rdp-lab.exe` and run:

```sh
cargo test -p signalmast-rdp live_rdp -- --ignored --test-threads 1
```

They cover a wrong password, the certificate warning, login, resizing, scales of 100, 150 and 200 percent, full screen, moving to another window, a dropped connection, the end of a session and ten connections in a row. They show windows for about a minute. Use desk.py to keep them away from your screen.

## The real app

driver.py and check.py drive a copy of `signalmast-term.exe` in a new folder with posted messages. Use a Python venv with `pywin32 uiautomation comtypes psutil pillow pefile`.

```sh
python desk.py python check.py C:\\path\\signalmast-term.exe
```

windows.py takes the same argument. It moves a live remote desktop to a window of its own and back, and closes it there.

desk.py runs a program on a private desktop and stops everything it started at the end. Windows then gives no pointer position, so driver.py answers `GetCursorPos` for the control in the memory of its own test process. `desk.py --station` uses a private window station with a clipboard of its own. OpenGL windows stay blank in captures there.
