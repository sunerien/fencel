"""Run the exact offline receiver in an empty directory with synthetic bytes only."""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

WORKER = Path(__file__).with_name("credential.py")


class CredentialTask(unittest.TestCase):
    def test_worker_requires_a_complete_frame_and_never_persists_input(self):
        value = b"synthetic-canary-credential-01"
        frame = len(value).to_bytes(2, "big") + value
        for data in (frame, b"", frame[:-1], frame + b"x", frame[:-1] + b"\n", b"\xff\xff"):
            with self.subTest(size=len(data)), tempfile.TemporaryDirectory() as root:
                result = subprocess.run(
                    [sys.executable, "-I", "-B", str(WORKER.resolve())],
                    input=data,
                    cwd=root,
                    capture_output=True,
                    timeout=4,
                )
                self.assertEqual(result.returncode == 0, data == frame)
                self.assertEqual((result.stdout, result.stderr), (b"", b""))
                self.assertFalse(list(Path(root).iterdir()))

    def test_interrupt_clears_partial_input_without_a_traceback(self):
        harness = """
import io, os, runpy, signal, sys

class Interrupted(io.BytesIO):
    def readinto(self, buf):
        self.key = buf
        super().readinto(buf)
        os.kill(os.getpid(), signal.SIGINT)

stream = Interrupted(b'\\x00\\x50synthetic-partial-canary')
sys.stdin = io.TextIOWrapper(stream)
try:
    runpy.run_path(sys.argv[1], run_name="__main__")
except SystemExit as result:
    assert result.code == 1 and stream.key == bytes(80)
else:
    raise AssertionError
"""
        with tempfile.TemporaryDirectory() as root:
            result = subprocess.run(
                [sys.executable, "-I", "-B", "-c", harness, str(WORKER.resolve())],
                capture_output=True,
                timeout=4,
                cwd=root,
            )
            self.assertEqual(result.returncode, 0)
            self.assertEqual((result.stdout, result.stderr), (b"", b""))
            self.assertFalse(list(Path(root).iterdir()))
