"""Linux-only sandbox task. One trusted exec peer per request, no workspace state."""

import base64
import ctypes
import errno
import json
import math
import os
import resource
import select
import signal
import socket
import struct
import subprocess
import sys
import termios
import time

ADDRESS = "\0fencel.exec.v1"
LIMIT = 16384
PAGE = 384
MAX_JOBS = 16


TTL = 900
IDLE = 300


class Lease:
    def __init__(self, expires, wall, boot):
        # The immutable container argument survives a controller or engine restart.
        # BOOTTIME includes suspend and caps the remaining budget after a clock rollback.
        self.expires = expires
        self.deadline = boot + min(TTL, max(0, expires - wall))
        self.last_active = boot

    def sample(self, wall, boot, active):
        if active:
            self.last_active = boot
        self.deadline = min(self.deadline, boot + self.expires - wall)
        remaining = self.deadline - boot
        idle = self.last_active + IDLE - boot
        return max(0, math.ceil(remaining)), max(0, math.ceil(idle))


def boot_time():
    return time.clock_gettime(time.CLOCK_BOOTTIME)


def millis():
    return time.time_ns() // 1_000_000


def parent(pid):
    with open(f"/proc/{pid}/stat", "rb") as stat:
        return int(stat.read().rsplit(b")", 1)[1].split()[1])


def reap():
    # This process is the sole waiter for this job's descendants. Zombies hold
    # their PIDs until waitpid. Repeat for orphans adopted after each wait.
    me = os.getpid()
    while True:
        try:
            pid, _ = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            return
        if pid:
            continue
        for entry in os.listdir("/proc"):
            if not entry.isdigit():
                continue
            try:
                if parent(entry) == me:
                    os.kill(int(entry), signal.SIGKILL)
            except (FileNotFoundError, ProcessLookupError):
                pass
        time.sleep(0.005)


def workspace(path):
    if path != "/workspace" and not path.startswith("/workspace/"):
        raise ValueError
    os.chdir("/workspace")
    for part in path.split("/")[2:]:
        if part in ("", ".", ".."):
            raise ValueError
        fd = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            os.fchdir(fd)
        finally:
            os.close(fd)


def terminal():
    import fcntl

    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def execute(spec, control, fds):
    # PR_SET_CHILD_SUBREAPER isolates orphan collection between jobs, even
    # when a descendant starts a new session or leaves the foreground group.
    if ctypes.CDLL(None).prctl(36, 1, 0, 0, 0):
        return "failed", None
    try:
        workspace(spec["cwd"])
    except (ValueError, OSError):
        return "invalidCwd", None
    env = {
        "PATH": "/usr/local/bin:/usr/bin:/bin",
        "HOME": "/tmp/home",
        "LANG": "C.UTF-8",
        "TERM": "dumb",
    }
    try:
        child = subprocess.Popen(
            spec["argv"],
            stdin=fds[0],
            stdout=fds[1],
            stderr=fds[2],
            env=env,
            start_new_session=not spec["pty"],
            preexec_fn=terminal if spec["pty"] else None,
        )
    except FileNotFoundError:
        return "missing", None
    except (OSError, ValueError, subprocess.SubprocessError):
        return "failed", None
    finally:
        for fd in set(fds):
            os.close(fd)
    while child.poll() is None:
        remaining = spec["deadline"] - time.monotonic()
        if remaining <= 0:
            return "timeout", None
        if select.select([control], [], [], min(0.025, remaining))[0]:
            control.recv(16)
            return "cancelled", None
    return ("signalled" if child.returncode < 0 else "exited"), child.returncode


def watch(spec, control, fds):
    # Do not keep another session's pipes open across fork.
    for name in os.listdir("/proc/self/fd"):
        fd = int(name)
        if fd > 2 and fd not in fds and fd != control.fileno():
            try:
                os.close(fd)
            except OSError:
                pass
    try:
        try:
            state, rc = execute(spec, control, fds)
        finally:
            reap()
        control.send(
            json.dumps(
                dict(
                    state=state,
                    code=rc if state == "exited" else None,
                    signal=-rc if state == "signalled" else None,
                )
            ).encode()
        )
    finally:
        os._exit(0)


