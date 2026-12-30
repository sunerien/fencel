"""Local desktop contract checks that do not need a display or container."""

import socket
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import desktop
import image


class Desktop(unittest.TestCase):
    def test_private_transport_and_no_selection_extensions(self):
        flags = list(desktop.SERVER)
        for pair in [("-rfbport", "-1"), ("-nolisten", "tcp"), ("-rfbunixmode", "0600")]:
            self.assertEqual(flags[flags.index(pair[0]) + 1], pair[1])
        for flag in [
            "-NeverShared=1",
            "-DisconnectClients=0",
            "-noclipboard",
            "-SendCutText=0",
            "-AcceptCutText=0",
            "-AllowOverride=",
            "-SendPrimary=0",
            "-SetPrimary=0",
            "-AcceptSetDesktopSize=0",
        ]:
            self.assertIn(flag, flags)

    def test_invalid_size_or_command_fails_before_process_creation(self):
        with patch.object(subprocess, "Popen", side_effect=AssertionError):
            for args in [
                [],
                ["0x0"],
                ["1920x1080"],
                ["800x600", "unsafe"],
                ["clipboard"],
                ["record"],
                ["800x600; touch /tmp/marker"],
            ]:
                with self.assertRaises(ValueError):
                    desktop.serve(args)

    def test_view_lock_is_exclusive_and_cannot_follow_a_symlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            lock = Path(tmp) / "view"
            with (
                desktop.exclusive(lock),
                self.assertRaises(BlockingIOError),
                desktop.exclusive(lock),
            ):
                self.fail()
            with desktop.exclusive(lock):
                pass
            link = Path(tmp) / "foreign"
            link.symlink_to(lock)
            with self.assertRaises(OSError), desktop.exclusive(link):
                self.fail()

    def test_no_fallback_when_browser_limits_are_unavailable(self):
        with (
            patch.object(desktop, "restrict_browser", side_effect=OSError),
            patch.object(desktop.os, "execve", side_effect=AssertionError),
            self.assertRaises(OSError),
        ):
            desktop.browser()

    def test_closed_or_stalled_view_cannot_keep_the_guest_relay(self):
        reader, writer = socket.socketpair()
        relay, client = socket.socketpair()
        with reader, writer, relay, client:
            with self.assertRaises(TimeoutError):
                desktop.relay(relay, reader.fileno(), reader.fileno(), timeout=0.05)
            writer.close()
            with self.assertRaises(EOFError):
                desktop.relay(relay, reader.fileno(), reader.fileno(), timeout=0.05)

    def test_desktop_inputs_are_separate_from_development_and_assistant(self):
        with tempfile.TemporaryDirectory() as tmp:
            for target in ("dev", "desktop", "assistant"):
                items = image.locked_inputs(Path(tmp), target)
                names = [item[1].name for item in items]
                self.assertEqual(len(names), len(set(names)))
                self.assertEqual("claude.tgz" in names, target == "assistant")
                self.assertEqual(any(n.startswith("tigervnc-") for n in names), target == "desktop")
                self.assertEqual(any(n.startswith("dillo-") for n in names), target == "desktop")
                self.assertTrue(all(len(digest) == 64 for _, _, digest in items))
            with self.assertRaises(ValueError):
                image.locked_inputs(Path(tmp), "unsupported")

    def test_runtime_version_and_architecture_must_match_the_reviewed_components(self):
        with self.assertRaises(ValueError):
            image.desktop_versions([])
        components = [
            {"name": name, "version": pair[0], "license": pair[1], "arch": "aarch64"}
            for name, pair in image.CATALOG["desktop"].items()
        ]
        self.assertEqual(len(image.desktop_versions(components)), len(components))
        for key in ("version", "license", "arch"):
            with self.assertRaises(ValueError):
                image.desktop_versions([dict(components[0], **{key: "unknown"}), *components[1:]])

    def test_only_complete_input_not_frame_polls_can_touch_the_lease(self):
        packet = b"RFB 003.008\n\x01\x00"
        packet += bytes.fromhex("0000000010100001001f003f001f0b05000000000200000100000000")
        poll = bytes.fromhex("03000000000004000280")
        key = bytes.fromhex("0401000000000061")
        pointer = bytes.fromhex("050000300062")
        with patch.object(desktop, "activity") as pulse:
            filt = desktop.Client()
            for byte in packet + poll + poll + key[:-1]:
                filt.accept(bytes([byte]))
            pulse.assert_not_called()
            filt.accept(key[-1:] + poll + pointer)
            pulse.assert_called_once()
            for extra in [b"\x06", b"\xfa", b"\x02", b"\xfb"]:
                filt = desktop.Client()
                with self.assertRaises(ValueError):
                    filt.accept(packet + extra)
            with self.assertRaises(ValueError):
                desktop.Client().accept(packet[:-1] + b"\x04")
