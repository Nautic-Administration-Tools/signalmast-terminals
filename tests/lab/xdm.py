#!/usr/bin/env python3
"""A small X display manager for tests, written from the XDMCP standard of X.Org.

usage: xdm.py PORT FOLDER BASH [COMMAND]
Listens on UDP 127.0.0.1:PORT. When a display is managed it runs COMMAND in BASH with DISPLAY
and XAUTHORITY set. XDM_OUT names FOLDER/out.txt. SIGNALMAST_XDM=decline, nocookie or mute makes
it misbehave.
"""
import os, secrets, socket, struct, subprocess, sys

port, folder, bash = int(sys.argv[1]), os.path.abspath(sys.argv[2]), sys.argv[3]
command = sys.argv[4] if len(sys.argv) > 4 else (
    "twm & xclock -geometry 150x150+600+100 & exec xterm -geometry 60x20+50+60 -e bash --norc")
mode = os.environ.get("SIGNALMAST_XDM", "")
os.makedirs(folder, exist_ok=True)
arr = lambda b: struct.pack(">H", len(b)) + b
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("127.0.0.1", port))
session, cookie, child, managed = 0, b"", None, None
print("ready", flush=True)


def send(op, body, to):
    s.sendto(struct.pack(">HHH", 1, op, len(body)) + body, to)


class Reader:
    def __init__(self, b): self.b = b
    def take(self, n):
        assert len(self.b) >= n, "short"
        r, self.b = self.b[:n], self.b[n:]
        return r
    def u8(self): return self.take(1)[0]
    def u16(self): return struct.unpack(">H", self.take(2))[0]
    def u32(self): return struct.unpack(">I", self.take(4))[0]
    def array(self): return self.take(self.u16())


while True:
    try:
        data, who = s.recvfrom(8192)
    except ConnectionResetError:
        continue
    r = Reader(data)
    version, op, length = r.u16(), r.u16(), r.u16()
    assert version == 1 and length == len(r.b), data
    print("got", op, flush=True)
    if mode == "mute":
        continue
    if op == 2:  # Query
        for _ in range(r.u8()):
            r.array()
        send(5, arr(b"") + arr(b"labhost") + arr(b"0 users"), who)
    elif op == 7:  # Request
        display = r.u16()
        kinds = [r.u16() for _ in range(r.u8())]
        addresses = [r.array() for _ in range(r.u8())]
        r.array(), r.array()
        names = [r.array() for _ in range(r.u8())]
        r.array()
        assert not r.b
        assert kinds == [0] and addresses == [bytes([127, 0, 0, 1])], (kinds, addresses)
        assert b"MIT-MAGIC-COOKIE-1" in names
        if mode == "decline":
            send(9, arr(b"No more displays") + arr(b"") + arr(b""), who)
            continue
        session, cookie, managed = secrets.randbits(32), secrets.token_bytes(16), None
        name, value = (b"", b"") if mode == "nocookie" else (b"MIT-MAGIC-COOKIE-1", cookie)
        send(8, struct.pack(">I", session) + arr(b"") + arr(b"") + arr(name) + arr(value), who)
    elif op == 10:  # Manage
        number, display = r.u32(), r.u16()
        r.array()
        assert number == session
        if managed == number:
            continue  # A repeated packet for a session that already runs.
        managed = number
        auth = os.path.join(folder, "xauthority")
        with open(auth, "wb") as f:
            f.write(b"\xff\xff" + arr(b"") + arr(b"") + arr(b"MIT-MAGIC-COOKIE-1") + arr(cookie))
        env = dict(os.environ, DISPLAY=f"127.0.0.1:{display}", XAUTHORITY=auth,
                   XDM_OUT=os.path.join(folder, "out.txt").replace("\\", "/"))
        child = subprocess.Popen([bash, "-c", "export PATH=/usr/bin; " + command], env=env)
        print("managed", display, flush=True)
    elif op == 13:  # KeepAlive
        display, number = r.u16(), r.u32()
        alive = child is not None and child.poll() is None and number == session
        send(14, struct.pack(">BI", alive, number if alive else 0), who)
