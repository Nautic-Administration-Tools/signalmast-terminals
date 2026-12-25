"""Checks the built-in TFTP, FTP and HTTP servers with other people's clients.

Needs: pip install tftpy, curl.exe, and optionally the inetutils ftp of Cygwin.
Usage: python serve.py TESTS_EXE NEW_FOLDER [CYGWIN_BASH]
Starts the ignored test servers::live::serve_for_independent_clients on 127.0.0.1.
"""
import ftplib, hashlib, json, os, subprocess, sys, time, urllib.request
from pathlib import Path

import tftpy

exe, root = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
bash = sys.argv[3] if len(sys.argv) > 3 else None
share = root / "share"
(share / "sub").mkdir(parents=True)
firmware = os.urandom(3_000_017)
(share / "fw.bin").write_bytes(firmware)
(share / "sub" / "note é.txt").write_text("hello\nworld\n", newline="\n")
(share / "even.bin").write_bytes(firmware[: 512 * 40])
out = root / "client"
out.mkdir()
log = open(root / "server.log", "w")
server = subprocess.Popen(
    [exe, "serve_for_independent_clients", "--ignored", "--nocapture"],
    env={**os.environ, "SIGNALMAST_SERVE_DIR": str(root)}, stdout=log, stderr=log)
failed = 0


def check(name, ok, detail=""):
    global failed
    failed += not ok
    print("ok  " if ok else "FAIL", name, detail if not ok else "")


def curl(*args, stdin=None):
    r = subprocess.run(["curl.exe", "-sS", "--max-time", "60", *map(str, args)],
                       capture_output=True, input=stdin)
    return r.returncode, r.stdout, r.stderr.decode(errors="replace")


