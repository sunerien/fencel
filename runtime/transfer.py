"""Fixed, isolated file worker for a selected Mac directory or /workspace.

Only regular-file and directory records cross the process boundary. No archive
extraction, file URL opening, project commands or host mounts are involved.
"""

import base64
import binascii
import ctypes
import errno
import fnmatch
import hashlib
import json
import os
import re
import signal
import stat
import sys
import unicodedata

FILE_LIMIT = 2 * 1024 * 1024
TOTAL_LIMIT = 16 * 1024 * 1024
ENTRY_LIMIT = 2048
DIRECTORY = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
MODEL_KEY = re.compile(rb"sk-ant-[a-zA-Z0-9_.-]{12,}")
PRIVATE = {
    ".git",
    ".ssh",
    ".aws",
    ".config",
    ".kube",
    ".gnupg",
    ".docker",
    ".azure",
    ".claude",
    ".claude.json",
    ".codex",
    ".anthropic",
    ".gemini",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".gitconfig",
    ".git-credentials",
    ".fencel-local",
    ".fencel-alpha",
    ".fencelignore",
    "credentials.json",
    ".credentials.json",
    "keychains",
    "node_modules",
}
KEYS = ("id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", "id_xmss")


class Rejected(ValueError):
    pass


class Changed(Rejected):
    pass


class Unreadable(Rejected):
    pass


def unchanged(ok):
    if not ok:
        raise Changed()


def require(ok):
    if not ok:
        raise Rejected()


def component(name):
    require(isinstance(name, str) and 0 < len(name.encode()) <= 255)
    key = unicodedata.normalize("NFKC", name).casefold()
    # Even the names of skipped files appear in the review.
    require(not MODEL_KEY.search(key.encode()))
    require(key not in ("", ".", "..") and not key.endswith((" ", ".")))
    require(all(c not in "/\\:" and not unicodedata.category(c).startswith("C") for c in key))
    return key


def excluded(key):
    return (
        key in PRIVATE
        or key.startswith((".env", ".fencel-stage-", *KEYS))
        or ".keychain" in key
        or key.endswith((".pem", ".key", ".p12", ".pfx", ".ppk", ".jks"))
    )


def open_root(path):
    require(path.startswith("/") and path != "/")
    fd = os.open("/", DIRECTORY)
    try:
        for name in path.split("/")[1:]:
            require(not excluded(component(name)))
            child = os.open(name, DIRECTORY, dir_fd=fd)
            os.close(fd)
            fd = child
        return fd
    except BaseException:
        os.close(fd)
        raise


def identity(info):
    return info.st_dev, info.st_ino


def stamp(info):
    return (
        identity(info),
        info.st_mode,
        info.st_nlink,
        info.st_size,
        info.st_ctime_ns,
        info.st_mtime_ns,
    )


def child_info(fd, name):
    info = os.stat(name, dir_fd=fd, follow_symlinks=False)
    require(info.st_dev == os.fstat(fd).st_dev)
    require(stat.S_ISDIR(info.st_mode) or (stat.S_ISREG(info.st_mode) and info.st_nlink == 1))
    return info


def contents(fd, name, info):
    if not info.st_mode & 0o444:
        raise Unreadable()
    flags = os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW
    with os.fdopen(os.open(name, flags, dir_fd=fd), "rb") as stream:
        unchanged(stamp(os.fstat(stream.fileno())) == stamp(info))
        data = stream.read(info.st_size + 1)
        unchanged(len(data) == info.st_size and stamp(os.fstat(stream.fileno())) == stamp(info))
    unchanged(stamp(child_info(fd, name)) == stamp(info))
    return data


def private_key(data):
    return (
        b"PRIVATE KEY-----" in data
        or data.startswith(b"PuTTY-User-Key-File-")
        or MODEL_KEY.search(data) is not None
    )