class Ring:
    def __init__(self, fd):
        self.fd = fd
        self.data = bytearray()
        self.total = 0
        if fd is not None:
            os.set_blocking(fd, False)

    def drain(self):
        if self.fd is None:
            return
        try:
            data = os.read(self.fd, 32768)
        except BlockingIOError:
            return
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            data = b""
        if data:
            self.total += len(data)
            self.data.extend(data)
            del self.data[:-LIMIT]
        else:
            os.close(self.fd)
            self.fd = None

    def page(self, cursor):
        if not 0 <= cursor <= self.total:
            raise ValueError
        first = self.total - len(self.data)
        start = max(0, cursor - first)
        chunk = self.data[start : start + PAGE]
        return dict(offset=first + start, total=self.total, data=base64.b64encode(chunk).decode())


class Job:
    def __init__(self, spec):
        self.result = dict(state="running", started=millis(), ended=None, code=None, signal=None)
        self.pty = spec["pty"]
        self.seq = 0
        self.cancelling = False
        self.pending = spec["stdin"].encode()
        spec["deadline"] = time.monotonic() + spec["timeout"]
        self.control, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        if self.pty:
            out, slave = os.openpty()
            self.stdin = os.dup(out)
            err = None
            fds = [slave] * 3
            termios.tcsetwinsize(slave, (spec["rows"], spec["cols"]))
            self.original = termios.tcgetattr(slave)
        else:
            inp, self.stdin = os.pipe()
            out, stdout = os.pipe()
            err, stderr = os.pipe()
            fds = [inp, stdout, stderr]
        try:
            self.pid = os.fork()
        except OSError:
            for fd in {out, err, self.stdin, *fds} - {None}:
                os.close(fd)
            raise
        if not self.pid:
            try:
                watch(spec, child, fds)
            finally:
                os._exit(1)
        child.close()
        for fd in set(fds):
            os.close(fd)
        os.set_blocking(self.stdin, False)
        self.out = Ring(out)
        self.err = Ring(err)

    def pump(self):
        self.out.drain()
        self.err.drain()
        if self.stdin is not None:
            if self.pending:
                try:
                    self.pending = self.pending[os.write(self.stdin, self.pending) :]
                except BlockingIOError:
                    pass
                except OSError:
                    self.pending = b""
                    os.close(self.stdin)
                    self.stdin = None
            if not self.pty and not self.pending and self.stdin is not None:
                os.close(self.stdin)
                self.stdin = None
        if self.control is not None and select.select([self.control], [], [], 0)[0]:
            message = self.control.recv(256)
            if not message:
                # A missing waiter cannot attest cleanup. End this sandbox.
                raise SystemExit(1)
            os.waitpid(self.pid, 0)
            self.control.close()
            self.control = None
            self.final = json.loads(message)
            if self.stdin is not None:
                if self.pty:
                    try:
                        termios.tcsetattr(self.stdin, termios.TCSANOW, self.original)
                    except OSError:
                        pass
                os.close(self.stdin)
                self.stdin = None
            self.pending = b""
        if self.control is None and self.out.fd is None and self.err.fd is None:
            self.result.update(self.final, ended=millis())

    def request(self, req):
        op = req["op"]
        if op not in ("read", "start"):
            if self.control is None or self.cancelling or req["seq"] != self.seq + 1:
                return {"error": "conflict"}
            if op == "cancel":
                # EOF signals cancellation without leaving an unread packet if
                # exit wins this race. Keep the return direction open for status.
                self.control.shutdown(socket.SHUT_WR)
                self.cancelling = True
            elif not self.pty or self.stdin is None:
                return {"error": "denied"}
            elif op == "input":
                data = req["text"].encode()
                if not 0 < len(data) <= 800:
                    raise ValueError
                if len(self.pending) + len(data) > 4096:
                    return {"error": "busy"}
                self.pending += data
            elif op == "resize":
                termios.tcsetwinsize(self.stdin, (req["rows"], req["cols"]))
            else:
                raise ValueError
            self.seq += 1
        return dict(
            result=self.result,
            seq=self.seq,
            out=self.out.page(req.get("out", 0)),
            err=self.err.page(req.get("err", 0)),
        )


def dimensions(data):
    if not (4 <= data["rows"] <= 60 and 20 <= data["cols"] <= 180):
        raise ValueError


