"""Offline assertions run as the image's default user under Tini."""

import errno
import os
from pathlib import Path
import time

assert Path("/proc/1/comm").read_text().strip() == "tini"
assert os.getuid() == os.getgid() == 10001
assert os.getcwd() == "/workspace"
assert os.statvfs("/").f_flag & os.ST_RDONLY
assert not Path("/var/run/docker.sock").exists()
try:
    Path("/etc/forbidden").touch()
except OSError as error:
    assert error.errno in (errno.EROFS, errno.EACCES)
else:
    raise AssertionError("root filesystem writable")
for root in ("/workspace", "/tmp", os.environ["CLAUDE_CONFIG_DIR"]):
    path = Path(root) / "sample"
    path.write_text("offline")
    assert path.read_text() == "offline"

# A short-lived intermediate process leaves an orphan for PID 1.
pid = os.fork()
if pid == 0:
    orphan = os.fork()
    if orphan == 0:
        time.sleep(0.1)
        os._exit(0)
    Path("/tmp/orphan").write_text(str(orphan))
    os._exit(0)
assert os.waitpid(pid, 0)[1] == 0
proc = Path("/proc") / Path("/tmp/orphan").read_text()
for _ in range(100):
    if not proc.exists():
        break
    time.sleep(0.02)
assert not proc.exists(), "PID 1 left a zombie"
