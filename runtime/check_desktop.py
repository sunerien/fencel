"""Run only inside the disposable offline image. Never emit pixels or input."""

import os
import signal
import socket
import struct
import subprocess
import sys
import time
from pathlib import Path

GUEST = "/usr/local/share/fencel/desktop.py"
os.environ.update(DISPLAY=":93", XAUTHORITY="/tmp/fencel-display/xauth")
signal.alarm(35)


def view(size):
    return subprocess.Popen(
        [sys.executable, "-I", "-B", GUEST, size],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )


def xdo(*args):
    return subprocess.check_output(["xdotool", *args], timeout=3, stderr=subprocess.DEVNULL).strip()


def receive(p, count):
    data = p.stdout.read(count)
    if len(data) != count:
        raise AssertionError("unexpected display disconnect")
    return data


def send(p, data):
    p.stdin.write(data)
    p.stdin.flush()


def attach(p, width, height):
    assert receive(p, 12) == b"RFB 003.008\n"
    send(p, b"RFB 003.008\n")
    assert receive(p, 2) == bytes([1, 1])
    send(p, bytes([1]))
    assert receive(p, 4) == bytes(4)
    send(p, bytes([0]))
    header = receive(p, 24)
    assert struct.unpack(">HH", header[:4]) == (width, height)
    size = int.from_bytes(header[20:], "big")
    assert size <= 256
    receive(p, size)
    send(p, bytes(4) + struct.pack(">BBBBHHHBBBxxx", 16, 16, 0, 1, 31, 63, 31, 11, 5, 0))
    send(p, struct.pack(">BxHi", 2, 1, 0))


def frame(p, width, height):
    send(p, struct.pack(">BBHHHH", 3, 0, 0, 0, width, height))
    message, padding, count = struct.unpack(">BBH", receive(p, 4))
    assert message == padding == 0 and 1 <= count <= 256
    area = 0
    change = False
    for _ in range(count):
        x, y, w, h, encoding = struct.unpack(">HHHHi", receive(p, 12))
        area += w * h
        assert (
            encoding == 0
            and w * h
            and x + w <= width
            and y + h <= height
            and area <= width * height
        )
        block = receive(p, 2 * w * h)
        change |= block != block[:2] * (w * h)
    assert change and area == width * height


def window(name):
    for _ in range(40):
        try:
            return xdo("search", "--onlyvisible", "--name", name).splitlines()[0]
        except (IndexError, subprocess.CalledProcessError):
            time.sleep(0.05)
    raise AssertionError("missing desktop window")


def browser_policy():
    # Check the real browser's namespace and filter, independently of the
    # shared image's separate IP/DNS denial matrix.
    pid = next(
        p for p in Path("/proc").glob("[0-9]*") if (p / "comm").read_text().strip() == "dillo"
    )
    status = dict(line.split(":", 1) for line in (pid / "status").read_text().splitlines())
    assert set(status["Uid"].split()) == {"10001"}
    assert int(status["CapEff"], 16) == 0 and int(status["NoNewPrivs"]) == 1
    assert int(status["Seccomp"]) == 2 and int(status["Seccomp_filters"]) >= 2
    assert (pid / "ns/net").samefile("/proc/self/ns/net")
    assert {name for _, name in socket.if_nameindex()} == {"lo"}
    # Dillo's file helper uses TCP on the guest's own IPv4 loopback.
    # Verify each listening socket by inode. Neither X nor RFB may own one.
    for table in ("tcp", "tcp6"):
        for row in (pid / "net" / table).read_text().splitlines()[1:]:
            fields = row.split()
            if fields[3] != "0A":
                continue
            address, port = fields[1].split(":")
            assert address == "0100007F" and 5020 <= int(port, 16) <= 5070
            owners = set()
            for fd in Path("/proc").glob("[0-9]*/fd/*"):
                try:
                    if os.readlink(fd) == f"socket:[{fields[9]}]":
                        owners.add((fd.parent.parent / "comm").read_text().strip())
                except FileNotFoundError:
                    continue
            assert owners and owners <= {"dpid", "file.dpi"}


