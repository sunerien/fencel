import base64
import errno
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import transfer as t


STAGE = ".fencel-stage-" + "1" * 16 + "-" + "0" * 32


class Transfers(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.repo = self.base / "project"
        self.repo.mkdir()
        self.root = t.open_root(str(self.repo))
        self.addCleanup(os.close, self.root)

    def scan(self, hidden=False):
        return list(t.scan(self.root, hidden))

    def publish(self, rows, confirm=True):
        stream = io.BytesIO()
        for row in rows:
            if not row.get("skip"):
                stream.write(json.dumps(row).encode() + b"\n")
        stream.write(b"{}\n")
        if confirm:
            stream.write(b"commit\n")
        stream.seek(0)
        t.publish(self.root, "result", stream, lambda _: None, stage=STAGE)

    def test_immutable_unicode_snapshot_and_filters(self):
        for path in [
            ".git/config",
            ".env",
            ".env.local",
            "id_rsa",
            ".claude/token",
            ".ssh/config",
            "node_modules/code",
            ".hidden",
            "secrets.pem",
            "nested/.aws/key",
            "cache.bin",
            "source/key",
        ]:
            file = self.repo / path
            file.parent.mkdir(exist_ok=True, parents=True)
            file.write_text("-----BEGIN OPENSSH PRIVATE KEY-----")
        (self.repo / ".hidden").write_text("ok")
        (self.repo / ".fencelignore").write_text("*.bin\n")
        source = self.repo / "source" / "résumé-🐾.html"
        source.write_text("<script>fake()</script>")
        source.chmod(0o755)
        rows = self.scan()
        self.assertTrue(any(row.get("skip") for row in rows))
        self.assertNotIn(
            b"PRIVATE KEY", b"".join(base64.b64decode(r.get("data", "")) for r in rows)
        )
        self.assertTrue(any(r["path"] == ".hidden" and not r.get("skip") for r in self.scan(True)))
        source.write_text("newer")
        self.publish(rows)
        target = self.repo / "result" / "source" / source.name
        self.assertEqual(target.read_text(), "<script>fake()</script>")
        self.assertEqual(target.stat().st_mode & 0o777, 0o700)
        self.assertEqual(source.read_text(), "newer")
        self.assertFalse((self.repo / "result/.hidden").exists())

    def test_keychain_and_model_material_never_enter_transfer_snapshots(self):
        for path in [
            "Keychains/login.keychain-db",
            "copy.keychain",
            "login.keychain-db-wal",
            ".credentials.json",
        ]:
            file = self.repo / path
            file.parent.mkdir(exist_ok=True)
            file.write_bytes(b"synthetic-canary")
        (self.repo / "notes").write_bytes(b"sk-ant-" + b"synthetic-canary-material")
        self.assertTrue(all(row.get("skip") for row in self.scan(True)))
        with self.assertRaises(t.Rejected):
            t.open_root(str(self.repo / "Keychains"))

    def test_model_credential_in_a_filename_never_reaches_the_view(self):
        (self.repo / ("sk-ant-" + "synthetic-canary-credential")).write_text("x")
        with self.assertRaises(t.Rejected):
            self.scan(True)

    def test_links_special_files_permissions(self):
        other = self.base / "outside"
        other.write_text("canary")
        p = self.repo / "file"
        for setup in [lambda: p.symlink_to(other), lambda: os.link(other, p), lambda: os.mkfifo(p)]:
            setup()
            with self.assertRaises(t.Rejected):
                self.scan()
            p.unlink()
        p.write_text("private")
        p.chmod(0)
        with self.assertRaises(t.Rejected) as denied:
            self.scan()
        self.assertEqual(t.failure(denied.exception), "permission")

    def test_missing_and_changing_sources_have_distinct_recovery_from_access_denied(self):
        self.assertEqual(t.failure(FileNotFoundError("private name")), "changed")
        self.assertEqual(t.failure(PermissionError("private name")), "permission")
        path = self.repo / "readme"
        path.write_text("first")
        before = path.stat()
        path.write_text("another")
        with self.assertRaises(t.Rejected) as changed:
            t.contents(self.root, path.name, before)
        self.assertEqual(t.failure(changed.exception), "changed")

    def test_invalid_paths_and_entry_types_never_write(self):
        for path in [
            "..",
            "a/../b",
            "/etc",
            "a//b",
            "a/./b",
            "a\\b",
            "a\x00b",
            "a\nb",
            ".ssh/key",
            "sub/.env",
            "a/",
            "C:/evil",
        ]:
            with self.subTest(path=path), self.assertRaises(t.Rejected):
                self.publish([{"path": path, "data": "eA==", "executable": False}])
        with self.assertRaises(t.Rejected):
            self.publish([{"path": "link", "type": "symlink", "target": "/"}])
        self.assertEqual(list(self.repo.iterdir()), [])

    def test_failed_or_cancelled_export_never_replaces_an_existing_tree(self):
        row = {"path": "artifact", "data": "eA==", "executable": False}
        with self.assertRaises(t.Rejected):
            self.publish([row], False)
        with (
            patch.object(t.os, "write", side_effect=OSError(errno.ENOSPC, "full")),
            self.assertRaises(OSError),
        ):
            self.publish([row])
        self.assertEqual(list(self.repo.iterdir()), [])
        self.publish([row])
        original = self.repo / "result" / "artifact"
        original.write_text("original")
        with self.assertRaises(FileExistsError):
            self.publish([row])
        self.assertEqual(original.read_text(), "original")
        self.assertEqual(list(self.repo.iterdir()), [self.repo / "result"])

    def test_directory_replacement_and_oversized_file(self):
        moved = self.base / "old"
        self.repo.rename(moved)
        self.repo.symlink_to(self.base)
        with self.assertRaises((t.Rejected, OSError)):
            t.open_root(str(self.repo))
        (moved / "large").write_bytes(b"a" * (t.FILE_LIMIT + 1))
        self.assertTrue(self.scan()[0]["skip"])

    def test_staging_names_are_operation_bound_and_never_reused(self):
        for name in ("../escape", self.repo.name, STAGE + "/x", STAGE + "\n"):
            with self.assertRaises(t.Rejected):
                t.publish(self.root, "result", io.BytesIO(), print, stage=name)
        prior = self.repo / STAGE
        prior.mkdir()
        (prior / "keep").write_text("not this operation")
        with self.assertRaises(FileExistsError):
            self.publish([{"path": "artifact", "data": "eA==", "executable": False}])
        self.assertEqual((prior / "keep").read_text(), "not this operation")

    def test_stage_replacement_blocks_publication(self):
        row = {"path": "artifact", "data": "eA==", "executable": False}
        for kind in ["replace", "change"]:
            stream = io.BytesIO(json.dumps(row).encode() + b"\n{}\ncommit\n")

            def tamper(_):
                staging = next(self.repo.glob(".fencel-stage-*"))
                if kind == "replace":
                    (staging / "artifact").unlink()
                    (staging / "artifact").symlink_to(self.base / "outside")
                else:
                    (staging / "artifact").write_bytes(b"y")

            with self.assertRaises(t.Rejected):
                t.publish(self.root, "result", stream, tamper, stage=STAGE)
            self.assertFalse((self.repo / "result").exists())
            for staging in self.repo.glob(".fencel-stage-*"):
                (staging / "artifact").unlink()
                staging.rmdir()

    def test_workspace_quota_and_collisions(self):
        (self.repo / "x").write_text("123")
        (self.repo / "y").write_text("456")
        with patch.object(t, "TOTAL_LIMIT", 5), self.assertRaises(t.Rejected):
            self.scan()
        with patch.object(t, "ENTRY_LIMIT", 1), self.assertRaises(t.Rejected):
            self.scan()
        with self.assertRaises(t.Rejected):
            self.publish(
                [{"path": p, "data": "YQ==", "executable": False} for p in ("Resume", "RESUME")]
            )
        self.assertFalse((self.repo / "result").exists())

    def test_disk_full_before_publish_is_recoverable(self):
        for code in (errno.ENOSPC, errno.EDQUOT):
            self.assertEqual(t.failure(OSError(code, "private path")), "diskFull")
        self.assertEqual(t.failure(OSError(errno.EPERM, "private path")), "permission")
        (self.repo / "prior").write_text("safe")
        rows = self.scan()
        with patch.object(t, "write_entry", side_effect=OSError(errno.ENOSPC, "full")):
            with self.assertRaises(OSError):
                self.publish(rows)
        self.assertEqual(list(self.repo.iterdir()), [self.repo / "prior"])
        self.publish(rows)
        self.assertEqual((self.repo / "result" / "prior").read_text(), "safe")
