"""Opt-in cgroup and disconnected lease drill using only disposable containers."""

import json
import os
from pathlib import Path
import secrets
import subprocess
import time

ROOT = Path(__file__).parent
IMAGE = json.loads((ROOT / "templates.json").read_text())["localConfigDigests"]["dev"]
LABEL = "dev.fencel.drill=" + secrets.token_hex(12)
CPU_PID_DISK = """
import errno, os, subprocess, time
from pathlib import Path

def throttles():
    fields = dict(line.split() for line in Path('/sys/fs/cgroup/cpu.stat').read_text().splitlines())
    return int(fields['nr_throttled'])

before = throttles()
script = 'import time\\nend=time.monotonic()+2\\nwhile time.monotonic()<end: pass'
children = [subprocess.Popen(['python3','-I','-c',script]) for _ in range(3)]
assert all(p.wait(timeout=6)==0 for p in children)
delta = throttles()-before
assert delta>0
children=[]
try:
    for _ in range(65):
        children.append(subprocess.Popen(['sleep','6']))
except OSError as e:
    assert e.errno==errno.EAGAIN
    assert int(Path('/sys/fs/cgroup/pids.current').read_text()) == 64
else:
    raise AssertionError('missing PID enforcement')
finally:
    for child in children:
        child.terminate()
        child.wait()
try:
    Path('/tmp/full').write_bytes(b'x' * (2*1024*1024))
except OSError as e:
    assert e.errno==errno.ENOSPC
else:
    raise AssertionError('missing tmpfs enforcement')
Path('/tmp/full').unlink()
Path('/tmp/retry').write_text('ok')
print('throttled periods',delta,'PID ceiling 64, tmpfs ENOSPC and retry passed')
"""


def docker(*args, timeout=25, packet=None):
    return subprocess.check_output(
        [
            os.environ["FENCEL_DOCKER_BIN"],
            "--host",
            "unix://" + os.environ["FENCEL_DOCKER_SOCKET"],
            *args,
        ],
        timeout=timeout,
        input=packet,
        text=True,
    ).strip()


def create(script, *args):
    return docker(
        "run",
        "-d",
        "--pull=never",
        "--network=none",
        "--label",
        LABEL,
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--memory=64m",
        "--memory-swap=64m",
        "--cpus=1",
        "--pids-limit=64",
        "--tmpfs",
        "/tmp:rw,size=1m,mode=0700,uid=10001,gid=10001",
        "--log-driver=none",
        IMAGE,
        "python3",
        "-I",
        "-c",
        script,
        *args,
    )


def result(cid, timeout=25):
    docker("wait", cid, timeout=timeout)
    state = json.loads(docker("inspect", "--format", "{{json .State}}", cid))
    return state["ExitCode"], state["OOMKilled"]


def drill():
    task = (ROOT / "execution.py").read_text()
    start = time.monotonic()
    peer = create(task, str(int((time.time() + 900) * 1000)))
    assert docker("exec", peer, "cat", "/sys/fs/cgroup/memory.max") == "67108864"
    print(docker("exec", peer, "python3", "-I", "-c", CPU_PID_DISK))
    assert result(create("raise SystemExit(137)")) == (137, False)
    # Check the hard ceiling inside this exact cgroup before allocating.
    assert result(
        create(
            "assert int(open('/sys/fs/cgroup/memory.max').read())==67108864; bytearray(96*1024*1024)"
        )
    ) == (137, True)
    assert docker("exec", peer, "true") == ""
    print("OOM distinguished from exit 137, peer usable")
    short = create(task, str(int((time.time() + 6) * 1000)))
    time.sleep(0.5)
    request = dict(
        op="start",
        session=1,
        spec=dict(
            argv=["sleep", "30"],
            cwd="/workspace",
            stdin="",
            pty=False,
            rows=24,
            cols=80,
            timeout=60,
        ),
    )
    reply = docker(
        "exec",
        "-i",
        short,
        "python3",
        "-I",
        "-c",
        (ROOT / "execution_client.py").read_text(),
        packet=json.dumps(request),
    )
    assert json.loads(reply)["result"]["state"] == "running"
    assert result(short, timeout=12) == (0, False)
    print("Absolute deadline stopped active compute")
    assert result(peer, timeout=315) == (0, False)
    elapsed = time.monotonic() - start
    assert 300 <= elapsed < 320
    print("Idle stop after", round(elapsed, 1), "seconds")


if __name__ == "__main__":
    try:
        drill()
    finally:

        def owned():
            return docker("ps", "-aq", "--no-trunc", "--filter", "label=" + LABEL).split()

        for cid in owned():
            docker("stop", "--timeout", "2", cid)
            docker("rm", cid)
        assert not owned()
        print("No drill containers remain")
