"""Private, guest-only X session. The controller owns all grants and RFB requests."""

import ctypes
import errno
import fcntl
import os
import secrets
import select
import socket
import stat
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path

ROOT = Path("/tmp/fencel-display")
DISPLAY = ":93"
ENDPOINT = ROOT / "rfb"
AUTH = ROOT / "xauth"
SHARE = "/usr/local/share/fencel"
SIZES = ("800x600", "1024x640", "1280x800")
SERVER = (
    "/usr/bin/Xvnc",
    DISPLAY,
    "-auth",
    str(AUTH),
    "-noreset",
    "-nolisten",
    "tcp",
    "-geometry",
    "1024x640",
    "-depth",
    "24",
    "-FrameRate=15",
    # The transport exists only inside the offline guest, behind an inherited
    # controller stream. There is no network-facing authentication mode.
    "-rfbport",
    "-1",
    "-rfbunixpath",
    str(ENDPOINT),
    "-rfbunixmode",
    "0600",
    "-SecurityTypes",
    "None",
    "-NeverShared=1",
    "-DisconnectClients=0",
    "-AlwaysShared=0",
    "-noclipboard",
    "-SendCutText=0",
    "-AcceptCutText=0",
    "-MaxCutText=0",
    "-SendPrimary=0",
    "-SetPrimary=0",
    "-AllowOverride=",
    "-AcceptSetDesktopSize=0",
)
QUIET = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}


@contextmanager
def exclusive(path):
    fd = os.open(path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError("invalid view lock")
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(fd)


def restrict_browser():
    """Layer a fail-closed filter on the existing container and browser restrictions."""
    lib = ctypes.CDLL("libseccomp.so.2")
    lib.seccomp_init.restype = ctypes.c_void_p
    lib.seccomp_init.argtypes = [ctypes.c_uint32]
    lib.seccomp_rule_add.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_int, ctypes.c_uint]
    lib.seccomp_load.argtypes = lib.seccomp_release.argtypes = [ctypes.c_void_p]
    lib.seccomp_release.restype = None
    lib.seccomp_syscall_resolve_name.argtypes = [ctypes.c_char_p]
    ctx = lib.seccomp_init(0x7FFF0000)  # SCMP_ACT_ALLOW
    if not ctx:
        raise OSError("cannot initialize filter")
    try:
        for name in (
            b"ptrace",
            b"process_vm_readv",
            b"process_vm_writev",
            b"mount",
            b"umount2",
            b"setns",
            b"unshare",
            b"keyctl",
            b"perf_event_open",
            b"bpf",
            b"userfaultfd",
        ):
            syscall = lib.seccomp_syscall_resolve_name(name)
            if syscall < 0 or lib.seccomp_rule_add(ctx, 0x00050000 | errno.EPERM, syscall, 0):
                raise OSError("cannot configure filter")
        if lib.seccomp_load(ctx):
            raise OSError("cannot load filter")
    finally:
        lib.seccomp_release(ctx)


def browser():
    restrict_browser()
    os.execve(
        "/usr/bin/dillo",
        ["dillo", "-g", "628x420+124+82", "file://" + SHARE + "/start.html"],
        os.environ,
    )


def launch(*argv):
    # Never let X11 programs inherit the display stream, credentials or log descriptors.
    return subprocess.Popen(argv, stdin=subprocess.DEVNULL, start_new_session=True, **QUIET)


def setup(size):
    os.environ.clear()
    os.environ.update(
        DISPLAY=DISPLAY,
        XAUTHORITY=str(AUTH),
        HOME="/tmp/home",
        LANG="C.UTF-8",
        XDG_CACHE_HOME="/tmp/cache",
        PATH="/usr/local/bin:/usr/bin:/bin",
    )
    Path("/tmp/home").mkdir(exist_ok=True)
    sockets = Path("/tmp/.X11-unix")
    sockets.mkdir(exist_ok=True)
    if not stat.S_ISDIR(sockets.lstat().st_mode):
        raise ValueError("invalid X directory")
    resize = ["/usr/bin/xrandr", "-s", size]
    check = {"timeout": 2, "stdin": subprocess.DEVNULL, **QUIET}
    if (
        ENDPOINT.is_socket()
        and subprocess.run(["/usr/bin/xrandr", "--current"], check=False, **check).returncode == 0
    ):
        subprocess.run(resize, check=True, **check)
        return
    # Only the dedicated X session is started here. Existing terminal and
    # model sessions are owned by the sandbox supervisor and never restarted.
    if ENDPOINT.is_socket():
        ENDPOINT.unlink()
    AUTH.unlink(missing_ok=True)
    subprocess.run(
        ["/usr/bin/xauth", "-f", str(AUTH)],
        input=f"add {DISPLAY} . {secrets.token_hex(16)}\n".encode("ascii"),
        check=True,
        timeout=2,
        **QUIET,
    )
    server = launch(*SERVER)
    for _ in range(80):
        if server.poll() is not None:
            raise ValueError("display failed")
        if ENDPOINT.is_socket() and subprocess.run(resize, check=False, **check).returncode == 0:
            break
        time.sleep(0.025)
    else:
        server.terminate()
        raise TimeoutError("display startup")
    launch("/usr/bin/jwm", "-f", SHARE + "/jwmrc")
    time.sleep(0.12)
    launch("/usr/bin/xterm", "-fa", "DejaVu Sans Mono", "-fs", "10", "-geometry", "48x15+26+22")
    launch("/usr/bin/python3", "-I", "-B", __file__, "browser")