try:
    while not (root / "ready.json").exists():
        assert server.poll() is None, "the server stopped"
        time.sleep(0.1)
    r = json.loads((root / "ready.json").read_text())
    login = f"{r['user']}:{r['password']}"
    http, ftp, tftp = (f"{s}://127.0.0.1:{r[s]}" for s in ("http", "ftp", "tftp"))
    up = root / "upload.bin"
    up.write_bytes(firmware[:2_000_000])

    # HTTP
    check("http needs a password", curl(f"{http}/fw.bin", "-o", os.devnull, "-w", "%{http_code}")[1] == b"401")
    check("curl http download", curl("-u", login, f"{http}/fw.bin")[1] == firmware)
    check("curl http range", curl("-u", login, "-r", "1000-1999", f"{http}/fw.bin")[1] == firmware[1000:2000])
    part = out / "part.bin"
    part.write_bytes(firmware[:1_234_567])
    curl("-u", login, "-C", "-", f"{http}/fw.bin", "-o", part)
    check("curl http resume", part.read_bytes() == firmware)
    code = curl("-u", login, "-T", up, f"{http}/http-up.bin", "-w", "%{http_code}")
    check("curl http upload", code[1].endswith(b"201") and (share / "http-up.bin").read_bytes() == up.read_bytes(), code)
    code = curl("-u", login, "-T", up, f"{http}/http-up.bin", "-w", "%{http_code}")
    check("curl http upload never replaces", code[1].endswith(b"409"), code)
    check("path outside", curl("-u", login, "--path-as-is", f"{http}/../ready.json", "-o", os.devnull, "-w", "%{http_code}")[1] == b"404")
    auth = urllib.request.HTTPPasswordMgrWithDefaultRealm()
    auth.add_password(None, http, r["user"], r["password"])
    opener = urllib.request.build_opener(urllib.request.HTTPBasicAuthHandler(auth))
    # The way browsers fetch a video or a PDF.
    answer = opener.open(urllib.request.Request(f"{http}/fw.bin", headers={
        "Range": "bytes=0-", "User-Agent": "Mozilla/5.0", "Accept-Encoding": "identity", "Sec-Fetch-Dest": "video"}))
    check("browser-like range", answer.status == 206 and answer.headers["Content-Range"] == f"bytes 0-3000016/3000017" and answer.read() == firmware)
    check("listing", b"note%20%C3%A9.txt" in opener.open(f"{http}/sub/").read())

    # FTP
    code = curl("-u", login, f"{ftp}/fw.bin")
    check("curl ftp download (EPSV)", code[1] == firmware, code[2])
    check("curl ftp download (PASV)", curl("-u", login, "--disable-epsv", f"{ftp}/fw.bin")[1] == firmware)
    check("curl ftp download (active)", curl("-u", login, "-P", "127.0.0.1", f"{ftp}/fw.bin")[1] == firmware)
    part.write_bytes(firmware[:1_234_567])
    curl("-u", login, "-C", "-", f"{ftp}/fw.bin", "-o", part)
    check("curl ftp resume", part.read_bytes() == firmware)
    code = curl("-u", login, "-T", up, f"{ftp}/sub/ftp-up.bin")
    check("curl ftp upload", code[0] == 0 and (share / "sub/ftp-up.bin").read_bytes() == up.read_bytes(), code)
    check("curl ftp upload never replaces", curl("-u", login, "-T", up, f"{ftp}/fw.bin")[0] != 0 and (share / "fw.bin").read_bytes() == firmware)
    check("curl ftp wrong password", curl("-u", "a:b", f"{ftp}/fw.bin")[0] == 67)
    f = ftplib.FTP(encoding="utf-8")
    f.connect("127.0.0.1", r["ftp"], timeout=20)
    f.login(r["user"], r["password"])
    f.cwd("sub")
    names = {n: facts for n, facts in f.mlsd()}
    check("ftplib mlsd", names["note é.txt"]["size"] == "12" and names["note é.txt"]["type"] == "file", names)
    check("ftplib size and list", f.size("/fw.bin") == len(firmware) and any("note é.txt" in x for x in f.nlst()))
    lines = []
    f.retrlines("LIST", lines.append)
    check("ftplib LIST", any(x.startswith("-rw") and x.endswith("note é.txt") for x in lines), lines)
    got = []
    f.retrbinary("RETR /fw.bin", got.append, rest=2_999_000)
    check("ftplib restart", b"".join(got) == firmware[2_999_000:])
    f.set_pasv(False)
    got = []
    f.retrbinary("RETR /fw.bin", got.append)
    check("ftplib active", b"".join(got) == firmware)
    f.quit()
    f = ftplib.FTP()
    f.connect("127.0.0.1", r["ftp"], timeout=20)
    check("ftplib anonymous", f.login().startswith("230"))
    f.quit()
    if bash:
        script = (f"open 127.0.0.1 {r['ftp']}\nuser {r['user']} {r['password']}\nbinary\nget fw.bin cyg.bin\n"
                  "passive\nget fw.bin cyg-other.bin\ncd sub\nput up.bin cyg-up.bin\nls\nbye\n")
        (out / "up.bin").write_bytes(up.read_bytes())
        p = subprocess.run([bash, "-lc", f"cd '{out.as_posix()}' && ftp -n -v"], input=script.encode(), capture_output=True, timeout=120)
        text = p.stdout.decode(errors="replace") + p.stderr.decode(errors="replace")
        for name in ("cyg.bin", "cyg-other.bin"):
            check(f"Cygwin ftp {name}", (out / name).exists() and (out / name).read_bytes() == firmware, text)
        check("Cygwin ftp upload", (share / "sub/cyg-up.bin").exists() and (share / "sub/cyg-up.bin").read_bytes() == up.read_bytes(), text)

    # TFTP
    code = curl(f"{tftp}/fw.bin")
    check("curl tftp download", code[1] == firmware, code[2])
    check("curl tftp blksize 1400", curl("--tftp-blksize", "1400", f"{tftp}/fw.bin")[1] == firmware)
    check("curl tftp without options", curl("--tftp-no-options", f"{tftp}/even.bin")[1] == firmware[: 512 * 40])
    code = curl("--tftp-blksize", "1024", "-T", up, f"{tftp}/tftp-up.bin")
    check("curl tftp upload", code[0] == 0 and (share / "tftp-up.bin").read_bytes() == up.read_bytes(), code)
    check("curl tftp upload never replaces", curl("-T", up, f"{tftp}/fw.bin")[0] != 0 and (share / "fw.bin").read_bytes() == firmware)
    check("curl tftp missing file", curl(f"{tftp}/missing")[0] == 68)
    c = tftpy.TftpClient("127.0.0.1", r["tftp"], {"blksize": 8192, "tsize": 0})
    c.download("fw.bin", str(out / "tftpy.bin"))
    check("tftpy download", (out / "tftpy.bin").read_bytes() == firmware)
    # On Windows tftpy 0.8.7 locks a file it opens itself and then sends it as empty.
    with open(up, "rb") as source:
        c.upload("tftpy-up.bin", source)
    check("tftpy upload", (share / "tftpy-up.bin").read_bytes() == up.read_bytes())
finally:
    (root / "stop").write_text("")
    try:
        server.wait(20)
    except subprocess.TimeoutExpired:
        server.kill()
    log.close()
left = [p.name for p in share.rglob(".signalmast-upload-*")]
check("no unfinished files", not left, left)
print("failed:", failed)
sys.exit(bool(failed))