def scan(root, hidden):
    try:
        info = child_info(root, ".fencelignore")
    except FileNotFoundError:
        patterns = []
    else:
        require(stat.S_ISREG(info.st_mode) and info.st_size <= 8192)
        lines = contents(root, ".fencelignore", info).decode().splitlines()
        patterns = [line.strip() for line in lines if line.strip() and not line.startswith("#")]
        require(len(patterns) <= 64 and all(len(p) <= 128 for p in patterns))
    total = 0
    count = 0

    def walk(fd, prefix, depth):
        nonlocal total, count
        require(depth <= 20)
        before = stamp(os.fstat(fd))
        names = []
        with os.scandir(fd) as entries:
            for entry in entries:
                count += 1
                require(count <= ENTRY_LIMIT)
                names.append(entry.name)
        seen = set()
        for name in sorted(names):
            key = component(name)
            require(key not in seen)
            seen.add(key)
            path = prefix + name
            require(len(path.encode()) <= 384)
            info = child_info(fd, name)
            reason = None
            if excluded(key):
                reason = "protected"
            elif key.startswith(".") and not hidden:
                reason = "hidden"
            elif any(
                fnmatch.fnmatchcase(path, p) or fnmatch.fnmatchcase(name, p) for p in patterns
            ):
                reason = "ignored"
            elif stat.S_ISDIR(info.st_mode):
                sub = os.open(name, DIRECTORY, dir_fd=fd)
                try:
                    unchanged(identity(os.fstat(sub)) == identity(info))
                    yield {"path": path, "directory": True}
                    yield from walk(sub, path + "/", depth + 1)
                    unchanged(stamp(child_info(fd, name)) == stamp(info))
                finally:
                    os.close(sub)
            elif info.st_size > FILE_LIMIT:
                reason = "oversized"
            else:
                total += info.st_size
                require(total <= TOTAL_LIMIT)
                data = contents(fd, name, info)
                if private_key(data):
                    reason = "private key"
                else:
                    yield {
                        "path": path,
                        "data": base64.b64encode(data).decode("ascii"),
                        "executable": bool(info.st_mode & 0o111),
                    }
            if reason:
                yield {"path": path, "skip": reason}
        unchanged(before == stamp(os.fstat(fd)))

    yield from walk(root, "", 0)


def rename_new(fd, source, dest):
    # Neither a preflight exists() check nor ordinary rename protects against
    # another writer creating an empty destination just before publication.
    lib = ctypes.CDLL(None, use_errno=True)
    if sys.platform == "darwin":
        rename, exclusive = lib.renameatx_np, 4
    else:
        rename, exclusive = lib.renameat2, 1
    if rename(fd, os.fsencode(source), fd, os.fsencode(dest), exclusive):
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code))


def write_entry(root, row, seen, remaining):
    require(type(row) is dict and isinstance(row.get("path"), str))
    name = row["path"]
    parts = name.split("/")
    require(len(parts) <= 21 and len(name.encode()) <= 384)
    keys = tuple(component(part) for part in parts)
    require(not any(excluded(k) for k in keys) and keys not in seen)
    seen.add(keys)
    fd = os.dup(root)
    try:
        for part in parts[:-1]:
            sub = os.open(part, DIRECTORY, dir_fd=fd)
            os.close(fd)
            fd = sub
        leaf = parts[-1]
        if set(row) == {"path", "directory"} and row["directory"] is True:
            os.mkdir(leaf, 0o700, dir_fd=fd)
            return 0
        require(set(row) == {"path", "data", "executable"} and type(row["executable"]) is bool)
        require(isinstance(row["data"], str))
        try:
            data = base64.b64decode(row["data"], validate=True)
        except (ValueError, binascii.Error):
            raise Rejected() from None
        require(len(data) <= min(remaining, FILE_LIMIT) and not private_key(data))
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
        out = os.open(leaf, flags, 0o700 if row["executable"] else 0o600, dir_fd=fd)
        try:
            buf = memoryview(data)
            while buf:
                n = os.write(out, buf)
                require(n > 0)
                buf = buf[n:]
            os.fsync(out)
            info = child_info(fd, leaf)
            require(identity(info) == identity(os.fstat(out)) and info.st_size == len(data))
        finally:
            os.close(out)
        return len(data)
    finally:
        os.close(fd)