def stop(p):
    p.stdin.close()
    p.stdout.close()
    assert p.wait(timeout=3) == 0


def check_address_bar(wid):
    # A guest-only web server supplies a controlled local page.
    xdo("windowactivate", "--sync", wid)

    def open_url(url):
        xdo("key", "ctrl+l")
        xdo("type", "--delay", "1", url)
        xdo("key", "Return")

    with socket.socket() as server:
        server.bind(("127.0.0.1", 0))
        server.settimeout(3)
        server.listen()
        open_url(f"http://127.0.0.1:{server.getsockname()[1]}/preview")
        with server.accept()[0] as conn:
            conn.settimeout(2)
            assert conn.recv(1024).startswith(b"GET /preview ")
            conn.sendall(
                b"HTTP/1.0 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Loopback preview</title>OK"
            )
    window("Loopback preview")
    open_url("http://192.0.2.33:8080/")
    time.sleep(0.42)
    assert xdo("getwindowname", wid).endswith(b"Loopback preview")
    assert {name for _, name in socket.if_nameindex()} == {"lo"}


def clipboard(p, width, height):
    # Exercise both policies inside this throwaway guest, even though the
    # controller never emits or negotiates clipboard records.
    for selection in ("clipboard", "primary"):
        flag = ["xclip", "-selection", selection]
        subprocess.run(
            [*flag, "-i"],
            input=b"synthetic-guest-only",
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=True,
            timeout=2,
        )
        # A framebuffer response must be the next record, never ServerCutText.
        frame(p, width, height)
        assert subprocess.check_output([*flag, "-o"], timeout=2) == b"synthetic-guest-only"


def reject_transfer(p):
    foreign = b"synthetic-client-only"
    injection = struct.pack(">BxxxI", 6, len(foreign)) + foreign
    send(p, injection)
    assert p.wait(timeout=3) != 0
    p.stdin.close()
    p.stdout.close()

    # Even an in-guest process bypassing the relay cannot negotiate clipboard
    # transfer with the guest display. This socket never leaves the container.
    from types import SimpleNamespace

    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(3)
        conn.connect("/tmp/fencel-display/rfb")
        with conn.makefile("rb") as reader, conn.makefile("wb") as writer:
            direct = SimpleNamespace(stdin=writer, stdout=reader)
            attach(direct, 1024, 640)
            send(direct, injection)
            clipboard(direct, 1024, 640)
            send(direct, injection)
            frame(direct, 1024, 640)
            for selection in ("clipboard", "primary"):
                assert (
                    subprocess.check_output(["xclip", "-selection", selection, "-o"], timeout=2)
                    == b"synthetic-guest-only"
                )


def check():
    assert os.getuid() == 10001 and not Path("/var/run/docker.sock").exists()
    assert os.statvfs("/").f_flag & os.ST_RDONLY
    subprocess.run(["jwm", "-p", "-f", "/usr/local/share/fencel/jwmrc"], check=True, timeout=3)
    viewer = view("1024x640")
    attach(viewer, 1024, 640)
    browser = window("Fencel workspace")
    terminal = window("^xterm$")
    browser_policy()
    for wid in (terminal, browser):
        xdo("windowactivate", "--sync", wid)
        assert xdo("getactivewindow") == wid
    with view("800x600") as other:
        assert other.wait(timeout=2) != 0
    frame(viewer, 1024, 640)
    clipboard(viewer, 1024, 640)
    reject_transfer(viewer)
    resized = view("800x600")
    attach(resized, 800, 600)
    assert window("Fencel workspace") == browser and window("^xterm$") == terminal
    frame(resized, 800, 600)
    clipboard(resized, 800, 600)
    check_address_bar(browser)
    stop(resized)


check()
print("desktop checks passed")
