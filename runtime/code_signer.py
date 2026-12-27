"""Private host-side Code adapter. The peer never selects a URL or supplies credentials."""

import http.client
import json
import re
import signal
import socket
import sys


def parse(packet):
    obj = json.loads(packet)
    if not isinstance(obj, dict) or set(obj) != {"body", "beta"}:
        raise ValueError
    body, beta = obj["body"], obj["beta"]
    if (
        not isinstance(beta, str)
        or not re.fullmatch("[a-zA-Z0-9,._-]{0,1024}", beta)
        or not isinstance(body, dict)
        or body.get("stream") is not True
        or not body.get("messages")
        or not body.get("model")
    ):
        raise ValueError
    encoded = json.dumps(body, ensure_ascii=False, separators=(",", ":")).encode()
    if len(encoded) > 1024 * 1024:
        raise ValueError
    return encoded, beta


def exchange_code(connector, key, body, beta):
    headers = (
        b"POST /v1/messages?beta=true HTTP/1.1\r\nHost: api.anthropic.com\r\n"
        b"Connection: close\r\nContent-Type: application/json\r\n"
        b"Accept: text/event-stream\r\nanthropic-version: 2023-06-01\r\n"
        b"x-api-key: " + key + b"\r\n"
    )
    if beta:
        headers += b"anthropic-beta: " + beta.encode() + b"\r\n"
    with connector() as tls:
        tls.sendall(headers + f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
        with http.client.HTTPResponse(tls) as response:
            response.begin()
            if response.status != 200:
                return response.status, b""
            if response.headers.get_content_type() != "text/event-stream":
                return 400, b""
            data = response.read(1024 * 1024 + 1)
            if len(data) > 1024 * 1024 or key in data:
                return 400, b""
            # Treat event names as SSE fields. Payload text may quote the protocol.
            stopped = False
            for line in data.splitlines():
                if not line.startswith(b"event:"):
                    continue
                name = line[6:].removeprefix(b" ")
                if name == b"error":
                    return 400, b""
                if name == b"message_stop":
                    stopped = True
            return (200, data) if stopped else (400, b"")


def serve_code(channel, key, connector):
    # A failed request latches the grant closed, including native model fallback.
    failure = None
    for i in range(32):
        packet = channel.readline(2 * 1024 * 1024)
        if not packet or not packet.endswith(b"\n"):
            return
        if i >= 8 and not failure:
            failure = "Session request limit reached"
        if not failure:
            try:
                body, beta = parse(packet)
                signal.alarm(60)
                status, data = exchange_code(connector, key, body, beta)
                if status == 200:
                    text = data.decode()
                else:
                    failure = {
                        401: "401 invalid or expired Code key",
                        403: "403 access forbidden",
                        429: "429 rate limited",
                        0: "network denied or unavailable",
                    }.get(status, "request denied")
            except (OSError, http.client.HTTPException):
                failure = "network denied or unavailable"
            except (TypeError, ValueError, RecursionError):
                failure = "request denied"
            finally:
                signal.alarm(0)
        if failure:
            text = json.dumps(
                dict(
                    type="error",
                    error=dict(
                        type="invalid_request_error",
                        message="Fencel: " + failure + ". Stop and check settings.",
                    ),
                )
            )
        channel.write(
            json.dumps(dict(ok=not failure, data=text), ensure_ascii=False).encode() + b"\n"
        )
        channel.flush()


def sign(connector):
    key = sys.stdin.buffer.read(513)
    if not re.fullmatch(rb"[a-zA-Z0-9._-]{16,512}", key):
        raise ValueError

    def timeout(*_):
        raise TimeoutError

    signal.signal(signal.SIGALRM, timeout)
    with socket.socket(fileno=1) as peer, peer.makefile("rwb") as channel:
        serve_code(channel, key, connector)
