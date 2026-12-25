"""FTP servers for the ignored tests in crates/files/src/sftp/server_tests.rs. Loopback only, throwaway data.

Usage: python files_lab.py FOLDER [plain explicit implicit]
Needs pyftpdlib, and pyOpenSSL and cryptography for TLS. Writes FOLDER/ftp.json. The tests change
the folders, so start this again for every run. Under Cygwin it makes real symbolic links, and
junctions under Windows.
"""
import json, os, shutil, subprocess, sys, threading, time
from pathlib import Path

from pyftpdlib.authorizers import DummyAuthorizer
from pyftpdlib.handlers import FTPHandler
from pyftpdlib.servers import FTPServer

root = Path(sys.argv[1]).resolve()
modes = sys.argv[2:] or ["plain"]
root.mkdir(parents=True, exist_ok=True)


def link(at, to):
    if sys.platform == "win32":
        subprocess.run(["cmd", "/c", "mklink", "/J", at, to], check=True, stdout=subprocess.DEVNULL)
    else:
        os.symlink(to, at)


def tree(site):
    for folder in ["x/sub", "keep", "drop"]:
        (site / folder).mkdir(parents=True)
    for file in ["x/a", "x/sub/b", "keep/safe", "drop/there"]:
        (site / file).write_text("old")
        os.utime(site / file, (1700000000, 1700000000))
    link(site / "x" / "out", site / "keep")
    link(site / "x" / "sub" / "up", site / "x")


def certificate():
    import datetime, ipaddress
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import NameOID

    def make(name, issuer, sign, extensions):
        key = ec.generate_private_key(ec.SECP256R1())
        now = datetime.datetime.now(datetime.timezone.utc)
        subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
        b = x509.CertificateBuilder().subject_name(subject).issuer_name(issuer or subject)
        b = b.public_key(key.public_key()).serial_number(x509.random_serial_number())
        b = b.not_valid_before(now - datetime.timedelta(days=1))
        b = b.not_valid_after(now + datetime.timedelta(days=2))
        for e, critical in extensions:
            b = b.add_extension(e, critical)
        return b.sign(sign or key, hashes.SHA256()), key

    pem = serialization.Encoding.PEM
    ca, ca_key = make("Signalmast lab", None, None, [(x509.BasicConstraints(True, None), True)])
    local = x509.IPAddress(ipaddress.ip_address("127.0.0.1"))
    names = x509.SubjectAlternativeName([local, x509.DNSName("localhost")])
    leaf, key = make("localhost", ca.subject, ca_key, [(names, False)])
    (root / "ca.pem").write_bytes(ca.public_bytes(pem))
    plain = serialization.NoEncryption()
    text = key.private_bytes(pem, serialization.PrivateFormat.PKCS8, plain)
    (root / "server.pem").write_bytes(leaf.public_bytes(pem) + text)


def serve(mode):
    site = root / mode
    shutil.rmtree(site, ignore_errors=True)
    tree(site)
    auth = DummyAuthorizer()
    auth.add_user("lab", "correct horse", str(site), perm="elradfmwMT")
    # Takes uploads and shows nothing.
    auth.override_perm("lab", str(site / "drop"), "w", recursive=True)
    if mode == "plain":
        base = FTPHandler
    else:
        from pyftpdlib.handlers import TLS_FTPHandler as base

    class Handler(base):
        authorizer = auth
        if mode != "plain":
            certfile = str(root / "server.pem")
            tls_control_required = True
            tls_data_required = True

        if mode == "implicit":

            def handle(self):
                self.secure_connection(self.get_ssl_context())
                super().handle()

    server = FTPServer(("127.0.0.1", 0), Handler)
    return {"port": server.socket.getsockname()[1], "root": str(site)}, server


if {"explicit", "implicit"} & set(modes):
    certificate()
info, servers = {}, []
for mode in modes:
    info[mode], server = serve(mode)
    servers.append(server)
# All servers share one event loop.
threading.Thread(target=servers[0].serve_forever, daemon=True).start()
(root / "ftp.json.tmp").write_text(json.dumps(info))
(root / "ftp.json.tmp").replace(root / "ftp.json")
time.sleep(float(os.environ.get("LAB_SECONDS", "600")))
