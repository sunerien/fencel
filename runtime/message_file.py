"""A single explicit UTF-8 document in the selected Linux workspace."""

import os
import re
import stat
import sys


def main():
    if os.getuid() != 10001 or os.getcwd() != "/workspace":
        raise SystemExit(1)
    if sys.argv[1:] in (["lifetime"], ["legacy-lifetime"]):
        import signal
        import socket

        signal.alarm(130)
        if {n for _, n in socket.if_nameindex()} != {"lo"}:
            raise SystemExit(1)
        # The controller owns stdin until the response worker exits. The peer's
        # lifetime counts as activity even while the provider sends no bytes.
        with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as peer:
            if sys.argv[1] == "lifetime":
                peer.settimeout(2)
                peer.connect("\0fencel.exec.v1")
                peer.sendall(b'{"op":"stream"}')
                if peer.recv(64) != b'{"active":true}':
                    raise SystemExit(1)
            sys.stdout.buffer.write(b"1")
            sys.stdout.buffer.flush()
            sys.stdin.buffer.read(1)
        return
    name = sys.stdin.buffer.readline(81).rstrip(b"\n")
    if not re.fullmatch(rb"[a-zA-Z0-9][a-zA-Z0-9_-]{0,59}\.(txt|md|rs|py)", name):
        raise SystemExit(1)
    content = sys.stdin.buffer.read(32769)
    if content:
        if len(content) > 32768 or not re.fullmatch(rb"claude-[a-f0-9]{16}\.txt", name):
            raise SystemExit(1)
        with open(
            name, "xb", opener=lambda path, flags: os.open(path, flags | os.O_NOFOLLOW, 0o600)
        ) as f:
            f.write(content)
            f.flush()
            os.fsync(f.fileno())
        return
    fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    info = os.fstat(fd)
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        raise SystemExit(1)
    with os.fdopen(fd, "rb") as f:
        data = f.read(513)
    if not 0 < len(data) <= 512:
        raise SystemExit(1)
    sys.stdout.buffer.write(data)


if __name__ == "__main__":
    main()
