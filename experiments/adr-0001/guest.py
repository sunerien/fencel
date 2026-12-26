"""Fixed workload inside the disposable guest. No shell or model access."""

import errno
import os
import pty
import signal
import socket
import subprocess
import sys
import termios
from pathlib import Path


def check_isolation():
    assert os.getuid() == os.getgid() == 65534
    status = Path("/proc/self/status").read_text().splitlines()
    assert "NoNewPrivs:\t1" in status and "CapEff:\t0000000000000000" in status
    assert not Path("/var/run/docker.sock").exists()
    assert os.statvfs("/").f_flag & os.ST_RDONLY
    for key, expected in (
        ("cpu.max", "50000 100000"),
        ("memory.max", "134217728"),
        ("pids.max", "32"),
    ):
        assert (Path("/sys/fs/cgroup") / key).read_text().strip() == expected
    assert {name for _, name in socket.if_nameindex()} == {"lo"}
    with socket.socket() as probe:
        probe.settimeout(1)
        assert probe.connect_ex(("192.0.2.1", 443)) == errno.ENETUNREACH


def terminal():
    master, slave = pty.openpty()
    termios.tcsetwinsize(slave, (24, 80))
    # Echo a size query through a real PTY and produce a bounded burst on request.
    model = """
import os, sys
assert os.isatty(0) and os.isatty(1)
for line in sys.stdin:
    if line.strip() == "size":
        w, h = os.get_terminal_size()
        print(f"PTY {w}x{h}", flush=True)
    elif line.strip() == "burst":
        os.set_blocking(1, False)
        try:
            for _ in range(1024):
                os.write(1, b"x" * 4096)
        except BlockingIOError:
            os.write(2, b"blocked")
        os.set_blocking(1, True)
        print("END", flush=True)
"""
    child = subprocess.Popen(
        [sys.executable, "-I", "-c", model],
        stdin=slave,
        stdout=slave,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    try:
        for line in sys.stdin:
            action = line.strip()
            if action in ("Start terminal", "Attach terminal", "Resize"):
                if action == "Resize":
                    termios.tcsetwinsize(slave, (36, 100))
                os.write(master, b"size\n")
                with os.fdopen(os.dup(master), "rb", buffering=0) as output:
                    assert output.readline().strip() == b"size"
                    print(output.readline().decode().strip())
            elif action == "Stress output":
                os.write(master, b"burst\n")
                # Hold reads until a non-blocking writer sees the kernel queue fill.
                assert child.stderr.read(7) == b"blocked"
                tail = b""
                while not tail.endswith(b"END\r\n"):
                    tail = (tail + os.read(master, 4096))[-4096:]
                assert len(tail) == 4096 and tail.startswith(b"x")
                print("Backpressure, tail <= 4096")
            elif action == "Cancel":
                os.killpg(child.pid, signal.SIGTERM)
                assert child.wait(timeout=3) == -signal.SIGTERM
                print("Process exited")
                return
            else:
                raise ValueError("unknown terminal action")
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        os.close(master)
        os.close(slave)


check_isolation()
# Ephemeral delivery by stdin, outside image metadata, argv and environment.
secret = Path("/run/credentials/canary")
secret.touch(mode=0o600)
try:
    secret.write_text(sys.stdin.readline().strip())
    assert len(secret.read_text()) == 32 and secret.stat().st_mode & 0o777 == 0o600
    assert secret.read_text() not in os.environ.values()
finally:
    secret.unlink()
assert not secret.exists()
print("Local: running")
assert sys.stdin.readline() == "fixture\n"
Path("result.txt").write_text("fixture edited\n")
print("Imported")
terminal()
print(Path("result.txt").read_text().strip())
