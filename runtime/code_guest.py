"""Single-use loopback adapter inside a network-none, single-session sandbox."""

import http.server
import json
import os
import secrets
import select
import socket
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def spec(home, port, token, language):
    settings = {"disableAllHooks": True}
    if language not in ("Default", "English", "Chinese"):
        raise ValueError
    if language != "Default":
        settings["language"] = language
    return dict(
        argv=[
            "/usr/bin/env",
            "-i",
            "PATH=/usr/local/bin:/usr/bin:/bin",
            "LANG=C.UTF-8",
            "TERM=xterm-256color",
            f"HOME={home}",
            f"CLAUDE_CONFIG_DIR={home}/.claude",
            f"ANTHROPIC_BASE_URL=http://127.0.0.1:{port}",
            f"ANTHROPIC_API_KEY={token}",
            "CLAUDE_CODE_SHELL=/bin/bash",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1",
            "CLAUDE_CODE_MAX_RETRIES=0",
            "/usr/local/bin/claude",
            "--bare",
            "--strict-mcp-config",
            "--setting-sources",
            "user",
            "--permission-mode",
            "default",
            "--settings",
            json.dumps(settings),
        ],
        cwd="/workspace",
        stdin="",
        pty=True,
        rows=24,
        cols=80,
        timeout=600,
    )


def control(session, op, **fields):
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as peer:
        peer.settimeout(2)
        peer.connect("\0fencel.exec.v1")
        pid, uid, _ = struct.unpack(
            "3i", peer.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
        )
        parent = int(Path(f"/proc/{pid}/stat").read_bytes().rsplit(b")", 1)[1].split()[1])
        if parent != 1 or uid != 10001 or os.getppid() != 0:
            raise ValueError
        data = json.dumps(dict(op=op, session=session, **fields)).encode()
        if len(data) > 2048 or peer.send(data) != len(data):
            raise ValueError
        return json.loads(peer.recv(2049))


class Handler(http.server.BaseHTTPRequestHandler):
    timeout = 5

    def log_message(self, *_):
        pass

    def do_POST(self):
        if (
            self.path not in ("/v1/messages", "/v1/messages?beta=true")
            or self.headers.get("x-api-key") != self.server.token
            or self.headers.get("Transfer-Encoding")
            or not 0 < (size := int(self.headers.get("Content-Length", "0"))) <= 1024 * 1024
        ):
            self.send_error(403)
            return
        body = json.loads(self.rfile.read(size))
        if not self.server.active():
            return
        request = dict(body=body, beta=self.headers.get("anthropic-beta", ""))
        # Keep UTF-8 intact. Escaping each code point can exceed the host frame.
        packet = json.dumps(request, ensure_ascii=False, separators=(",", ":")).encode() + b"\n"
        if len(packet) > 2 * 1024 * 1024:
            self.send_error(413)
            return
        sys.stdout.buffer.write(packet)
        sys.stdout.buffer.flush()
        while not select.select([sys.stdin], [], [], 0.25)[0]:
            if not self.server.active():
                raise SystemExit
        row = sys.stdin.buffer.readline(3 * 1024 * 1024)
        if not row:
            raise SystemExit
        result = json.loads(row)
        self.send_response(200 if result["ok"] else 400)
        self.send_header(
            "Content-Type", "text/event-stream" if result["ok"] else "application/json"
        )
        self.end_headers()
        self.wfile.write(result["data"].encode())


class Local(http.server.HTTPServer):
    def handle_error(self, *_):
        pass


def launch(session, language):
    os.umask(0o077)
    root = Path("/run/claude")
    if (
        os.getuid() != 10001
        or os.getgid() != 10001
        or Path.cwd() != Path("/workspace")
        or not os.access("/bin/bash", os.X_OK)
        or not os.access(".", os.W_OK | os.X_OK)
        or root.stat().st_uid != 10001
        or root.stat().st_mode & 0o077
        or {name for _, name in socket.if_nameindex()} != {"lo"}
    ):
        raise ValueError
    with tempfile.TemporaryDirectory(dir=root) as home, Local(("127.0.0.1", 0), Handler) as server:
        server.token = "sk-ant-fencel-" + secrets.token_hex(24)
        server.active = lambda: control(session, "read")["result"]["state"] == "running"
        launch_spec = spec(home, server.server_port, server.token, language)
        args = launch_spec["argv"]
        version = subprocess.check_output(
            args[: args.index("/usr/local/bin/claude") + 1] + ["--version"],
            timeout=4,
            cwd="/",
            stdin=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        if version.strip() != b"2.1.358 (Claude Code)":
            raise ValueError
        supervise(session, launch_spec, server)


def supervise(session, launch_spec, server):
    # The supervisor owns the process group. An adapter disconnect revokes
    # access and cancels the original job without creating another one.
    frame = None
    try:
        frame = control(session, "start", spec=launch_spec)
        print(json.dumps(frame, separators=(",", ":")), flush=True)
        if "error" in frame:
            return
        while server.active():
            ready = select.select([server, sys.stdin], [], [], 0.4)[0]
            if sys.stdin in ready:
                break
            if server in ready:
                server.handle_request()
    finally:
        # A lost reply is ambiguous. An explicit conflict belongs to another job.
        if frame is None or "error" not in frame:
            cancel_if_running(session)


def cancel_if_running(session):
    for _ in range(30):
        current = control(session, "read")
        if current.get("error") == "missing":
            return
        if "result" in current:
            if current["result"]["state"] != "running":
                return
            control(session, "cancel", seq=current["seq"] + 1)
        time.sleep(0.05)


if __name__ == "__main__":
    session_id, preference = sys.stdin.buffer.readline(64).decode("ascii").split()
    launch(int(session_id), preference)
