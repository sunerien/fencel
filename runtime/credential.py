"""Single offline credential readiness operation. No output, files or environment injection."""

import resource
import signal
import sys


def abort(*_):
    raise SystemExit(1)


def receive(stream):
    size = int.from_bytes(stream.read(2), "big")
    if not 16 <= size <= 512:
        return False
    key = bytearray(size)
    try:
        if stream.readinto(key) != size or stream.read(1):
            return False
        # Readiness only. A credentialed client requires its own approved entry point.
        return not key.startswith(b"sk-ant-oat") and all(
            48 <= c <= 57 or 65 <= c <= 90 or 97 <= c <= 122 or c in b"-_." for c in key
        )
    finally:
        key[:] = bytes(size)


if __name__ == "__main__":
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGALRM):
        signal.signal(sig, abort)
    signal.alarm(5)
    try:
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        sys.exit(0 if receive(sys.stdin.buffer) else 1)
    except Exception:
        sys.exit(1)
