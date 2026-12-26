"""Private CONNECT/TLS fixture. Both roles run inside an internal Docker network."""

import errno
import http.client
import json
import socket
import ssl
import sys
from pathlib import Path


def fixture():
    # No forwarding. Terminate a single allowed synthetic destination here.
    cert, key = json.loads(sys.stdin.readline())
    Path("cert").write_text(cert)
    Path("key").write_text(key)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain("cert", "key")
    with socket.create_server(("0.0.0.0", 8443)) as server:
        server.settimeout(15)
        print("Ready")
        for _ in range(3):
            conn, _ = server.accept()
            with conn:
                conn.settimeout(4)
                with conn.makefile("rb") as stream:
                    method, target, _ = stream.readline(128).split()
                    http.client.parse_headers(stream)
                if method != b"CONNECT" or target != b"model.test:443":
                    conn.sendall(b"HTTP/1.1 403 Forbidden\r\n\r\n")
                    continue
                conn.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
                try:
                    with tls.wrap_socket(conn, server_side=True) as channel:
                        assert channel.recv(128).startswith(b"GET /check ")
                        channel.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                except ssl.SSLError:
                    # One client deliberately rejects our private issuer.
                    continue


def check():
    assert socket.gethostbyname("proxy")
    with socket.socket() as direct:
        direct.settimeout(2)
        assert direct.connect_ex(("192.0.2.1", 443)) == errno.ENETUNREACH
    trusted = ssl.create_default_context(cadata=sys.stdin.read())

    def request(host, context):
        client = http.client.HTTPSConnection("proxy", 8443, timeout=4, context=context)
        client.set_tunnel(host, 443)
        try:
            client.request("GET", "/check")
            assert client.getresponse().read() == b"ok"
        finally:
            client.close()

    try:
        request("denied.test", trusted)
    except OSError as exc:
        assert "403" in str(exc)
    else:
        raise AssertionError("unexpected destination accepted")
    try:
        request("model.test", ssl.create_default_context())
    except ssl.SSLCertVerificationError:
        pass
    else:
        raise AssertionError("untrusted certificate accepted")
    request("model.test", trusted)
    print("Local: DNS, CONNECT and TLS verified. Remote: untested")


if sys.argv[1] == "server":
    fixture()
else:
    check()
