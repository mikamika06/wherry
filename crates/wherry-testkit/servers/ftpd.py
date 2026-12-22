import argparse
import datetime
import hashlib
import ipaddress
import logging
import os
import sys

from pyftpdlib.authorizers import DummyAuthorizer
from pyftpdlib.handlers import FTPHandler
from pyftpdlib.handlers.ftp.dispatchers import ActiveDTP
from pyftpdlib.servers import FTPServer

HASH_ALGOS = {"SHA-256": "sha256", "SHA-1": "sha1", "MD5": "md5"}
X_HASH_CMDS = {"XSHA256": "sha256", "XSHA1": "sha1", "XMD5": "md5"}


def parse_args():
    p = argparse.ArgumentParser()
    p.add_argument("--port", type=int, required=True)
    p.add_argument("--root", required=True)
    p.add_argument("--user", default="wherry")
    p.add_argument("--password", default="secret")
    p.add_argument("--anonymous", action="store_true")
    p.add_argument("--tls", choices=["none", "explicit", "implicit"], default="none")
    p.add_argument("--cert")
    p.add_argument("--key")
    p.add_argument("--cert-der")
    p.add_argument("--tls-max", choices=["1.2", "1.3"], default="1.3")
    p.add_argument("--require-reuse", action="store_true")
    p.add_argument("--passive-ports")
    p.add_argument("--masquerade")
    p.add_argument("--no-mlst", action="store_true")
    p.add_argument("--no-epsv", action="store_true")
    p.add_argument("--hash", choices=["none", "hash", "x"], default="none")
    p.add_argument("--debug", action="store_true")
    p.add_argument("--hide-auth-feat", action="store_true")
    return p.parse_args()


def generate_cert(cert_path, key_path, der_path):
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import NameOID

    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "wherry-test-ftpd")])
    now = datetime.datetime.now(datetime.timezone.utc)
    cert = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(days=1))
        .not_valid_after(now + datetime.timedelta(days=30))
        .add_extension(
            x509.SubjectAlternativeName(
                [x509.DNSName("localhost"), x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]
            ),
            critical=False,
        )
        .sign(key, hashes.SHA256())
    )
    with open(key_path, "wb") as f:
        f.write(
            key.private_bytes(
                serialization.Encoding.PEM,
                serialization.PrivateFormat.PKCS8,
                serialization.NoEncryption(),
            )
        )
    with open(cert_path, "wb") as f:
        f.write(cert.public_bytes(serialization.Encoding.PEM))
    if der_path:
        with open(der_path, "wb") as f:
            f.write(cert.public_bytes(serialization.Encoding.DER))


def file_digest(path, algo):
    h = hashlib.new(algo)
    with open(path, "rb") as f:
        while True:
            chunk = f.read(1 << 20)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


class DetachingActiveDTP(ActiveDTP):
    _delegated = False

    def handle_connect(self):
        ActiveDTP.handle_connect(self)
        self._delegated = not self._closed

    def close(self):
        if self._delegated:
            self._fileno = None
            self.socket = None
        ActiveDTP.close(self)


def hash_mixin(base, mode):
    if mode == "none":
        return base

    class Hashing(base):
        proto_cmds = base.proto_cmds.copy()
        _hash_algo = "SHA-1"

        def ftp_FEAT(self, line):
            if mode == "hash":
                algos = ";".join(a + ("*" if a == self._hash_algo else "") for a in HASH_ALGOS)
                self._extra_feats = [f for f in self._extra_feats if not f.startswith("HASH")] + ["HASH " + algos]
            else:
                self._extra_feats = [f for f in self._extra_feats if f not in X_HASH_CMDS] + list(X_HASH_CMDS)
            return base.ftp_FEAT(self, line)

        def ftp_OPTS(self, line):
            parts = line.split(" ", 1)
            if mode == "hash" and parts[0].upper() == "HASH":
                if len(parts) == 1:
                    self.respond("200 " + self._hash_algo)
                elif parts[1].upper() in HASH_ALGOS:
                    self._hash_algo = parts[1].upper()
                    self.respond("200 " + self._hash_algo)
                else:
                    self.respond("501 Unknown algorithm.")
                return
            return base.ftp_OPTS(self, line)

        def _digest(self, path, algo):
            if not os.path.lexists(path):
                self.respond("550 No such file or directory.")
                return None
            if not self.fs.isfile(self.fs.realpath(path)):
                self.respond("550 Not a regular file.")
                return None
            try:
                return file_digest(path, algo)
            except OSError as err:
                self.respond("550 " + err.strerror)
                return None

        def ftp_HASH(self, path):
            digest = self._digest(path, HASH_ALGOS[self._hash_algo])
            if digest is None:
                return
            size = os.path.getsize(path)
            end = max(size - 1, 0)
            self.respond(f"213 {self._hash_algo} 0-{end} {digest} {self.fs.fs2ftp(path)}")

        def ftp_XSHA256(self, path):
            self._x_hash(path, "sha256")

        def ftp_XSHA1(self, path):
            self._x_hash(path, "sha1")

        def ftp_XMD5(self, path):
            self._x_hash(path, "md5")

        def _x_hash(self, path, algo):
            digest = self._digest(path, algo)
            if digest is not None:
                self.respond(f"250 {digest}")

    if mode == "hash":
        Hashing.proto_cmds["HASH"] = dict(perm="r", auth=True, arg=True, help="Syntax: HASH <SP> file-name")
    else:
        for cmd in X_HASH_CMDS:
            Hashing.proto_cmds[cmd] = dict(perm="r", auth=True, arg=True, help=f"Syntax: {cmd} <SP> file-name")
    return Hashing


