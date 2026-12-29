"""Local TLS and CONNECT fixtures. Never resolve or contact a provider."""

import base64
import io
import json
import os
from pathlib import Path
import select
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
            "[ext]\nsubjectAltName=DNS:api.anthropic.com,DNS:packages.example.test,IP:127.0.0.1\nbasicConstraints=critical,CA:TRUE\n"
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

    def listen(self, status=None, bad_cert=False, redirect=False, response=None):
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
                        if response is not None:
                            tls.sendall(response)
                        elif redirect:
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

    def secure_proxy(self, status=200, trusted=True, model_trusted=True):
        """Tunnel a real model TLS stream through a TLS-wrapped loopback proxy."""
        listener = socket.socket()
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(3)
        self.addCleanup(listener.close)
        self.config.update(
            proxy=["127.0.0.1", listener.getsockname()[1]], proxyTls=True, ca=None, proxyKey=True
        )
        self.errors = []

        def model(conn):
            try:
                with conn, self.server.wrap_socket(conn, server_side=True) as tls:
                    self.requests.append(headers(tls))
                    tls.sendall(b"HTTP/1.1 401 Needs authentication\r\nX: private-marker\r\n\r\n")
            except ssl.SSLError as exc:
                if model_trusted:
                    self.errors.append(exc)
            except (OSError, AssertionError) as exc:
                self.errors.append(exc)

        def serve():
            try:
                with listener.accept()[0] as raw:
                    raw.settimeout(3)
                    with self.server.wrap_socket(raw, server_side=True) as outer:
                        self.requests.append(headers(outer))
                        outer.sendall(
                            f"HTTP/1.1 {status} proxy\r\nX: private-marker\r\n\r\n".encode()
                        )
                        if status != 200:
                            return
                        a, b = socket.socketpair()
                        b.settimeout(3)
                        upstream = threading.Thread(target=model, args=(b,))
                        upstream.start()
                        with a:
                            while True:
                                ready = select.select([a, outer], [], [], 3)[0]
                                if not ready:
                                    raise TimeoutError
                                source = ready[0]
                                data = source.recv(16384)
                                if not data:
                                    break
                                (outer if source is a else a).sendall(data)
                        upstream.join(3)
                        self.assertFalse(upstream.is_alive())
            except ssl.SSLError as exc:
                if trusted:
                    self.errors.append(exc)
            except (OSError, AssertionError) as exc:
                self.errors.append(exc)

        thread = threading.Thread(target=serve)
        thread.start()

        def finish():
            thread.join(4)
            self.assertFalse(thread.is_alive())
            if self.errors:
                raise self.errors[0]

        self.addCleanup(finish)

    def authenticated_probe(self, trusted=True, model_trusted=True):
        def trust(allowed):
            return ssl.create_default_context(cadata=self.ca if allowed else None)

        model_context = trust(model_trusted)
        proxy_context = trust(trusted)
        with patch.object(
            ssl, "create_default_context", side_effect=[model_context, proxy_context]
        ):
            report = probe.run(self.config, credential=b"fixture:private-marker")
        public = json.dumps(report)
        self.assertNotIn("private-marker", public)
        self.assertNotIn("Authorization", public)
        self.assertNotIn("127.0.0.1", public)
        self.assertNotIn(base64.b64encode(b"fixture:private-marker").decode(), public)
        return report

    def test_proxy_key_is_only_sent_to_the_verified_tls_proxy(self):
        self.secure_proxy()
        report = self.authenticated_probe()
        self.assertEqual(report["code"], "Reachable")
        self.assertEqual(report["status"], 401)
        self.assertEqual(report["passed"], ["Dns", "Tcp", "ProxyTls", "Connect", "Tls", "Endpoint"])
        token = base64.b64encode(b"fixture:private-marker")
        self.assertEqual(
            self.requests,
            [
                probe.CONNECT[:-2] + b"Proxy-Authorization: Basic " + token + b"\r\n\r\n",
                probe.GET,
            ],
        )

    def test_proxy_key_rejected_without_retry_or_model_request(self):
        self.secure_proxy(407)
        report = self.authenticated_probe()
        self.assertEqual((report["code"], report["failed"]), ("ProxyAuthRequired", "Connect"))
        self.assertEqual(len(self.requests), 1)

    def test_proxy_certificate_checked_before_credentials(self):
        self.secure_proxy(trusted=False)
        report = self.authenticated_probe(trusted=False)
        self.assertEqual((report["code"], report["failed"]), ("Certificate", "ProxyTls"))
        self.assertFalse(self.requests)

    def test_inner_certificate_checked_after_proxy_authentication(self):
        self.secure_proxy(model_trusted=False)
        report = self.authenticated_probe(model_trusted=False)
        self.assertEqual((report["code"], report["failed"]), ("Certificate", "Tls"))
        self.assertEqual(len(self.requests), 1)

    def test_proxy_credentials_fail_closed_before_dns(self):
        self.config.update(proxy=["127.0.0.1", 8456], proxyTls=True, ca=None, proxyKey=True)
        with patch.object(socket, "getaddrinfo", side_effect=AssertionError):
            for changed in [
                {"proxyTls": False},
                {"proxy": None},
                {"remote": True},
                {"gateway": True},
                {"ca": self.ca},
                {"attempts": 2},
                {"proxyKey": False},
            ]:
                report = probe.run({**self.config, **changed}, credential=b"name:private-marker")
                self.assertEqual(report["code"], "PolicyDenied")
            for secret in (None, b":pwd", b"user:", b"user:p\r\n", b"plain", b"a:" + 511 * b"b"):
                report = probe.run(self.config, credential=secret)
                self.assertEqual(report["code"], "MissingCredential")

    def check_gateway(self, report, expected):
        self.assertEqual(report["code"], expected)
        self.assertFalse(set(report) - {"code", "attempt", "passed", "failed", "status"})
        if expected != "Reachable":
            # Keep Linux matrix evidence independent of request and response content.
            print(json.dumps({"event": "gateway-test", "result": expected}))

    def test_gateway_dns_outage_and_recovery_recheck_the_same_rule(self):
        policy = dict(
            self.config,
            gateway=True,
            ca=None,
            origin="packages.example.test",
            request="GET https://packages.example.test:443/package",
        )
        private = socket.getaddrinfo("10.0.0.1", 443, type=socket.SOCK_STREAM)
        with (
            patch("socket.getaddrinfo", side_effect=[socket.gaierror, private]) as dns,
            patch("socket.socket") as sock,
        ):
            for expected in ("DnsFailure", "AddressDenied"):
                payload = bytearray()
                result = probe.run(policy, payload)
                self.check_gateway(result, expected)
                self.assertEqual(payload, b"")
                self.assertNotIn("example", json.dumps(result))
            sock.assert_not_called()
            self.assertEqual(dns.call_count, 2)

        port = self.listen(response=b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
        public = socket.getaddrinfo("1.1.1.1", 443, type=socket.SOCK_STREAM)
        connect = socket.socket.connect
        trust = ssl.create_default_context(cadata=self.ca)
        with (
            patch("ssl.create_default_context", return_value=trust),
            patch("socket.getaddrinfo", return_value=public),
            patch("socket.socket.connect", lambda s, _: connect(s, ("127.0.0.1", port))),
        ):
            self.check_gateway(probe.run(policy, payload), "Reachable")
            self.assertEqual(payload, b"ok")

    def test_gateway_fetch_exact_origin_and_payload_boundary(self):
        config = dict(
            self.config,
            ca=None,
            gateway=True,
            origin="packages.example.test",
            request="GET https://packages.example.test:443/@scope/tool",
        )
        trust = ssl.create_default_context(cadata=self.ca)
        names = []
        self.server.set_servername_callback(lambda _, name, context: names.append(name))
        self.addCleanup(self.server.set_servername_callback, None)
        for response, expected, data in [
            (b"200 OK\r\nContent-Length: 5\r\nX-Key: secret\r\n\r\nhello", "Reachable", b"hello"),
            (
                b"200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
                "Reachable",
                b"abc",
            ),
            (b"302 Found\r\nLocation: https://127.0.0.1/\r\n\r\n", "RedirectDenied", b""),
            (b"200 OK\r\nContent-Length: 99999999\r\n\r\n", "TooLarge", b""),
            (b"200 OK\r\nContent-Length: 12\r\n\r\ncut", "ProtocolFailure", b""),
            (
                b"200 OK\r\nContent-Length: 1\r\nContent-Length: 5\r\n\r\nhello",
                "ProtocolFailure",
                b"",
            ),
            (
                b"200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
                "ProtocolFailure",
                b"",
            ),
            (b"200 OK\r\nContent-Length: -1\r\n\r\ncut", "ProtocolFailure", b""),
            (b"200 OK\r\n\r\ncut", "ProtocolFailure", b""),
        ]:
            port = self.listen(response=b"HTTP/1.1 " + response)
            connect = socket.socket.connect
            public = socket.getaddrinfo("1.1.1.1", 443, type=socket.SOCK_STREAM)
            body = bytearray()
            with (
                patch("ssl.create_default_context", return_value=trust),
                patch("socket.getaddrinfo", return_value=public) as dns,
                patch("socket.socket.connect", lambda s, _: connect(s, ("127.0.0.1", port))),
            ):
                report = probe.run(config, body)
            self.check_gateway(report, expected)
            self.assertEqual(body, data)
            self.assertNotIn("secret", json.dumps(report))
            self.assertNotIn("hello", json.dumps(report))
            self.assertEqual(names[-1], "packages.example.test")
            self.assertEqual(dns.call_args.args[:2], ("packages.example.test.", 443))
            self.assertEqual(dns.call_count, 1)
            self.assertEqual(
                self.requests[-1],
                b"GET /@scope/tool HTTP/1.1\r\nHost: packages.example.test\r\nConnection: close\r\n\r\n",
            )

    def test_gateway_fetch_denies_ambiguous_or_unapproved_requests_before_dns(self):
        for raw in [
            "GET https://fakeorigin.test:443/",
            "GET https://sub.origin.test:443/",
            "GET https://origin.test.local:443/",
            "GET https://origin.test:8443/",
            "GET https://origin.test:443//other.test",
            "GET https://origin.test:443/..",
            "GET https://origin.test:443/\r\nHost: private",
            "GET https://127.0.0.1:443/",
            "CONNECT origin.test:443",
            "GET https://origin.test:443/?secret",
            "",
        ]:
            config = dict(self.config, gateway=True, ca=None, origin="origin.test", request=raw)
            with patch("socket.getaddrinfo", side_effect=socket.gaierror) as dns:
                report = probe.run(config, bytearray())
            self.check_gateway(report, "PolicyDenied")
            dns.assert_not_called()
            self.assertNotIn("secret", json.dumps(report))

    def test_gateway_rejects_an_override_of_system_trust(self):
        with patch("socket.getaddrinfo", side_effect=socket.gaierror) as dns:
            report = probe.run(dict(self.config, gateway=True))
        self.check_gateway(report, "PolicyDenied")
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
            "168.63.129.16",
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
                self.check_gateway(report, "AddressDenied")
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
            self.check_gateway(first, "RedirectDenied" if redirect else "Reachable")
            self.check_gateway(second, "AddressDenied")
            self.assertEqual(dns.call_count, 2)
            self.assertEqual(dns.call_args.args[:2], ("api.anthropic.com.", 443))
            self.assertEqual(destinations, [("1.1.1.1", 443)])
            self.assertEqual(self.requests[-1], probe.GET)
            self.assertNotIn("private", json.dumps(first))

    def test_gateway_refuses_proxy_and_retry_before_dns(self):
        for options in ({"proxy": ["127.0.0.1", 1234]}, {"attempts": 2}):
            with patch("socket.getaddrinfo") as dns:
                report = probe.run(dict(self.config, gateway=True, ca=None, **options))
            self.check_gateway(report, "PolicyDenied")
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
            self.config["timed"] = True
            report = probe.run(self.config)
            self.assertEqual(set(report["durations"]), {"Dns", "Tcp", "Connect"})
            self.assertTrue(
                all(isinstance(ms, int) and ms >= 0 for ms in report["durations"].values())
            )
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

    def test_remote_proxy_cannot_resolve_back_to_loopback(self):
        for addr in ("127.0.0.2", "0.0.0.0", "::", "::ffff:127.0.0.1"):
            config = dict(self.config, remote=True, proxy=["proxy.example", 3128])
            answer = [(socket.AF_INET, socket.SOCK_STREAM, 6, "", (addr, 3128))]
            with (
                patch.object(socket, "getaddrinfo", return_value=answer),
                patch.object(socket, "socket") as connect,
            ):
                self.assertEqual(probe.run(config, bytearray())["code"], "AddressDenied")
                connect.assert_not_called()
