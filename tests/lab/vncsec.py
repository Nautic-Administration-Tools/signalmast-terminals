"""VNC server for tests of sign-ins that Cygwin's Xvnc lacks: RSA-AES, Apple and accounts.

It uses OpenSSL through the "cryptography" package, not the crates of Signalmast, and follows
SSecurityRSAAES.cxx and SMsgReader.cxx of TigerVNC 1.15. It is not real server software.
    python vncsec.py TYPE [CERT KEY]
TYPE is a security type number. It prints the port, then one JSON line per event. A click
puts "Grüße € 日本" on the clipboard. The account is lab with the password secret-12345.
"""
import hashlib, json, os, socket, ssl, struct, sys, threading, zlib
from cryptography.hazmat.primitives.asymmetric import padding, rsa
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
from cryptography.hazmat.primitives.cmac import CMAC

KIND = int(sys.argv[1])
USER, PASSWORD, TEXT = b"lab", b"secret-12345", "Grüße € 日本\nline two"
W, H = 320, 200
KEY = rsa.generate_private_key(65537, 2048)


def say(**event):
    print(json.dumps(event), flush=True)


class Plain:
    def __init__(self, sock):
        self.sock = sock

    def read(self, n):
        out = b""
        while len(out) < n:
            part = self.sock.recv(n - len(out))
            if not part:
                raise EOFError
            out += part
        return out

    def write(self, data):
        self.sock.sendall(data)


class Aes:
    """Messages of RSA-AES: length, AES-EAX data, 16 byte tag."""

    def __init__(self, raw, receive, send):
        self.raw, self.keys, self.count, self.data = raw, (receive, send), [0, 0], b""

    def omac(self, key, kind, data):
        mac = CMAC(algorithms.AES(key))
        mac.update(bytes(15) + bytes([kind]) + data)
        return mac.finalize()

    def eax(self, side, head, data, seal):
        key, number = self.keys[side], self.count[side].to_bytes(16, "little")
        self.count[side] += 1
        nonce = self.omac(key, 0, number)
        out = Cipher(algorithms.AES(key), modes.CTR(nonce)).encryptor().update(data)
        tag = zip(nonce, self.omac(key, 1, head), self.omac(key, 2, out if seal else data))
        return out, bytes(a ^ b ^ c for a, b, c in tag)

    def read(self, n):
        while len(self.data) < n:
            head = self.raw.read(2)
            size = struct.unpack(">H", head)[0]
            data, tag = self.raw.read(size), self.raw.read(16)
            out, expected = self.eax(0, head, data, False)
            assert tag == expected, "wrong tag"
            self.data += out
        out, self.data = self.data[:n], self.data[n:]
        return out

    def write(self, data):
        for at in range(0, len(data), 8192):
            part = data[at : at + 8192]
            head = struct.pack(">H", len(part))
            out, tag = self.eax(1, head, part, True)
            self.raw.write(head + out + tag)


def rsa_aes(raw, large):
    digest = hashlib.sha256 if large else hashlib.sha1
    size = 32 if large else 16
    key = KEY
    numbers = key.public_key().public_numbers()
    mine = struct.pack(">I", 2048) + numbers.n.to_bytes(256, "big") + numbers.e.to_bytes(256, "big")
    raw.write(mine)
    bits = raw.read(4)
    n = (struct.unpack(">I", bits)[0] + 7) // 8
    body = raw.read(2 * n)
    theirs = bits + body
    client = rsa.RSAPublicNumbers(
        int.from_bytes(body[n:], "big"), int.from_bytes(body[:n], "big")
    ).public_key()
    here = os.urandom(size)
    raw.write(struct.pack(">H", n) + client.encrypt(here, padding.PKCS1v15()))
    assert struct.unpack(">H", raw.read(2))[0] == 256
    there = key.decrypt(raw.read(256), padding.PKCS1v15())
    aes = Aes(raw, digest(here + there).digest()[:size], digest(there + here).digest()[:size])
    aes.write(digest(mine + theirs).digest())
    assert aes.read(digest().digest_size) == digest(theirs + mine).digest(), "wrong hash"
    aes.write(bytes([1]))
    user = aes.read(aes.read(1)[0])
    password = aes.read(aes.read(1)[0])
    return aes, (user, password)


