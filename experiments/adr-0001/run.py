"""Opt-in ADR 0001 experiment. Run on a local, disposable Linux Docker target."""

import argparse
import contextlib
import json
import os
import secrets
import select
import stat
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
IMAGE = "python@sha256:2dafa4c95926379dcc636436837cce19e084c7c42cf65f141e011529febca06e"
LABEL = "dev.fencel.adr0001"
ROOT = HERE.parents[1]
BINARY = ROOT / "prototype/target/debug/examples/adr_0001"


def run(*args, **kwargs):
    return subprocess.check_output(args, timeout=30, **kwargs).decode().strip()


@contextlib.contextmanager
def pipe(*command, **kwargs):
    proc = subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0, **kwargs
    )
    try:
        yield proc
        proc.stdin.close()
        assert proc.wait(timeout=5) == 0
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        proc.stdin.close()
        proc.stdout.close()


def receive(proc):
    if not select.select([proc.stdout], [], [], 10)[0]:
        raise TimeoutError("fixture stopped responding")
    line = proc.stdout.readline(256)
    if line and not line.endswith(b"\n"):
        raise ValueError("invalid frame")
    return line.decode("ascii").rstrip("\n")


def send(proc, message):
    proc.stdin.write((message + "\n").encode())


class Runtime:
    def __init__(self, directory):
        endpoint = run("docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}")
        if (
            not endpoint.startswith("unix:///")
            or os.getenv("DOCKER_HOST")
            or os.getenv("DOCKER_CONTEXT")
        ):
            raise RuntimeError(
                "select a local Unix socket context and unset Docker endpoint overrides"
            )
        self.cli = ["docker", "--config", str(directory), "--host", endpoint]
        self.owner = secrets.token_hex(12)
        self.prefix = "fencel-adr-" + self.owner
        self.flags = [
            "--pull=never",
            "--label",
            f"{LABEL}={self.owner}",
            "--user",
            "65534:65534",
            "--cap-drop",
            "ALL",
            "--read-only",
            "--security-opt",
            "no-new-privileges",
            "--cpus",
            "0.5",
            "--pids-limit",
            "32",
            "--memory",
            "128m",
            "--workdir",
            "/workspace",
            "--tmpfs",
            "/workspace:rw,noexec,nosuid,nodev,size=8388608,uid=65534,gid=65534,mode=0700",
        ]

    def docker(self, *args, **kwargs):
        return run(*self.cli, *args, **kwargs)

    def owned(self, kind):
        return self.docker(
            kind,
            "ls",
            *(["-a"] if kind == "container" else []),
            "--filter",
            f"label={LABEL}={self.owner}",
            "-q",
            "--no-trunc",
        ).splitlines()

    def cleanup(self):
        for cid in self.owned("container"):
            self.docker("rm", "-f", cid)
        for nid in self.owned("network"):
            self.docker("network", "rm", nid)
        assert not self.owned("container") and not self.owned("network")
        print("Cleanup verified: zero owned containers or networks")


