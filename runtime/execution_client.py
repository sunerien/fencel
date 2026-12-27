"""One bounded packet between the inherited stdin and the sandbox service."""

import os
import socket
import struct
import sys

with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as peer:
    peer.settimeout(2)
    peer.connect("\0fencel.exec.v1")
    pid, uid, _ = struct.unpack("3i", peer.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
    with open(f"/proc/{pid}/stat", "rb") as stat:
        parent = int(stat.read().rsplit(b")", 1)[1].split()[1])
    if parent != 1 or uid != os.getuid() or os.getppid() != 0:
        raise SystemExit(1)
    data = b'{"op":"resources"}' if sys.argv[1:] == ["resources"] else sys.stdin.buffer.read(2049)
    if not 0 < len(data) <= 2048 or peer.send(data) != len(data):
        raise SystemExit(1)
    reply = peer.recv(2049)
    if not 0 < len(reply) <= 2048:
        raise SystemExit(1)
    sys.stdout.buffer.write(reply)
