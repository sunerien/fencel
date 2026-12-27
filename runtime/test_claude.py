"""Synthetic Messages API, no provider access."""

import json
import socket
import ssl
import threading
import unittest
from unittest.mock import patch

import claude
from preflight import public_destination


def event(kind, **fields):
    data = json.dumps(dict(type=kind, **fields), ensure_ascii=False)
    return f"event: {kind}\r\ndata: {data}\r\n\r\n".encode()


START = event("message_start", message={"usage": {"input_tokens": 7, "output_tokens": 1}})
BLOCK = event("content_block_start", index=0, content_block={"type": "text", "text": ""})
END = (
    event("content_block_stop", index=0)
    + event("message_delta", delta={"stop_reason": "end_turn"}, usage={"output_tokens": 9})
    + event("message_stop")
)
KEY = "synthetic-only-key-1234"


def delta(text):
    return event("content_block_delta", index=0, delta={"type": "text_delta", "text": text})


class Messages(unittest.TestCase):
    def run_stream(self, data, status=200, split=False):
        client, server = socket.socketpair()
        client.settimeout(2)
        server.settimeout(2)
        events = []

        def answer():
            with server:
                req = b""
                while b"\r\n\r\n" not in req:
                    req += server.recv(4096)
                header, body = req.split(b"\r\n\r\n", 1)
                size = int(header.split(b"Content-Length: ")[1].split(b"\r")[0])
                while len(body) < size:
                    body += server.recv(4096)
                self.sent = (header, body)
                server.sendall(
                    f"HTTP/1.1 {status} Answer\r\nContent-Type: text/event-stream\r\nrequest-id: req_test\r\n\r\n".encode()
                )
                for b in [bytes([n]) for n in data] if split else [data]:
                    server.sendall(b)

        t = threading.Thread(target=answer)
        t.start()
        with patch.object(claude, "connect", return_value=client) as connect:
            claude.request(KEY, b'{"input":"synthetic"}', events.append, public_destination)
            connect.assert_called_once()
        t.join(3)
        self.assertFalse(t.is_alive())
        self.assertEqual(client.fileno(), -1)
        self.assertEqual(events[0]["request"], "req_test")
        self.assertNotIn(KEY, json.dumps(events))
        return events

    def test_success(self):
        result = self.run_stream(
            START + event("ping") + BLOCK + delta("中文") + delta("two") + END, split=True
        )
        self.assertEqual(result[-1]["state"], "complete")
        self.assertEqual("".join(r.get("text", "") for r in result), "中文two")
        self.assertIn({"input": 7, "output": 1}, result)
        self.assertIn({"output": 9}, result)
        header, body = self.sent
        self.assertIn(b"POST /v1/messages HTTP/1.1", header)
        self.assertIn(b"Host: api.anthropic.com\r\n", header)
        self.assertIn(b"anthropic-version: 2023-06-01\r\n", header)
        self.assertIn(b"x-api-key: " + KEY.encode(), header)
        self.assertEqual(body, b'{"input":"synthetic"}')

    def test_responses(self):
        for status, reason in [
            (401, "authentication"),
            (403, "permission"),
            (404, "model"),
            (429, "rateLimit"),
            (503, "server"),
            (302, "rejected"),
        ]:
            with self.subTest(status=status):
                self.assertEqual(self.run_stream(b"private", status)[-1]["state"], reason)

    def test_incomplete_and_empty(self):
        for body, state in [
            (START + BLOCK + END, "empty"),
            (START + BLOCK + delta("abc") + END.replace(b"end_turn", b"max_tokens"), "tokenLimit"),
            (START + BLOCK + delta("xyz") + END.replace(b"end_turn", b"tool_use"), "unsupported"),
            (START + BLOCK + delta("partial"), "disconnected"),
            (
                START
                + BLOCK
                + delta("partial")
                + event("error", error={"type": "overloaded_error", "message": "hidden"}),
                "server",
            ),
            (START + BLOCK + delta(KEY[:10]) + delta(KEY[10:]) + END, "complete"),
            (START + BLOCK + delta("x" * 33000) + END, "tooLarge"),
            (event("message_stop"), "protocol"),
        ]:
            with self.subTest(state=state):
                events = self.run_stream(body)
                self.assertEqual(events[-1]["state"], state)
                self.assertNotIn("hidden", json.dumps(events))
                self.assertNotIn(KEY, "".join(r.get("text", "") for r in events))
                if state in ("server", "disconnected"):
                    self.assertIn({"text": "partial"}, events)

    def test_network_and_tls(self):
        for err, expected in [
            (ssl.SSLError(), "tls"),
            (socket.gaierror(), "network"),
            (TimeoutError(), "timeout"),
        ]:
            with patch.object(claude, "connect", side_effect=err) as connect:
                events = []
                claude.request(KEY, b"{}", events.append, public_destination)
                self.assertEqual(events, [{"state": expected}])
                connect.assert_called_once()

    def test_absolute_dns_and_mixed_address_denial(self):
        answers = socket.getaddrinfo("1.1.1.1", 443, type=socket.SOCK_STREAM)
        answers += socket.getaddrinfo("127.0.0.1", 443, type=socket.SOCK_STREAM)
        with (
            patch("socket.getaddrinfo", return_value=answers) as dns,
            patch("socket.socket") as sock,
        ):
            with self.assertRaises(OSError):
                claude.connect(public_destination)
            self.assertEqual(dns.call_args.args[0], "api.anthropic.com.")
            sock.assert_not_called()