def cleanup(fd):
    for name in os.listdir(fd):
        info = child_info(fd, name)
        if stat.S_ISDIR(info.st_mode):
            sub = os.open(name, DIRECTORY, dir_fd=fd)
            try:
                require(identity(info) == identity(os.fstat(sub)))
                cleanup(sub)
                require(identity(info) == identity(child_info(fd, name)))
            finally:
                os.close(sub)
            os.rmdir(name, dir_fd=fd)
        else:
            os.unlink(name, dir_fd=fd)


def fingerprint(row):
    # Compare names across decomposing and non-decomposing filesystems.
    record = dict(row, path=unicodedata.normalize("NFC", row["path"]))
    return hashlib.sha256(json.dumps(record, sort_keys=True).encode()).digest()


def publish(root, dest, stream, emit, verify=lambda: None, *, stage):
    require(not excluded(component(dest)))
    require(re.fullmatch(r"\.fencel-stage-[0-9a-f]{16}-[0-9a-f]{32}", stage))
    os.mkdir(stage, 0o700, dir_fd=root)
    fd = os.open(stage, DIRECTORY, dir_fd=root)
    original = identity(os.fstat(fd))
    committed = False
    try:
        seen = set()
        approved = set()
        total = 0
        while True:
            line = stream.readline(3 * 1024 * 1024)
            require(line.endswith(b"\n"))
            row = json.loads(line)
            if row == {}:
                break
            require(len(seen) < ENTRY_LIMIT)
            total += write_entry(fd, row, seen, TOTAL_LIMIT - total)
            approved.add(fingerprint(row))
            if len(seen) % 32 == 0:
                emit({"progress": len(seen)})
        require(seen)
        os.fsync(fd)
        emit({"ready": len(seen)})
        require(stream.readline(16) == b"commit\n")
        require({fingerprint(item) for item in scan(fd, True)} == approved)
        verify()
        require(identity(child_info(root, stage)) == original)
        rename_new(root, stage, dest)
        committed = True
        try:
            require(identity(child_info(root, dest)) == original)
            os.fsync(root)
            verify()
        except (OSError, Rejected):
            emit({"error": "unknown"})
            raise
    finally:
        try:
            if not committed and identity(child_info(root, stage)) == original:
                cleanup(fd)
                os.rmdir(stage, dir_fd=root)
        finally:
            os.close(fd)


def emit(message):
    print(json.dumps(message, ensure_ascii=False, separators=(",", ":")), flush=True)


def main():
    mode, path, dev, ino, option, *stage = sys.argv[1:]
    signal.alarm(120)
    root = open_root(path)
    expected = identity(os.fstat(root))

    def verify():
        check = open_root(path)
        try:
            require(identity(os.fstat(check)) == expected)
        finally:
            os.close(check)

    try:
        if dev != "guest":
            require(expected == (int(dev), int(ino)))
        if mode == "scan":
            require(not stage)
            for row in scan(root, option == "hidden"):
                emit(row)
            verify()
        else:
            require(mode == "write" and len(stage) == 1)
            publish(root, option, sys.stdin.buffer, emit, verify, stage=stage[0])
        emit({"done": True})
    finally:
        os.close(root)


def failure(error):
    if isinstance(error, (PermissionError, Unreadable)):
        return "permission"
    if isinstance(error, (FileNotFoundError, Changed)):
        return "changed"
    if isinstance(error, OSError) and error.errno in (errno.ENOSPC, errno.EDQUOT):
        return "diskFull"
    return "rejected"


if __name__ == "__main__":
    try:
        main()
    except FileExistsError:
        emit({"error": "conflict"})
    except (OSError, ValueError, TypeError) as error:
        emit({"error": failure(error)})