def transfer(directory, name, data=None):
    # One directory grant and one regular leaf, no recursive copy.
    if not name.isascii() or not name.isprintable() or "/" in name or name in ("", ".", ".."):
        raise ValueError("invalid leaf")
    flags = os.O_RDONLY if data is None else os.O_WRONLY | os.O_CREAT | os.O_EXCL
    descriptor = os.open(name, flags | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600, dir_fd=directory)
    with os.fdopen(descriptor, "rb" if data is None else "wb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size > 4096:
            raise ValueError("invalid fixture")
        if data is None:
            content = stream.read(4097)
            if len(content) > 4096:
                raise ValueError("file grew during read")
            return content.decode().strip()
        stream.write(data.encode())


def network_check(runtime):
    network = runtime.docker(
        "network", "create", "--internal", "--label", f"{LABEL}={runtime.owner}", runtime.prefix
    )
    with tempfile.TemporaryDirectory() as tmp:
        cert, key = Path(tmp) / "cert", Path(tmp) / "key"
        run(
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=model.test",
            "-addext",
            "subjectAltName=DNS:model.test",
            "-keyout",
            key,
            "-out",
            cert,
            stderr=subprocess.DEVNULL,
        )
        script = (HERE / "network.py").read_text()
        base = [*runtime.cli, "run", "--rm", "-i", *runtime.flags, "--network", network]
        guest = [IMAGE, "python", "-I", "-u", "-c", script]
        with pipe(*base, "--network-alias", "proxy", *guest, "server") as server:
            send(server, json.dumps([cert.read_text(), key.read_text()]))
            assert receive(server) == "Ready"
            return run(*base, *guest, "client", input=cert.read_bytes())


def authorize(grant, message):
    sender, _, action = message.partition(" ")
    if not secrets.compare_digest(sender, grant):
        raise PermissionError("untrusted channel")
    if action not in {
        "Create",
        "Reconcile",
        "Import fixture directory",
        "Start terminal",
        "Detach",
        "Attach terminal",
        "Resize",
        "Stress output",
        "Cancel",
        "Export fixture directory",
        "Stop",
        "Check network",
    }:
        raise ValueError("unsupported call")
    return action


def requests(ui):
    # The controller hands a fresh grant only to the spawned view.
    grant = secrets.token_hex(16)
    send(ui, grant)
    while message := receive(ui):
        try:
            action = authorize(grant, message)
        except (PermissionError, ValueError):
            send(ui, "Denied")
            continue
        yield action


def validate_reply(reply):
    if not reply.isascii() or not reply.isprintable() or not reply or len(reply) > 128:
        raise ValueError("unsafe terminal response")


def rejected(error, fn, *args):
    try:
        fn(*args)
    except error:
        return
    raise AssertionError("expected denial")


def negative_cases(folder, source, destination):
    (folder / "link").symlink_to("../outside")
    (folder.parent / "outside").write_text("private")
    rejected(OSError, transfer, source, "link")
    (folder / "oversize").write_bytes(b"x" * 4097)
    rejected(ValueError, transfer, source, "oversize")
    for name in ["../outside", "/remote/file", "ssh://host/file", "file\n.txt"]:
        rejected(ValueError, transfer, source, name)
    rejected(FileExistsError, transfer, destination, "existing", "must not overwrite")
    if os.getuid() == 0:
        raise RuntimeError("run as an ordinary user for permission tests")
    restricted = folder / "restricted"
    restricted.touch(mode=0)
    rejected(PermissionError, transfer, source, restricted.name)
    rejected(ValueError, validate_reply, "\x1b]52;c;fixture\x07")
    rejected(ValueError, validate_reply, "x" * 129)
    rejected(PermissionError, authorize, "current", "stale Create")
    rejected(ValueError, authorize, "current", "current HostShell")
    print("Rejected unsafe paths, permission denial, overwrite, forged source and unknown call")


def walkthrough(runtime, source, destination):
    # The fixed fixture has one owner, target and creation key.
    cid = None
    accepted = []
    canary = secrets.token_hex(16)
    with contextlib.ExitStack() as stack:
        for phase in ("create", "recover"):
            with pipe(BINARY, phase, env={"PATH": "/usr/bin:/bin"}) as ui:
                for action in requests(ui):
                    if action == "Create" and cid is None:
                        cid = runtime.docker(
                            "create",
                            "--name",
                            runtime.prefix,
                            *runtime.flags,
                            "--network",
                            "none",
                            "--tmpfs",
                            "/run/credentials:rw,noexec,nosuid,nodev,size=4096,uid=65534,gid=65534,mode=0700",
                            IMAGE,
                            "sleep",
                            "180",
                        )
                        send(ui, "Allocated")
                        runtime.docker("start", cid)
                        guest = stack.enter_context(
                            pipe(
                                *runtime.cli,
                                "exec",
                                "-i",
                                cid,
                                "python",
                                "-I",
                                "-u",
                                "-c",
                                (HERE / "guest.py").read_text(),
                            )
                        )
                        send(guest, canary)
                        reply = receive(guest)
                        assert canary not in runtime.docker("inspect", cid)
                    elif action in ("Create", "Reconcile"):
                        assert runtime.owned("container") == [cid]
                        assert runtime.docker("inspect", "-f", "{{.State.Running}}", cid) == "true"
                        reply = "Existing operation" if action == "Create" else "Local: running"
                    elif action == "Import fixture directory":
                        send(guest, transfer(source, "input.txt"))
                        reply = receive(guest)
                    elif action == "Detach":
                        reply = "View detached"
                    elif action == "Export fixture directory":
                        result = receive(guest)
                        assert result == "fixture edited"
                        transfer(destination, "result.txt", result)
                        assert transfer(destination, "result.txt") == result
                        assert transfer(source, "input.txt") == "fixture"
                        assert transfer(destination, "existing") == "original"
                        reply = "Export verified"
                    elif action == "Check network":
                        reply = network_check(runtime)
                    elif action == "Stop":
                        runtime.docker("stop", "-t", "1", cid)
                        assert runtime.docker("inspect", "-f", "{{.State.Running}}", cid) == "false"
                        reply = "Local: stopped"
                    else:
                        send(guest, action)
                        reply = receive(guest)
                    validate_reply(reply)
                    assert canary not in reply
                    accepted.append(action)
                    send(ui, reply)
                    print(action, "->", reply)
    assert accepted.count("Create") == 3 and accepted.count("Stop") == 1


def main():
    if not __debug__:
        raise RuntimeError("assertions must be enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--docker", action="store_true", help="also run the live local Docker probe"
    )
    args = parser.parse_args()
    for script in HERE.glob("*.py"):
        compile(script.read_bytes(), str(script), "exec")
    with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
        directory = Path(tmp)
        folders = [directory / name for name in ("source", "destination")]
        handles = []
        for folder in folders:
            folder.mkdir()
            fd = os.open(folder, os.O_DIRECTORY | os.O_RDONLY)
            stack.callback(os.close, fd)
            handles.append(fd)
        transfer(handles[0], "input.txt", "fixture")
        transfer(handles[1], "existing", "original")
        negative_cases(folders[0], *handles)
        if not args.docker:
            return
        runtime = Runtime(directory)
        print(
            "Owner:",
            runtime.owner,
            "Engine:",
            runtime.docker("version", "-f", "{{.Server.Version}}"),
        )
        assert runtime.docker("info", "-f", "{{.OSType}}") == "linux"
        runtime.docker("image", "inspect", "-f", "{{.Id}}", IMAGE)
        stack.callback(runtime.cleanup)
        walkthrough(runtime, *handles)


if __name__ == "__main__":
    main()
