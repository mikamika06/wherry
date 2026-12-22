import argparse
import asyncio
import hashlib
import sys

import asyncssh
from asyncssh.packet import String
from asyncssh.sftp import FXP_EXTENDED_REPLY, SFTPServerHandler

try:
    from asyncssh.sftp import _to_local_path
except ImportError:
    def _to_local_path(path):
        return path


class CheckFileReply:
    def __init__(self, digest):
        self.digest = digest

    def encode(self, version):
        return String(b"check-file") + String(b"sha256") + self.digest

    def __str__(self):
        return "check-file sha256 " + self.digest.hex()


async def process_check_file_name(handler, packet):
    path = packet.get_string()
    algorithms = packet.get_string()
    start = packet.get_uint64()
    length = packet.get_uint64()
    packet.get_uint32()
    packet.check_end()
    if b"sha256" not in algorithms.split(b","):
        raise asyncssh.SFTPOpUnsupported("only sha256 is supported")
    local = _to_local_path(handler._server.map_path(path))

    def digest():
        h = hashlib.sha256()
        remaining = length if length else None
        with open(local, "rb") as f:
            f.seek(start)
            while remaining is None or remaining > 0:
                size = 1 << 20 if remaining is None else min(1 << 20, remaining)
                chunk = f.read(size)
                if not chunk:
                    break
                h.update(chunk)
                if remaining is not None:
                    remaining -= len(chunk)
        return h.digest()

    try:
        return CheckFileReply(await asyncio.get_running_loop().run_in_executor(None, digest))
    except FileNotFoundError:
        raise asyncssh.SFTPNoSuchFile("no such file")
    except PermissionError:
        raise asyncssh.SFTPPermissionDenied("permission denied")
    except IsADirectoryError:
        raise asyncssh.SFTPFailure("is a directory")


def enable_check_file():
    SFTPServerHandler._packet_handlers[b"check-file-name"] = process_check_file_name
    SFTPServerHandler._return_types = dict(SFTPServerHandler._return_types)
    SFTPServerHandler._return_types[b"check-file-name"] = FXP_EXTENDED_REPLY
    SFTPServerHandler._extensions = list(SFTPServerHandler._extensions) + [(b"check-file", b"sha256")]


def disable_limits():
    SFTPServerHandler._extensions = [e for e in SFTPServerHandler._extensions if e[0] != b"limits@openssh.com"]


class ClampedSFTPServer(asyncssh.SFTPServer):
    max_read = None

    def read(self, file_obj, offset, size):
        if self.max_read:
            size = min(size, self.max_read)
        return super().read(file_obj, offset, size)


class Server(asyncssh.SSHServer):
    def __init__(self, user, password, mode):
        self.user = user
        self.password = password
        self.mode = mode

    def begin_auth(self, username):
        return True

    def public_key_auth_supported(self):
        return False

    def password_auth_supported(self):
        return self.mode in ("password", "both")

    def validate_password(self, username, password):
        return username == self.user and password == self.password

    def kbdint_auth_supported(self):
        return self.mode in ("kbdint", "both")

    def get_kbdint_challenge(self, username, lang, submethods):
        return "", "", "", [("Password: ", False)]

    def validate_kbdint_response(self, username, responses):
        return username == self.user and list(responses) == [self.password]


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--root", required=True)
    parser.add_argument("--user", required=True)
    parser.add_argument("--password", required=True)
    parser.add_argument("--host-key", required=True)
    parser.add_argument("--mode", choices=["password", "kbdint", "both"], default="both")
    parser.add_argument("--check-file", action="store_true")
    parser.add_argument("--no-limits", action="store_true")
    parser.add_argument("--max-read", type=int, default=0)
    args = parser.parse_args()
    if args.check_file:
        enable_check_file()
    if args.no_limits:
        disable_limits()
    ClampedSFTPServer.max_read = args.max_read
    await asyncssh.listen(
        "127.0.0.1",
        args.port,
        server_host_keys=[args.host_key],
        server_factory=lambda: Server(args.user, args.password, args.mode),
        sftp_factory=lambda chan: ClampedSFTPServer(chan, chroot=args.root),
        allow_scp=False,
        login_timeout=60,
    )
    print(f"asyncssh SFTP server listening on 127.0.0.1:{args.port}", flush=True)
    await asyncio.Event().wait()


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        sys.exit(0)
