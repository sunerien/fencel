"""Unprivileged relay. All policy and TLS decisions belong to the Mac controller."""

import select
import signal
import socket
import sys

signal.alarm(40)
mode = sys.argv[1] if len(sys.argv) > 1 else "status"
if mode in ("verify", "fetch"):
    listener = socket.socket(socket.AF_UNIX)
    # Abstract Linux addresses live in this workload's network namespace.
    listener.bind("\0fencel.https.v1")
    listener.listen(1)

if mode == "fetch":
    ready, _, _ = select.select([listener, sys.stdin], [], [], 15)
    if listener not in ready or sys.stdin in ready:
        sys.exit(1)
    client, _ = listener.accept()
    listener.close()
    with client:
        client.settimeout(3)
        packet = bytearray()
        while len(packet) <= 1024:
            part = client.recv(1025 - len(packet))
            if not part:
                break
            packet.extend(part)
        sys.stdout.buffer.write(len(packet).to_bytes(2, "big") + packet)
        sys.stdout.flush()
        # Cancellation or controller loss must never publish a truncated response.
        header = sys.stdin.buffer.read(8)
        if len(header) != 8 or header[3] != 10:
            sys.exit(1)
        size = int.from_bytes(header[4:], "big")
        if size > 1024 * 1024:
            sys.exit(1)
        body = sys.stdin.buffer.read(size)
        if len(body) != size:
            sys.exit(1)
        client.sendall(header[:4] + body)
else:
    print("GET https://api.anthropic.com:443/v1/models", flush=True)
    status = sys.stdin.buffer.readline(5)
    if status != b"000\n" and not (
        len(status) == 4 and status[:3].isdigit() and 100 <= int(status[:3]) < 600
    ):
        sys.exit(1)
