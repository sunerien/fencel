"""Run only via Docker exec inside a disposable Fencel Linux sandbox."""

import base64
import json
import os
from pathlib import Path
import signal
import socket
import time
import unittest

ADDRESS = "\0fencel.exec.v1"


def call(session, op="read", **args):
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as conn:
        conn.settimeout(3)
        conn.connect(ADDRESS)
        conn.sendall(json.dumps(dict(session=session, op=op, **args)).encode())
        return json.loads(conn.recv(4096))


def start(session, argv, **opts):
    options = dict(argv=argv, cwd="/workspace", stdin="", pty=False, rows=24, cols=80, timeout=8)
    options.update(opts)
    return call(session, "start", spec=options)


def stream(reply, key="out"):
    return base64.b64decode(reply[key]["data"])


def wait(session, text=None, seconds=5):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        reply = call(session)
        if text is None and reply["result"]["state"] != "running":
            return reply
        if text is not None and text in stream(reply):
            return reply
        time.sleep(0.03)
    raise AssertionError("session did not reach expected state")


def require_guest():
    if os.getppid() != 0 or os.getuid() != 10001 or {n for _, n in socket.if_nameindex()} != {"lo"}:
        raise SystemExit("disposable isolated Docker exec required")


class Execution(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        require_guest()

    def test_disconnected_client_does_not_replay(self):
        spec = dict(
            argv=["sh", "-c", "printf x >> once; sleep 0.2; cat once"],
            cwd="/workspace",
            stdin="",
            pty=False,
            rows=24,
            cols=80,
            timeout=4,
        )
        with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as peer:
            peer.connect(ADDRESS)
            peer.send(json.dumps(dict(op="start", session=13, spec=spec)).encode())
        self.assertEqual(stream(wait(13)), b"x")
        self.assertEqual(call(13, "start", spec=spec)["error"], "conflict")
        self.assertEqual(Path("once").read_bytes(), b"x")

    def test_untrusted_process_cannot_control_sessions(self):
        code = """import socket
s=socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET)
s.settimeout(1)
s.connect('\\0fencel.exec.v1')
try:
    s.send(b'{"op":"read","session":12}')
    assert not s.recv(512)
except (ConnectionResetError,BrokenPipeError):
    pass"""
        self.assertEqual(start(12, ["pwd"], timeout=0)["error"], "denied")
        start(12, ["python3", "-c", code])
        self.assertEqual(wait(12)["result"]["code"], 0)

    def test_argv_stdin_and_status(self):
        args = ["two words", "a'b", '"', ";", "$(touch unexpected)", "中文"]
        code = "import json,sys;print(json.dumps(sys.argv[1:]));print(sys.stdin.read(),file=sys.stderr);sys.exit(19)"
        start(1, ["python3", "-c", code, *args], stdin="closed")
        page = wait(1)
        self.assertEqual(json.loads(stream(page)), args)
        self.assertEqual(stream(page, "err"), b"closed\n")
        self.assertFalse(Path("unexpected").exists())
        self.assertEqual(page["result"]["code"], 19)
        self.assertEqual(start(1, ["touch", "replayed"])["error"], "conflict")
        self.assertFalse(Path("replayed").exists())

    def test_results(self):
        for sid, args, cwd, state in [
            (2, ["true"], "/workspace", "exited"),
            (3, ["missing-executable"], "/workspace", "missing"),
            (4, ["true"], "/workspace/missing", "invalidCwd"),
            (5, ["sh", "-c", "kill -TERM $$"], "/workspace", "signalled"),
        ]:
            start(sid, args, cwd=cwd)
            result = wait(sid)["result"]
            self.assertEqual(result["state"], state)
            self.assertGreaterEqual(result["ended"], result["started"])
        self.assertEqual(call(2)["result"]["code"], 0)
        self.assertEqual(call(5)["result"]["signal"], signal.SIGTERM)
        Path("alias").symlink_to("/tmp")
        start(6, ["true"], cwd="/workspace/alias")
        self.assertEqual(wait(6)["result"]["state"], "invalidCwd")

    def test_detach_resize_interrupt_and_exit(self):
        start(7, ["/bin/sh", "-i"], pty=True)
        call(7, "input", seq=1, text="echo READY\n")
        wait(7, b"READY")
        call(7, "resize", seq=2, rows=33, cols=93)
        call(7, "input", seq=3, text="stty size; printf '中文\\n'; sleep 15\n")
        self.assertIn(b"33 93", stream(wait(7, "中文\r\n".encode())))
        self.assertEqual(call(7, "input", seq=3, text="exit\n")["error"], "conflict")
        call(7, "input", seq=4, text="\x03")
        time.sleep(0.1)
        call(7, "input", seq=5, text="stty -a; exit 7\n")
        page = wait(7)
        self.assertEqual(page["result"]["code"], 7)
        self.assertEqual(stream(page, "err"), b"")
        self.assertIn(b" icanon ", stream(page) + stream(call(7, out=len(stream(page)))))

    def test_high_volume_split_and_stalled_consumer(self):
        n = 3000000
        start(
            8, ["python3", "-c", f"import sys;sys.stdout.write('x'*{n});sys.stderr.write('y'*{n})"]
        )
        time.sleep(0.5)
        page = wait(8)
        for name in ("out", "err"):
            self.assertEqual(page[name]["total"], n)
            self.assertGreater(page[name]["offset"], 0)
            self.assertLessEqual(len(stream(page, name)), 384)
        self.assertEqual(page["result"]["code"], 0)

    def test_timeout_and_cancel_reap_even_reparented_children(self):
        start(9, ["sleep", "12"], timeout=16)
        try:
            for sid, reason in [(10, "cancelled"), (11, "timeout")]:
                code = """import os,time
if not os.fork():
    os.setsid()
    if not os.fork():
        print(os.getpid(),flush=True)
        time.sleep(40)
    os._exit(0)
time.sleep(40)"""
                start(sid, ["python3", "-c", code], timeout=1 if sid == 11 else 8)
                pid = int(stream(wait(sid, b"\n")))
                self.assertTrue(Path(f"/proc/{pid}").exists())
                if sid == 10:
                    call(sid, "cancel", seq=1)
                self.assertEqual(wait(sid)["result"]["state"], reason)
                self.assertFalse(Path(f"/proc/{pid}").exists())
                self.assertEqual(call(9)["result"]["state"], "running")
        finally:
            call(9, "cancel", seq=1)
        self.assertEqual(wait(9)["result"]["state"], "cancelled")


if __name__ == "__main__":
    unittest.main()