def apple(raw):
    # The 1024 bit prime of RFC 2409.
    prime = int(
        "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DD"
        "EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED"
        "EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF", 16)
    secret = int.from_bytes(os.urandom(128), "big")
    raw.write(struct.pack(">HH", 2, 128) + prime.to_bytes(128, "big") + pow(2, secret, prime).to_bytes(128, "big"))
    data, client = raw.read(128), int.from_bytes(raw.read(128), "big")
    key = hashlib.md5(pow(client, secret, prime).to_bytes(128, "big")).digest()
    login = Cipher(algorithms.AES(key), modes.ECB()).decryptor().update(data)
    return login[:64].split(b"\0")[0], login[64:].split(b"\0")[0]


def cut(flags, body=b""):
    return struct.pack(">BxxxiI", 3, -(4 + len(body)), flags) + body


def session(s):
    s.read(1)
    s.write(struct.pack(">HH", W, H) + bytes(16) + struct.pack(">I", 3) + b"Lab")
    frame = b"".join(bytes([x * 255 // W, y * 255 // H, 128, 0]) for y in range(H) for x in range(W))
    first, down = True, False
    while True:
        kind = s.read(1)[0]
        if kind == 0:
            s.read(19)
        elif kind == 2:
            count = struct.unpack(">xH", s.read(3))[0]
            codes = struct.unpack(f">{count}i", s.read(4 * count))
            if struct.unpack(">i", b"\xc0\xa1\xe5\xce")[0] in codes:
                s.write(cut(0x1F000001, struct.pack(">I", 20 << 20)))
        elif kind == 3:
            s.read(9)
            if first:
                first = False
                s.write(struct.pack(">BxHHHHHi", 0, 1, 0, 0, W, H, 0) + frame)
        elif kind == 4:
            s.read(7)
        elif kind == 5:
            mask = s.read(5)[0]
            if mask & 1 and not down:
                s.write(cut(0x08000001))
            down = mask & 1
        elif kind == 6:
            size = struct.unpack(">xxxi", s.read(7))[0]
            assert size < 0, "the client must use the extended clipboard"
            body = s.read(-size)
            flags = struct.unpack(">I", body[:4])[0]
            say(clipboard=hex(flags))
            if flags & 1 << 24:
                assert flags & 1
            elif flags & 1 << 27:
                s.write(cut(0x02000001))
            elif flags & 1 << 25:
                text = TEXT.replace("\n", "\r\n").encode() + b"\0"
                s.write(cut(0x10000001, zlib.compress(struct.pack(">I", len(text)) + text)))
            elif flags & 1 << 28:
                text = zlib.decompress(body[4:])
                assert struct.unpack(">I", text[:4])[0] == len(text) - 4 and text[-1] == 0
                say(text=text[4:-1].decode())
        else:
            raise AssertionError(f"message {kind}")


def serve(sock):
    raw = s = Plain(sock)
    s.write(b"RFB 003.008\n")
    s.read(12)
    s.write(bytes([1, 19 if KIND > 255 else KIND]))
    s.read(1)
    if KIND > 255:
        s.write(b"\0\2")
        assert s.read(2) == b"\0\2"
        s.write(b"\0\1" + struct.pack(">I", KIND))
        assert struct.unpack(">I", s.read(4))[0] == KIND
        s.write(b"\1")
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(sys.argv[2], sys.argv[3])
        s = Plain(tls.wrap_socket(sock, server_side=True))
        user, password = struct.unpack(">II", s.read(8))
        login = s.read(user), s.read(password)
    elif KIND == 30:
        login = apple(s)
    else:
        aes, login = rsa_aes(s, KIND > 128)
        s = aes if KIND in (5, 129) else raw
    good = login == (USER, PASSWORD)
    say(login=good)
    if not good:
        s.write(struct.pack(">II", 1, 5) + b"wrong")
        return
    s.write(bytes(4))
    session(s)


def run(sock):
    try:
        serve(sock)
    except (EOFError, OSError):
        pass
    except Exception as e:
        say(error=repr(e))
    sock.close()


listener = socket.socket()
listener.bind(("127.0.0.1", 0))
listener.listen(4)
say(port=listener.getsockname()[1])
threading.Thread(target=lambda: (sys.stdin.read(), os._exit(0)), daemon=True).start()
while True:
    threading.Thread(target=run, args=(listener.accept()[0],), daemon=True).start()