def dispatch(jobs, req):
    sid = req["session"]
    if not isinstance(sid, int) or not 0 < sid < 2**64:
        raise ValueError
    if req["op"] == "resize":
        dimensions(req)
    if req["op"] == "start":
        spec = req["spec"]
        dimensions(spec)
        argv = spec["argv"]
        if (
            not isinstance(argv, list)
            or not 1 <= len(argv) <= 32
            or not argv[0]
            or any(not isinstance(arg, str) or "\0" in arg for arg in argv)
            or not isinstance(spec["cwd"], str)
            or not isinstance(spec["stdin"], str)
            or not isinstance(spec["pty"], bool)
            or (spec["pty"] and spec["stdin"])
            or not 1 <= spec["timeout"] <= 600
        ):
            raise ValueError
        if sid in jobs:
            return {"error": "conflict"}
        if len(jobs) >= MAX_JOBS or sum(j.result["state"] == "running" for j in jobs.values()) >= 4:
            return {"error": "busy"}
        jobs[sid] = Job(req["spec"])
    if sid not in jobs:
        return {"error": "missing"}
    return jobs[sid].request(req)


def limits():
    def read(name):
        with open("/sys/fs/cgroup/" + name, encoding="ascii") as f:
            return f.read()

    def size(path, available=False):
        info = os.statvfs(path)
        return (info.f_bavail if available else info.f_blocks) * info.f_frsize

    quota, period = map(int, read("cpu.max").split())
    events = dict(line.split() for line in read("memory.events").splitlines())
    return dict(
        cpu_milli=quota * 1000 // period,
        memory=int(read("memory.max")),
        pids=int(read("pids.max")),
        tmp=size("/tmp"),
        claude=size("/run/claude"),
        free=size("/workspace", True),
        oom_kills=int(events["oom_kill"]),
    )


def serve(listener, jobs, streams, lease):
    conn, _ = listener.accept()
    with conn:
        pid, uid, _ = struct.unpack(
            "3i", conn.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
        )
        # Docker exec enters from outside this PID namespace. Commands in it
        # have a visible parent, including after daemonization.
        if pid <= 1 or uid != 10001 or parent(pid) != 0:
            return
        conn.settimeout(0.25)
        data = conn.recv(2049)
        if len(data) > 2048:
            return
        try:
            req = json.loads(data)
            # Recheck after waiting for a packet. A late start must not revive
            # an expired sandbox between the main loop and dispatch.
            active = [sid for sid, j in jobs.items() if j.result["state"] == "running"]
            ttl, idle = lease.sample(time.time(), boot_time(), bool(active or streams))
            if not ttl or not idle:
                return
            if req == {"op": "stream"}:
                if streams:
                    response = {"error": "busy"}
                else:
                    streams.add(conn.dup())
                    response = {"active": True}
            elif req == {"op": "desktop-input"}:
                lease.last_active = boot_time()
                response = {"active": True}
            elif req == {"op": "resources"}:
                response = dict(ttl=ttl, idle=idle, jobs=active, streams=len(streams), **limits())
            else:
                response = dispatch(jobs, req)
                if req.get("op") == "start" and "error" not in response:
                    lease.last_active = boot_time()
        except (ValueError, TypeError, KeyError, OverflowError, AttributeError, RecursionError):
            response = {"error": "denied"}
        except OSError:
            response = {"error": "busy"}
        conn.send(json.dumps(response, separators=(",", ":")).encode())


def main():
    if os.getuid() != 10001 or {n for _, n in socket.if_nameindex()} != {"lo"}:
        raise SystemExit(1)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    signal.signal(signal.SIGALRM, lambda *_: sys.exit(0))
    lease = Lease(int(sys.argv[1]) / 1000, time.time(), boot_time())
    signal.alarm(TTL)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    os.makedirs("/tmp/home", mode=0o700, exist_ok=True)
    jobs = {}
    streams = set()
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as listener:
        listener.bind(ADDRESS)
        listener.listen(4)
        while True:
            active = any(j.result["state"] == "running" for j in jobs.values())
            if min(lease.sample(time.time(), boot_time(), bool(active or streams))) == 0:
                return
            readers = [listener, *streams]
            writers = []
            for job in jobs.values():
                if job.result["state"] != "running":
                    continue
                job.pump()
                readers.extend(fd for fd in (job.control, job.out.fd, job.err.fd) if fd is not None)
                if job.pending:
                    writers.append(job.stdin)
            ready = select.select(readers, writers, [], 0.25)[0]
            for stream in streams.intersection(ready):
                streams.remove(stream)
                stream.close()
            if listener in ready:
                try:
                    serve(listener, jobs, streams, lease)
                except OSError:
                    pass


if __name__ == "__main__":
    main()