def activity():
    # Same authenticated exec boundary as a task. No key, pixel or identifier.
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as peer:
        peer.settimeout(1)
        peer.connect("\0fencel.exec.v1")
        peer.sendall(b'{"op":"desktop-input"}')
        if peer.recv(64) != b'{"active":true}':
            raise ValueError("activity refused")


class Client:
    # Strict mirror of the controller's RFB profile, even across fragmented
    # packets. No clipboard, file, extension or alternate encoding messages.
    HELLO = b"RFB 003.008\n\x01\x00" + bytes.fromhex(
        "0000000010100001001f003f001f0b0500000000 0200000100000000"
    )

    def __init__(self):
        self.hello = self.HELLO
        self.left = 0
        self.input = False
        self.next_touch = 0

    def accept(self, block):
        if self.hello:
            n = min(len(block), len(self.hello))
            if block[:n] != self.hello[:n]:
                raise ValueError("unexpected negotiation")
            self.hello = self.hello[n:]
            block = block[n:]
        while block:
            if not self.left:
                self.left = {3: 10, 4: 8, 5: 6}.get(block[0])
                if not self.left:
                    raise ValueError("unexpected client message")
                self.input = block[0] != 3
            n = min(len(block), self.left)
            self.left -= n
            block = block[n:]
            if self.input and not self.left and time.monotonic() >= self.next_touch:
                activity()
                self.next_touch = time.monotonic() + 1


def relay(stream, source, destination, timeout=5):
    client = Client()
    # One block in flight. A slow or absent peer loses
    # its view, while the desktop continues under the container lifetime.
    peer = stream.fileno()
    for fd in (source, destination, peer):
        os.set_blocking(fd, False)
    while True:
        readable, _, _ = select.select([source, peer], [], [], timeout)
        if not readable:
            raise TimeoutError("display idle")
        for fd in readable:
            block = memoryview(os.read(fd, 65536))
            if not block:
                raise EOFError
            if fd == source:
                client.accept(block)
            out = peer if fd == source else destination
            until = time.monotonic() + timeout
            while block:
                left = until - time.monotonic()
                if left <= 0 or not select.select([], [out], [], left)[1]:
                    raise TimeoutError("display write")
                n = os.write(out, block)
                if not n:
                    raise EOFError
                block = block[n:]


def serve(args):
    if len(args) != 1 or args[0] not in SIZES or os.getuid() != 10001:
        raise ValueError("invalid view")
    os.umask(0o077)
    ROOT.mkdir(mode=0o700, exist_ok=True)
    meta = ROOT.lstat()
    if not stat.S_ISDIR(meta.st_mode) or meta.st_uid != os.getuid() or meta.st_mode & 0o077:
        raise ValueError("invalid display root")
    with exclusive(ROOT / "view.lock"):
        setup(args[0])
        info = ENDPOINT.lstat()
        if not stat.S_ISSOCK(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise ValueError("invalid display endpoint")
        try:
            with socket.socket(socket.AF_UNIX) as stream:
                stream.settimeout(2)
                stream.connect(str(ENDPOINT))
                relay(stream, 0, 1)
        finally:
            # Also release keys and buttons if the controller was killed
            # between a press and a release. Never use the X clipboard.
            subprocess.run(
                [
                    "/usr/bin/xdotool",
                    "mouseup",
                    "1",
                    "mouseup",
                    "2",
                    "mouseup",
                    "3",
                    "keyup",
                    "Shift_L",
                    "Control_L",
                    "Alt_L",
                    "Super_L",
                ],
                timeout=1,
                check=False,
                stdin=subprocess.DEVNULL,
                **QUIET,
            )


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["browser"]:
            browser()
        else:
            serve(sys.argv[1:])
    except EOFError:
        pass
    except (OSError, ValueError, subprocess.SubprocessError):
        sys.exit(1)  # No raw exception, display data or guest-supplied strings.