def build_handler(args):
    if args.tls == "none":
        base = FTPHandler
    else:
        from OpenSSL import SSL
        from OpenSSL._util import lib
        from pyftpdlib.handlers import TLS_DTPHandler, TLS_FTPHandler

        if not (os.path.exists(args.cert) and os.path.exists(args.key)):
            generate_cert(args.cert, args.key, args.cert_der)

        context = SSL.Context(SSL.TLS_SERVER_METHOD)
        context.use_certificate_chain_file(args.cert)
        context.use_privatekey_file(args.key)
        context.set_options(SSL.OP_NO_SSLv2 | SSL.OP_NO_SSLv3 | SSL.OP_NO_COMPRESSION)
        context.set_session_id(b"wherry-test-ftpd")
        if args.tls_max == "1.2":
            context.set_max_proto_version(SSL.TLS1_2_VERSION)

        require_reuse = args.require_reuse

        class CheckingDTPHandler(TLS_DTPHandler):
            def handle_ssl_established(self):
                reused = bool(lib.SSL_session_reused(self.socket._ssl))
                version = self.socket.get_protocol_version_name()
                print(f"data-tls reused={int(reused)} version={version}", file=sys.stderr, flush=True)
                if require_reuse and not reused:
                    self.cmd_channel.respond("522 SSL connection failed: session reuse required")
                    self.close()

        hide_auth = args.hide_auth_feat

        class TLSHandler(TLS_FTPHandler):
            ssl_context = context
            dtp_handler = CheckingDTPHandler

            def __init__(self, conn, server, ioloop=None):
                TLS_FTPHandler.__init__(self, conn, server, ioloop)
                if hide_auth:
                    self._extra_feats = [f for f in self._extra_feats if not f.startswith("AUTH")]

        base = TLSHandler
        if args.tls == "implicit":

            class ImplicitTLSHandler(TLSHandler):
                _greeted = False

                def handle(self):
                    self.secure_connection(self.ssl_context)

                def handle_ssl_established(self):
                    if not self._greeted:
                        self._greeted = True
                        TLSHandler.handle(self)

                def ftp_AUTH(self, line):
                    self.respond("503 Already using TLS.")

            base = ImplicitTLSHandler

    handler = hash_mixin(base, args.hash)

    class Handler(handler):
        proto_cmds = handler.proto_cmds.copy()
        active_dtp = DetachingActiveDTP

    removed = set()
    if args.no_mlst:
        removed |= {"MLST", "MLSD"}
    if args.no_epsv:
        removed |= {"EPSV"}
    for cmd in removed:
        Handler.proto_cmds.pop(cmd, None)
    if args.masquerade:
        Handler.masquerade_address = args.masquerade
    if args.passive_ports:
        lo, hi = args.passive_ports.split("-")
        Handler.passive_ports = list(range(int(lo), int(hi) + 1))
    Handler.banner = "wherry test ftpd ready"
    return Handler


def main():
    args = parse_args()
    level = logging.DEBUG if args.debug else logging.INFO
    logging.basicConfig(level=level, stream=sys.stderr, format="%(asctime)s %(message)s")
    root = os.path.abspath(args.root)
    os.makedirs(root, exist_ok=True)
    authorizer = DummyAuthorizer()
    authorizer.add_user(args.user, args.password, root, perm="elradfmwMT")
    if args.anonymous:
        authorizer.add_anonymous(root, perm="elr")
    handler = build_handler(args)
    handler.authorizer = authorizer
    server = FTPServer(("127.0.0.1", args.port), handler)
    server.max_cons = 64
    print(f"listening on 127.0.0.1:{args.port} tls={args.tls}", file=sys.stderr, flush=True)
    server.serve_forever(handle_exit=True)


if __name__ == "__main__":
    main()
