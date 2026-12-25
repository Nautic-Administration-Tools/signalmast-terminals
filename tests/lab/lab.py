"""Local servers for the ignored tests in src/live_tests.rs. Loopback only, throwaway data.

Needs: pip install asyncssh pyftpdlib "moto[server,s3]"
Usage: python lab.py FOLDER   (writes FOLDER/lab.json when all servers are ready)
"""
import asyncio, json, os, struct, sys, threading
from pathlib import Path

import asyncssh

root = Path(sys.argv[1]).resolve()
files = root / "files"
(files / "docs" / "deep").mkdir(parents=True, exist_ok=True)
(files / "readme.txt").write_text("hello from the lab\n")
(files / "docs" / "deep" / "note.txt").write_text("nested\n")
(files / "big.bin").write_bytes(os.urandom(1 << 20) * 24)
USER, PASSWORD = "lab", "correct horse"


class Server(asyncssh.SSHServer):
    def begin_auth(self, username):
        return True

    def password_auth_supported(self):
        return True

    def validate_password(self, username, password):
        return username == USER and password == PASSWORD

    def connection_requested(self, *_):
        return True

    def server_requested(self, *_):
        return True


async def shell(process):
    process.stdout.write("\x1b]7;file://lab/docs\x07Welcome\r\nlab$ ")
    if process.command:
        process.stdout.write(f"ran {process.command}\r\n")
    try:
        async for line in process.stdin:
            line = line.strip()
            if line == "exit":
                break
            if line == "size":
                w, h, *_ = process.term_size
                process.stdout.write(f"{w}x{h}\r\nlab$ ")
            elif line == "flood":
                for i in range(200000):
                    process.stdout.write(f"line {i} ERROR 10.0.0.1 ok\r\n")
                    if i % 500 == 0:
                        await process.stdout.drain()
                process.stdout.write("flood done\r\nlab$ ")
            else:
                process.stdout.write(f"you said {line}\r\nlab$ ")
    except (asyncssh.BreakReceived, asyncssh.TerminalSizeChanged):
        pass
    process.exit(0)


async def telnet(reader, writer):
    writer.write(b"\xff\xfb\x01\xff\xfb\x03\xff\xfd\x18\xff\xfd\x1flogin: ")
    await writer.drain()
    text = b""
    try:
        while data := await reader.read(256):
            for b in data:
                if b == 13:
                    writer.write(b"\r\ntelnet says hi " + text[-3:] + b"\r\n")
                    text = b""
                elif 32 <= b < 127:
                    text += bytes([b])
                    writer.write(bytes([b]))
            await writer.drain()
    except ConnectionError:
        pass


async def vnc(reader, writer):
    """RFB 3.8, no authentication, raw pixels: a red screen that turns green on a key."""
    w, h = 320, 200
    try:
        writer.write(b"RFB 003.008\n")
        await reader.readexactly(12)
        writer.write(b"\x01\x01")
        await reader.readexactly(1)
        writer.write(b"\0\0\0\0")
        await reader.readexactly(1)
        pf = struct.pack(">BBBBHHHBBB3x", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
        writer.write(struct.pack(">HH", w, h) + pf + struct.pack(">I", 3) + b"lab")
        shift, color, sent, asked = (16, 8, 0), (255, 0, 0), None, False
        while True:
            kind = (await reader.readexactly(1))[0]
            if kind == 0:
                f = struct.unpack(">3xBBBBHHHBBB3x", await reader.readexactly(19))
                shift = f[7:10]
            elif kind == 2:
                n = struct.unpack(">xH", await reader.readexactly(3))[0]
                await reader.readexactly(4 * n)
            elif kind == 3:
                await reader.readexactly(9)
                asked = True
            elif kind == 4:
                down, _ = struct.unpack(">BxxI", await reader.readexactly(7))
                if down:
                    color = (0, 255, 0)
            elif kind == 5:
                await reader.readexactly(5)
            elif kind == 6:
                n = struct.unpack(">3xI", await reader.readexactly(7))[0]
                await reader.readexactly(n)
            if asked and sent != color:
                v = sum(c << s for c, s in zip(color, shift))
                writer.write(struct.pack(">BxHHHHHi", 0, 1, 0, 0, w, h, 0))
                writer.write(struct.pack("<I", v) * (w * h))
                await writer.drain()
                sent, asked = color, False
    except (asyncio.IncompleteReadError, ConnectionError):
        pass


def ftp():
    from pyftpdlib.authorizers import DummyAuthorizer
    from pyftpdlib.handlers import FTPHandler
    from pyftpdlib.servers import FTPServer

    auth = DummyAuthorizer()
    auth.add_user(USER, PASSWORD, str(files), perm="elradfmwMT")

    class Handler(FTPHandler):
        authorizer = auth

    server = FTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.socket.getsockname()[1]


def s3():
    import boto3
    from moto.server import ThreadedMotoServer

    server = ThreadedMotoServer(ip_address="127.0.0.1", port=0, verbose=False)
    server.start()
    port = server.get_host_and_port()[1]
    client = boto3.client(
        "s3",
        endpoint_url=f"http://127.0.0.1:{port}",
        region_name="us-east-1",
        aws_access_key_id="lab",
        aws_secret_access_key="lab",
    )
    client.create_bucket(Bucket="lab-bucket")
    client.put_object(Bucket="lab-bucket", Key="docs/a file+é.txt", Body=b"s3 text")
    return port


async def main():
    key = asyncssh.generate_private_key("ssh-ed25519")
    ssh = await asyncssh.create_server(
        Server,
        "127.0.0.1",
        0,
        server_host_keys=[key],
        process_factory=shell,
        sftp_factory=lambda c: asyncssh.SFTPServer(c, chroot=str(files)),
        encoding="utf-8",
        line_editor=True,
    )
    tel = await asyncio.start_server(telnet, "127.0.0.1", 0)
    rfb = await asyncio.start_server(vnc, "127.0.0.1", 0)
    info = {
        "pid": os.getpid(),
        "ssh": ssh.sockets[0].getsockname()[1],
        "telnet": tel.sockets[0].getsockname()[1],
        "vnc": rfb.sockets[0].getsockname()[1],
        "ftp": ftp(),
        "s3": s3(),
    }
    (root / "lab.json.tmp").write_text(json.dumps(info))
    (root / "lab.json.tmp").replace(root / "lab.json")
    await asyncio.sleep(float(os.environ.get("LAB_SECONDS", "900")))


asyncio.run(main())
