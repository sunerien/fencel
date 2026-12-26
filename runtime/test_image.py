import io
import json
import tarfile
import tempfile
import unittest
from pathlib import Path

import image


class Contracts(unittest.TestCase):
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
        self.assertEqual(image.manifest_digest(metadata), "manifest")
        with self.assertRaises(ValueError):
            image.manifest_digest({"containerimage.digest": "unknown"})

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
