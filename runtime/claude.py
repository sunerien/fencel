"""One approved Anthropic Messages request. No SDK retries, redirects or tool execution."""

import http.client
import json
import re
import signal
import socket
import ssl
import sys

HOST = "api.anthropic.com"
VERSION = "2023-06-01"


def connect(public_destination):
    answers = socket.getaddrinfo(
        HOST + ".", 443, socket.AF_INET, socket.SOCK_STREAM, socket.IPPROTO_TCP
    )
    if not answers or not all(map(public_destination, answers)):
        raise OSError
    context = ssl.create_default_context()
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as raw:
        raw.settimeout(8)
        raw.connect(answers[0][4])
        tls = context.wrap_socket(raw, server_hostname=HOST)
        tls.settimeout(None)
        return tls


class Limit(Exception):
    pass


def frames(response):
    name = ""
    parts = []
    budget = 1024 * 1024
    while budget > 0:
        line = response.readline(65537)
        if not line:
            return
        budget -= len(line)
        if len(line) > 65536 or budget < 0:
            raise Limit
        line = line.decode("utf-8").rstrip("\r\n")
        if not line:
            if parts:
                data = json.loads("\n".join(parts))
                if name and data["type"] != name:
                    raise ValueError
                yield data
            name = ""
            parts = []
        elif line.startswith("event:"):
            name = line[6:].strip()
        elif line.startswith("data:"):
            parts.append(line[5:].lstrip(" "))
    raise Limit


def usage(data, emit):
    counts = {}
    for name in ("input", "output", "cache_creation_input", "cache_read_input"):
        value = data.get(name + "_tokens")
        if value is not None:
            if type(value) is not int or not 0 <= value <= 2**32 - 1:
                raise ValueError
            counts[name] = value
    if counts:
        emit(counts)


def consume(response, emit, key):
    started = False
    block = None
    stop = None
    total = 0
    pending = ""

    def send(text, final=False):
        nonlocal pending, total
        if not isinstance(text, str):
            raise ValueError
        total += len(text.encode())
        if total > 32768:
            raise Limit
        pending = (pending + text).replace(key, "[redacted]")
        # Keep a possible credential prefix out of every incremental record.
        keep = 0
        if not final:
            for n in range(min(len(key) - 1, len(pending)), 0, -1):
                if pending.endswith(key[:n]):
                    keep = n
                    break
        visible = pending[: len(pending) - keep]
        pending = pending[len(visible) :]
        if visible:
            emit({"text": visible})

    for frame in frames(response):
        kind = frame["type"]
        if kind == "error":
            return {
                "authentication_error": "authentication",
                "permission_error": "permission",
                "rate_limit_error": "rateLimit",
                "overloaded_error": "server",
                "api_error": "server",
                "not_found_error": "model",
            }.get(frame["error"]["type"], "rejected")
        if kind == "message_start":
            if started:
                raise ValueError
            started = True
            usage(frame["message"].get("usage", {}), emit)
        elif kind == "content_block_start":
            if not started or block is not None or stop is not None:
                raise ValueError
            block = frame["index"]
            if frame["content_block"]["type"] != "text":
                return "unsupported"
            send(frame["content_block"].get("text", ""))
        elif kind in ("content_block_delta", "content_block_stop"):
            if block is None or frame["index"] != block:
                raise ValueError
            if kind == "content_block_stop":
                block = None
            elif frame["delta"]["type"] == "text_delta":
                send(frame["delta"]["text"])
        elif kind == "message_delta":
            if not started or block is not None:
                raise ValueError
            usage(frame.get("usage", {}), emit)
            stop = frame["delta"].get("stop_reason") or stop
        elif kind == "message_stop":
            if not started or block is not None or not stop:
                raise ValueError
            send("", True)
            if stop == "max_tokens":
                return "tokenLimit"
            if stop not in ("end_turn", "stop_sequence"):
                return "unsupported"
            return "complete" if total else "empty"
        # Skip ping and future event types.
    return "disconnected"


def exchange(tls, key, body, emit):
    headers = (
        f"POST /v1/messages HTTP/1.1\r\nHost: {HOST}\r\n"
        f"x-api-key: {key}\r\nanthropic-version: {VERSION}\r\n"
        "Content-Type: application/json\r\nAccept: text/event-stream\r\n"
        f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n"
    )
    tls.sendall(headers.encode("ascii") + body)
    with http.client.HTTPResponse(tls) as response:
        response.begin()
        request_id = response.getheader("request-id", "")
        if not re.fullmatch("req_[A-Za-z0-9_-]{1,100}", request_id) or key in request_id:
            request_id = ""
        status = response.status
        emit({"request": request_id, "http": status})
        if status != 200:
            return {401: "authentication", 403: "permission", 404: "model", 429: "rateLimit"}.get(
                status, "server" if 500 <= status < 600 else "rejected"
            )
        if response.headers.get_content_type() != "text/event-stream":
            return "protocol"
        return consume(response, emit, key)


def request(key, body, emit, public_destination):
    try:
        with connect(public_destination) as tls:
            state = exchange(tls, key, body, emit)
    except TimeoutError:
        state = "timeout"
    except ssl.SSLError:
        state = "tls"
    except (http.client.IncompleteRead, http.client.RemoteDisconnected, ConnectionResetError):
        state = "disconnected"
    except OSError:
        state = "network"
    except Limit:
        state = "tooLarge"
    except (
        ValueError,
        KeyError,
        AttributeError,
        TypeError,
        RecursionError,
        http.client.HTTPException,
    ):
        state = "protocol"
    emit({"state": state})


def main(public_destination):
    # Private output descriptor, never a diagnostic stream.
    remaining = 192 * 1024

    def emit(item):
        nonlocal remaining
        row = json.dumps(item, ensure_ascii=False, separators=(",", ":")).encode() + b"\n"
        if "state" not in item and len(row) > remaining:
            raise Limit
        remaining -= len(row)
        sys.stdout.buffer.write(row)
        sys.stdout.buffer.flush()

    # Each private pipe carries one compact request. A duplicate writer in a
    # concurrent spawn must not delay dispatch or turn a partial write into a POST.
    key_frame = sys.stdin.buffer.readline(514)
    frame = sys.stdin.buffer.readline(4098)
    if not re.fullmatch(rb"[A-Za-z0-9_.-]{16,512}\n", key_frame):
        return
    if not frame.endswith(b"\n") or not 2 <= len(frame) <= 4097:
        return
    key, body = key_frame[:-1], frame[:-1]
    # An independent upper bound if the supervising controller exits unexpectedly.
    seconds = int(sys.argv[1])
    if not 1 <= seconds <= 120:
        return
    signal.alarm(seconds)
    request(key.decode("ascii"), body, emit, public_destination)
