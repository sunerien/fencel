import hashlib
import io
import json
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import image


class Contracts(unittest.TestCase):
    def test_image_requires_the_complete_denial_matrix(self):
        with patch.object(image, "docker", side_effect=["", "denied dns"]):
            with self.assertRaisesRegex(ValueError, "egress"):
                image.smoke("test", "fixture", False)

    def test_only_native_linux_arm64(self):
        for arch in ["linux/aarch64", "linux/arm64"]:
            image.require_native(arch)
        for arch in ["darwin/arm64", "linux/amd64", "linux/arm"]:
            with self.assertRaisesRegex(ValueError, "linux/arm64"):
                image.require_native(arch)

    def test_corrupt_input_never_becomes_a_build_source(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "tool.apk"
            path.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "checksum"):
                image.verify(path, "0" * 64)

    def test_secret_can_cross_read_boundaries_inside_a_layer(self):
        stream = io.BytesIO(b" " * 65534 + b"synthetic-canary")
        with self.assertRaisesRegex(ValueError, "canary"):
            image.check_stream(stream, b"synthetic-canary")

    def test_failed_build_still_checks_logs_before_showing_errors(self):
        marker = b"synthetic-canary"
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            for detail, error in [
                (marker, "canary detected"),
                (b"registry timeout", "registry timeout"),
            ]:

                def fail(command, **kwargs):
                    kwargs["stdout"].write(detail)
                    return subprocess.CompletedProcess(command, 1)

                with patch.object(image.subprocess, "run", fail):
                    with self.assertRaisesRegex((ValueError, RuntimeError), error) as failure:
                        image.build(path, path, "dev", marker)
                    self.assertNotIn(marker.decode(), str(failure.exception))

    def test_canary_detected_in_deleted_layer(self):
        with tempfile.TemporaryDirectory() as temp:
            archive = Path(temp) / "image.tar"
            with tarfile.open(archive, "w") as tar:
                for name, value in [
                    ("manifest.json", json.dumps([{"Layers": ["old.tar", "new.tar"]}]).encode()),
                    ("old.tar", b"synthetic-canary"),
                    ("new.tar", b"clean"),
                ]:
                    info = tarfile.TarInfo(name)
                    info.size = len(value)
                    tar.addfile(info, io.BytesIO(value))
            with self.assertRaisesRegex(ValueError, "canary"):
                image.check_archive(archive, b"synthetic-canary")

    def test_scan_rejects_unrelated_or_unscanned_images(self):
        for bad in [
            {"Metadata": {"ImageID": "other"}, "Results": [{"Type": "alpine", "Packages": [{}]}]},
            {"Metadata": {"ImageID": "expected"}, "Results": []},
            {"Metadata": {"ImageID": "expected"}, "Results": [{"Type": "alpine", "Packages": []}]},
        ]:
            with self.assertRaises(ValueError):
                image.validate_scan(bad, "expected")

    def test_scan_rejects_high_findings_even_without_a_fix(self):
        bad = {
            "Metadata": {"ImageID": "expected"},
            "Results": [
                {
                    "Type": "alpine",
                    "Packages": [{}],
                    "Vulnerabilities": [{"Severity": "HIGH", "VulnerabilityID": "synthetic"}],
                }
            ],
        }
        with self.assertRaisesRegex(ValueError, "HIGH"):
            image.validate_scan(bad, "expected")

    def test_manifest_is_distinct_from_engine_config_id(self):
        metadata = {
            "containerimage.digest": "config",
            "containerimage.descriptor": {"digest": "manifest"},
        }
        self.assertEqual(image.manifest_digest(metadata, None, "config"), ("manifest", "buildkit"))

    def test_classic_driver_requires_verified_export_manifest(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "saved.tar"
            blob = json.dumps({"config": {"digest": "config"}}).encode()
            digest = hashlib.sha256(blob).hexdigest()
            index = {"manifests": [{"digest": "sha256:" + digest}]}
            with tarfile.open(path, "w") as archive:
                for name, data in [
                    ("index.json", json.dumps(index).encode()),
                    ("blobs/sha256/" + digest, blob),
                ]:
                    info = tarfile.TarInfo(name)
                    info.size = len(data)
                    archive.addfile(info, io.BytesIO(data))
            metadata = {"containerimage.digest": "config"}
            self.assertEqual(
                image.manifest_digest(metadata, path, "config"),
                ("sha256:" + digest, "docker-save"),
            )
            with self.assertRaisesRegex(ValueError, "config"):
                image.manifest_digest(metadata, path, "another")

    def test_defaults(self):
        options = image.options("sample")
        for flag in [
            "--read-only",
            "--network=none",
            "--cap-drop=ALL",
            "--pull=never",
            "--security-opt=no-new-privileges",
        ]:
            self.assertIn(flag, options)
        for path in ["/workspace", "/tmp", "/run/claude"]:
            self.assertTrue(any(path + ":" in arg and "size=" in arg for arg in options))
        self.assertFalse(any(arg.startswith(("-v", "--volume", "--privileged")) for arg in options))


if __name__ == "__main__":
    unittest.main()
