"""Local TLS and CONNECT fixtures. Never resolve or contact a provider."""

import io
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile
import threading
import time
import unittest
from unittest.mock import Mock, patch

import preflight as probe


def headers(conn):
    data = b""
    while not data.endswith(b"\r\n\r\n"):
        byte = conn.recv(1)
        if not byte or len(data) > 8192:
            raise AssertionError("incomplete headers")
        data += byte
    return data


class Preflight(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cert = Path(temp.name) / "test.crt"
        key = Path(temp.name) / "test.key"
        config = Path(temp.name) / "openssl.cnf"
        config.write_text(
            "[req]\ndistinguished_name=dn\nx509_extensions=ext\n[dn]\n"
            "[ext]\nsubjectAltName=DNS:api.anthropic.com\nbasicConstraints=critical,CA:TRUE\n"
        )
        subprocess.run(
            [
                "openssl",
                "req",
                "-new",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-config",
                str(config),
                "-subj",
                "/CN=fixture",
                "-days",
                "1",
                "-keyout",
                str(key),
                "-out",
                str(cert),
            ],
            capture_output=True,
            check=True,
        )
        cls.ca = cert.read_text()
        cls.server = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        cls.server.load_cert_chain(cert, key)

    def setUp(self):
        self.requests = []
        self.config = dict(proxy=None, ca=self.ca, connect=1, read=1, total=3, attempts=1)

    def listen(self, status=None, bad_cert=False, redirect=False):
        listener = socket.socket()
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(2)
        self.addCleanup(listener.close)
        port = listener.getsockname()[1]
        if status:
            self.config["proxy"] = ["127.0.0.1", port]

        def serve():
            with listener.accept()[0] as conn:
                conn.settimeout(2)
                if status:
                    self.requests.append(headers(conn))
                    if status == "stall":
                        self.assertEqual(conn.recv(1), b"")
                        return
                    conn.sendall(f"HTTP/1.1 {status} reply\r\nX: secret-canary\r\n\r\n".encode())
                    if status != 200:
                        return
                try:
                    with self.server.wrap_socket(conn, server_side=True) as tls:
                        self.requests.append(headers(tls))
                        if redirect:
                            tls.sendall(
                                b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/private\r\n\r\n"
                            )
                        else:
                            tls.sendall(b"HTTP/1.1 401 Unauthorized\r\nX: secret-canary\r\n\r\n")
                except ssl.SSLError:
                    if not bad_cert:
                        raise

        errors = []

        def run():
            try:
                serve()
            except Exception as exc:
                errors.append(exc)

        thread = threading.Thread(target=run)
        thread.start()

        def finish():
            thread.join(3)
            self.assertFalse(thread.is_alive())
            if errors:
                raise errors[0]

        self.addCleanup(finish)
        return port

    def test_gateway_rejects_an_override_of_system_trust(self):
        with patch("socket.getaddrinfo", side_effect=socket.gaierror) as dns:
            report = probe.run(dict(self.config, gateway=True))
        self.assertEqual(report["code"], "PolicyDenied")
        dns.assert_not_called()

    def test_gateway_denies_mixed_answers_before_any_connection(self):
        self.config.update(gateway=True, ca=None)
        for host in [
            "127.0.0.1",
            "0.0.0.0",
            "10.1.2.3",
            "192.168.0.1",
            "172.20.1.2",
            "100.64.0.1",
            "169.254.169.254",
            "192.0.0.8",
            "192.88.99.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
            "2001:db8::1",
        ]:
            with self.subTest(host=host):
                answers = socket.getaddrinfo("1.1.1.1", 443, type=socket.SOCK_STREAM) * 8
                answers += socket.getaddrinfo(host, 443, type=socket.SOCK_STREAM)
                with (
                    patch("socket.getaddrinfo", return_value=answers),
                    patch("socket.socket") as sock,
                ):
                    report = probe.run(self.config)
                self.assertEqual(report["code"], "AddressDenied")
                self.assertEqual(report["failed"], "Dns")
                self.assertNotIn(host, json.dumps(report))
                sock.assert_not_called()

    def test_gateway_pins_the_answer_and_rechecks_on_each_call(self):
        self.config.update(gateway=True, ca=None)
        trust = ssl.create_default_context(cadata=self.ca)
        public = socket.getaddrinfo("1.1.1.1", 443, type=socket.SOCK_STREAM)
        private = socket.getaddrinfo("127.0.0.1", 443, type=socket.SOCK_STREAM)
        connect = socket.socket.connect
        for redirect in (False, True):
            port = self.listen(redirect=redirect)
            destinations = []

            def dial(sock, address):
                destinations.append(address)
                return connect(sock, ("127.0.0.1", port))

            with (
                patch("ssl.create_default_context", return_value=trust),
                patch("socket.getaddrinfo", side_effect=[public, private]) as dns,
                patch("socket.socket.connect", dial),
            ):
                first = probe.run(self.config)
                second = probe.run(self.config)
            self.assertEqual(first["code"], "RedirectDenied" if redirect else "Reachable")
            self.assertEqual(second["code"], "AddressDenied")
            self.assertEqual(dns.call_count, 2)
            self.assertEqual(dns.call_args.args[:2], ("api.anthropic.com.", 443))
            self.assertEqual(destinations, [("1.1.1.1", 443)])
            self.assertEqual(self.requests[-1], probe.GET)
            self.assertNotIn("private", json.dumps(first))

    def test_gateway_refuses_proxy_and_retry_before_dns(self):
        for options in ({"proxy": ["127.0.0.1", 1234]}, {"attempts": 2}):
            with patch("socket.getaddrinfo") as dns:
                report = probe.run(dict(self.config, gateway=True, ca=None, **options))
            self.assertEqual(report["code"], "PolicyDenied")
            dns.assert_not_called()

    def test_direct_ignores_environment_and_does_not_authenticate(self):
        port = self.listen()
        address = socket.getaddrinfo("127.0.0.1", port, type=socket.SOCK_STREAM)
        with (
            patch.dict(os.environ, {"HTTPS_PROXY": "http://user:password@invalid:42"}),
            patch("socket.getaddrinfo", return_value=address) as dns,
        ):
            report = probe.run(self.config)
        self.assertEqual(dns.call_args.args[:2], ("api.anthropic.com", 443))
        self.assertEqual(report["code"], "Reachable")
        self.assertEqual(report["status"], 401)
        self.assertEqual(report["passed"], ["Dns", "Tcp", "Tls", "Endpoint"])
        self.assertEqual(
            self.requests,
            [b"GET /v1/models HTTP/1.1\r\nHost: api.anthropic.com\r\nConnection: close\r\n\r\n"],
        )
        self.assertNotIn("secret", json.dumps(report))

    def test_proxy_resolves_model_and_cannot_inject_headers(self):
        self.listen(200)
        with (
            patch.dict(os.environ, {"NO_PROXY": "*"}),
            patch("socket.getaddrinfo", wraps=socket.getaddrinfo) as dns,
        ):
            report = probe.run(self.config)
        self.assertEqual(dns.call_count, 1)
        self.assertEqual(dns.call_args.args[0], "127.0.0.1")
        self.assertEqual(report["passed"], ["Dns", "Tcp", "Connect", "Tls", "Endpoint"])
        self.assertEqual(
            self.requests[0],
            b"CONNECT api.anthropic.com:443 HTTP/1.1\r\nHost: api.anthropic.com:443\r\n\r\n",
        )
        self.assertNotIn(b"Authorization", b"".join(self.requests))

    def test_timed_out_ipv6_tries_ipv4_on_the_same_hop(self):
        connect = socket.socket.connect
        for proxy in (False, True):
            with self.subTest(proxy=proxy):
                port = self.listen(200 if proxy else None)
                host = "proxy.invalid" if proxy else "api.anthropic.com"
                self.config["proxy"] = [host, port] if proxy else None
                candidates = [
                    (socket.AF_INET6, socket.SOCK_STREAM, 0, "", ("::1", port, 0, 0)),
                    (socket.AF_INET, socket.SOCK_STREAM, 0, "", ("127.0.0.1", port)),
                ]
                failed = []

                def connect_one(conn, address):
                    if conn.family == socket.AF_INET6:
                        failed.append((conn, conn.gettimeout()))
                        raise socket.timeout
                    return connect(conn, address)

                with (
                    patch("socket.getaddrinfo", return_value=candidates) as dns,
                    patch("socket.socket.connect", new=connect_one),
                ):
                    report = probe.run(self.config)
                dns.assert_called_once_with(host, port if proxy else 443, type=socket.SOCK_STREAM)
                self.assertEqual(report["code"], "Reachable")
                self.assertEqual(report["attempt"], 1)
                self.assertEqual("Connect" in report["passed"], proxy)
                self.assertEqual(len(failed), 1)
                self.assertEqual(failed[0][0].fileno(), -1)
                self.assertLessEqual(failed[0][1], self.config["connect"] / 2)

    def test_address_timeouts_share_the_remaining_overall_budget(self):
        self.config.update(total=1, connect=5)
        candidates = [
            (socket.AF_INET, socket.SOCK_STREAM, 0, "", (ip, 443))
            for ip in ("127.0.0.1", "127.0.0.2")
        ]
        now = 10.0
        budgets = []

        def timeout(conn, address):
            nonlocal now
            budgets.append(conn.gettimeout())
            now += budgets[-1]
            raise socket.timeout

        with (
            patch("socket.getaddrinfo", return_value=candidates),
            patch("socket.socket.connect", new=timeout),
            patch("time.monotonic", side_effect=lambda: now),
        ):
            report = probe.run(self.config)
        self.assertEqual(report["code"], "Timeout")
        self.assertEqual(report["failed"], "Tcp")
        self.assertEqual(budgets, [0.5, 0.5])

    def test_proxy_errors_are_terminal_and_redacted(self):
        for status, code in [
            (407, "ProxyAuthRequired"),
            (403, "ProxyRefused"),
            (302, "ProxyRefused"),
        ]:
            self.listen(status)
            self.config["attempts"] = 2
            report = probe.run(self.config)
            self.assertEqual(report["code"], code)
            self.assertEqual(report["attempt"], 1)
            self.assertEqual(report["failed"], "Connect")
            self.assertNotIn("secret", json.dumps(report))

    def test_bad_certificate_stops_before_request(self):
        self.listen(200, bad_cert=True)
        self.config.update(ca=None, attempts=2)
        report = probe.run(self.config)
        self.assertEqual(report["code"], "Certificate")
        self.assertEqual(report["attempt"], 1)
        self.assertEqual(len(self.requests), 1)

    def test_dns_failure_and_refusal_are_distinct(self):
        self.config.update(proxy=["localhost", 3128], attempts=2)
        with patch("socket.getaddrinfo", side_effect=socket.gaierror("secret-canary")) as dns:
            result = probe.run(self.config)
        self.assertEqual(dns.call_count, 2)
        self.assertEqual(result["code"], "DnsFailure")
        self.assertNotIn("secret", json.dumps(result))
        self.config["proxy"] = ["127.0.0.1", 3128]
        with patch("socket.socket.connect", side_effect=ConnectionRefusedError):
            self.assertEqual(probe.run(self.config)["code"], "ProxyRefused")

    def test_absolute_timeout_closes_stalled_connection(self):
        self.listen("stall")
        self.config.update(total=0.2, attempts=2)
        start = time.monotonic()
        report = probe.run(self.config)
        self.assertEqual(report["code"], "Timeout")
        self.assertEqual(report["failed"], "Connect")
        self.assertLess(time.monotonic() - start, 1.5)

    def test_bad_ca_stops_before_dns(self):
        self.config.update(ca="invalid")
        with patch("socket.getaddrinfo") as dns:
            self.assertEqual(probe.run(self.config)["code"], "InvalidCa")
            dns.assert_not_called()

    def test_wrong_hostname_fails_even_with_explicit_trust(self):
        self.listen(200, bad_cert=True)
        with patch.object(probe, "MODEL", "mismatch.invalid"):
            report = probe.run(self.config)
        self.assertEqual(report["code"], "Certificate")
        self.assertEqual(report["failed"], "Tls")
        self.assertEqual(len(self.requests), 1)

    def test_unbounded_or_invalid_responses_never_count_as_reachability(self):
        for reply in (
            b"HTTP/1.1 200 OK\r\nX: " + b"a" * 8192 + b"\r\n\r\n",
            b"HTTP/1.1 2000 bad\r\n\r\n",
            b"malformed\r\n\r\n",
        ):
            with self.subTest(size=len(reply)):
                conn = Mock()
                conn.recv = io.BytesIO(reply).read
                with self.assertRaises(ValueError):
                    probe.exchange(conn, b"test")
