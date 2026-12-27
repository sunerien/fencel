"""Code launch and signing contracts. Never run a provider CLI or reach the network."""

import io
import json
import os
import signal
import socket
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import code_guest as guest
import code_signer as signer


class Launch(unittest.TestCase):
    def test_fake_cli(self):
        with tempfile.TemporaryDirectory() as root:
            home = Path(root)
            fake = home / "fake"
            fake.write_text(
                "#!/bin/sh\n"
                'test -z "$SSH_AUTH_SOCK$ANTHROPIC_AUTH_TOKEN" || exit 4\n'
                'test "$HOME/.claude" = "$CLAUDE_CONFIG_DIR" || exit 5\n'
                'test "$ANTHROPIC_API_KEY" = temporary || exit 6\n'
                "echo ready\nexec sleep 15\n"
            )
            fake.chmod(0o700)
            with patch.dict(os.environ, SSH_AUTH_SOCK="private", ANTHROPIC_AUTH_TOKEN="private"):
                spec = guest.spec(home, 1234, "temporary", "Chinese")
                self.assertEqual(spec["cwd"], "/workspace")
                self.assertTrue(spec["pty"])
                args = spec["argv"]
                i = args.index("/usr/local/bin/claude")
                self.assertIn("--bare", args)
                self.assertIn("--strict-mcp-config", args)
                self.assertEqual(args[args.index("--permission-mode") + 1], "default")
                self.assertEqual(args[args.index("--setting-sources") + 1], "user")
                self.assertFalse(any("skip-permissions" in arg for arg in args))
                self.assertEqual(
                    json.loads(args[args.index("--settings") + 1])["language"], "Chinese"
                )
                args[i] = str(fake)
                with subprocess.Popen(args, stdout=subprocess.PIPE) as proc:
                    try:
                        self.assertEqual(proc.stdout.readline(), b"ready\n")
                        proc.terminate()
                        self.assertEqual(proc.wait(2), -signal.SIGTERM)
                    finally:
                        if proc.poll() is None:
                            proc.kill()

    def test_large_unicode_post_survives_bridge_framing(self):
        class Server:
            token = "temporary"

            @staticmethod
            def active():
                return True

        for text in ["я" * 380000, "中文🙂" * 100000]:
            request = {
                "messages": [{"role": "user", "content": text}],
                "model": "m",
                "stream": True,
            }
            data = json.dumps(request, ensure_ascii=False).encode()
            handler = guest.Handler.__new__(guest.Handler)
            handler.path = "/v1/messages"
            handler.server = Server()
            handler.headers = {"Content-Length": str(len(data)), "x-api-key": "temporary"}
            handler.rfile = io.BytesIO(data)
            with (
                patch("sys.stdout") as channel,
                patch.object(guest.select, "select", side_effect=EOFError),
            ):
                with self.assertRaises(EOFError):
                    handler.do_POST()
                packet = channel.buffer.write.call_args.args[0]
                self.assertTrue(packet.endswith(b"\n"))
            self.assertLessEqual(len(packet), 2 * 1024 * 1024)
            encoded, _ = signer.parse(packet)
            self.assertEqual(json.loads(encoded), request)

    def test_lost_startup_acknowledgement_cancels_original_job(self):
        running = dict(seq=0, result=dict(state="running"))
        stopped = dict(seq=1, result=dict(state="cancelled"))
        with (
            patch.object(
                guest, "control", side_effect=[running, running, running, stopped]
            ) as control,
            patch("builtins.print", side_effect=BrokenPipeError),
        ):
            with self.assertRaises(BrokenPipeError):
                guest.supervise(12, {}, None)
            control.assert_any_call(12, "cancel", seq=1)
            self.assertEqual(control.call_args_list[-1].args, (12, "read"))

    def test_denied_launch_does_not_cancel_an_existing_job(self):
        with (
            patch.object(guest, "control", return_value={"error": "conflict"}) as control,
            patch("builtins.print"),
        ):
            guest.supervise(12, {}, None)
            control.assert_called_once_with(12, "start", spec={})

    def test_closed_settings(self):
        with self.assertRaises(ValueError):
            guest.spec(Path("/tmp"), 1234, "temporary", {"hooks": {}})


class Signing(unittest.TestCase):
    def test_no_header_or_destination_override(self):
        for packet in [b"{}", b'{"body":{},"beta":"x\\r\\nHost: other"}', b"[]", b"{"]:
            with self.assertRaises(ValueError):
                signer.parse(packet)

    def test_no_second_attempt_after_error(self):
        for status, reason in [
            (401, b"expired"),
            (403, b"forbidden"),
            (302, b"denied"),
            (0, b"network"),
        ]:
            with self.subTest(status=status):
                a, b = socket.socketpair()
                with (
                    a,
                    b,
                    a.makefile("rwb") as channel,
                    patch.object(
                        signer, "exchange_code", return_value=(status, b"private-key")
                    ) as call,
                ):
                    packet = b'{"body":{"messages":[{}],"model":"m","stream":true},"beta":"code-20250101"}\n'
                    b.sendall(packet * 2)
                    b.shutdown(socket.SHUT_WR)
                    signer.serve_code(channel, b"private-key", None)
                    out = b.recv(4096)
                    self.assertIn(reason, out)
                    self.assertNotIn(b"private-key", out)
                    self.assertEqual(call.call_count, 1)

    def test_fixed_post_and_no_redirect_or_credential_echo(self):
        key = b"synthetic-code-secret"
        for status, payload, expected in [
            (200, b"event: message_stop\n\n", 200),
            (
                200,
                b'event: content_block_delta\ndata: {"text":"event: error"}\n\nevent: message_stop\n\n',
                200,
            ),
            (200, b'data: {"text":"event: message_stop"}\n\n', 400),
            (200, b"event:error\r\ndata: {}\r\n\r\nevent: message_stop\r\n\r\n", 400),
            (200, b"event:message_stop\r\n\r\n", 200),
            (200, key + b"\nevent: message_stop\n\n", 400),
            (302, b"other", 302),
            (401, b"private", 401),
            (403, b"private", 403),
        ]:
            client, server = socket.socketpair()
            with client, server:
                server.sendall(
                    f"HTTP/1.1 {status} result\r\nContent-Type: text/event-stream\r\nLocation: https://other.invalid/\r\nContent-Length: {len(payload)}\r\n\r\n".encode()
                    + payload
                )
                server.shutdown(socket.SHUT_WR)
                code, data = signer.exchange_code(lambda: client, key, b"{}", "code-20250101")
                self.assertEqual(code, expected)
                self.assertEqual(data, payload if expected == 200 else b"")
                req = server.recv(4096)
                self.assertTrue(
                    req.startswith(
                        b"POST /v1/messages?beta=true HTTP/1.1\r\nHost: api.anthropic.com\r\n"
                    )
                )
                self.assertIn(b"x-api-key: " + key + b"\r\n", req)
                self.assertNotIn(b"other.invalid", req)

    def test_bounded_approval(self):
        client, server = socket.socketpair()
        packet = b'{"body":{"messages":[{}],"model":"m","stream":true},"beta":"code-20250101"}\n'
        with (
            client,
            server,
            client.makefile("rwb") as channel,
            patch.object(
                signer, "exchange_code", return_value=(200, b"event: message_stop\n\n")
            ) as call,
        ):
            server.sendall(packet * 9)
            server.shutdown(socket.SHUT_WR)
            signer.serve_code(channel, b"private-key", None)
            self.assertEqual(call.call_count, 8)
            self.assertIn(b"limit reached", server.recv(8192))
