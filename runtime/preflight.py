"""One controller-owned probe. Input is a validated route, never a URL or shell command."""

import base64
import http.client
import ipaddress
import json
import re
import signal
import socket
import ssl
import sys
import time

MODEL = "api.anthropic.com"
CONNECT = b"CONNECT api.anthropic.com:443 HTTP/1.1\r\nHost: api.anthropic.com:443\r\n\r\n"
GET = b"GET /v1/models HTTP/1.1\r\nHost: api.anthropic.com\r\nConnection: close\r\n\r\n"


def exchange(conn, request):
    conn.sendall(request)
    data = bytearray()
    while len(data) < 8192:
        byte = conn.recv(1)
        if not byte:
            break
        data.extend(byte)
        if data.endswith(b"\r\n\r\n"):
            match = re.fullmatch(rb"HTTP/1\.[01] ([1-5]\d\d) [^\r\n]*", data.split(b"\r\n", 1)[0])
            if match:
                return int(match[1])
            break
    raise ValueError


def expire(*_):
    raise TimeoutError


def public_destination(answer):
    family, kind, protocol, _, address = answer
    if family != socket.AF_INET or kind != socket.SOCK_STREAM or protocol != socket.IPPROTO_TCP:
        return False
    ip = ipaddress.IPv4Address(address[0])
    # Older system Python releases classify some special-use ranges as global.
    return (
        address[1] == 443
        and ip.is_global
        and ip != ipaddress.IPv4Address("168.63.129.16")  # Azure platform services
        and not ip.is_multicast
        and not ip.is_reserved
        and ip not in ipaddress.IPv4Network("192.0.0.0/24")
        and ip not in ipaddress.IPv4Network("192.88.99.0/24")
    )


MAX_BODY = 1024 * 1024


def fetch_path(host, request):
    # The saved policy supplies the authority. No secondary URL parser,
    # client-controlled headers, CONNECT tunnel, query string or redirect.
    if (
        not 1 <= len(host) <= 128
        or not re.fullmatch(r"(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}", host)
        or host.rsplit(".", 1)[1] in {"localhost", "local", "internal", "arpa", "onion"}
        or host == MODEL
    ):
        return None
    prefix = f"GET https://{host}:443"
    if len(request) > 1024 or not request.startswith(prefix):
        return None
    path = request[len(prefix) :]
    if not re.fullmatch(r"/[a-zA-Z0-9@._/~-]*", path) or "//" in path:
        return None
    if any(part in (".", "..") for part in path.split("/")):
        return None
    return path


def fetch(tls, host, path, report, body):
    tls.sendall(f"GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n".encode("ascii"))
    with http.client.HTTPResponse(tls) as response:
        response.begin()
        report["status"] = response.status
        if 300 <= response.status < 400:
            return "RedirectDenied"
        if response.status < 200 or response.status > 599:
            return "ProtocolFailure"
        # Require unambiguous framing. A close alone cannot prove completeness.
        lengths = response.headers.get_all("Content-Length", [])
        encodings = response.headers.get_all("Transfer-Encoding", [])
        if response.headers.defects or len(encodings) + len(lengths) > 1:
            return "ProtocolFailure"
        if lengths and not re.fullmatch(r"[0-9]+", lengths[0]):
            return "ProtocolFailure"
        if encodings and not response.chunked:
            return "ProtocolFailure"
        length = response.length
        if length is None and not response.chunked:
            return "ProtocolFailure"
        if length is not None and length > MAX_BODY:
            return "TooLarge"
        data = response.read(MAX_BODY + 1)
        if len(data) > MAX_BODY:
            return "TooLarge"
        if length is not None and len(data) != length:
            return "ProtocolFailure"
        body.extend(data)
    return "Reachable"


class Tunnel:
    """Drive the model TLS session over an already verified HTTPS proxy."""

    def __init__(self, outer, context):
        self.outer = outer
        self.incoming = ssl.MemoryBIO()
        self.outgoing = ssl.MemoryBIO()
        self.tls = context.wrap_bio(self.incoming, self.outgoing, server_hostname=MODEL)
        self.drive(self.tls.do_handshake)

    def drive(self, operation, *args):
        while True:
            try:
                result = operation(*args)
            except ssl.SSLWantReadError:
                self.flush()
                data = self.outer.recv(16384)
                if not data:
                    raise ValueError
                self.incoming.write(data)
            else:
                self.flush()
                return result

    def flush(self):
        if self.outgoing.pending:
            self.outer.sendall(self.outgoing.read())

    def sendall(self, data):
        while data:
            sent = self.drive(self.tls.write, data)
            if not sent:
                raise ValueError
            data = data[sent:]

    def recv(self, length):
        return self.drive(self.tls.read, length)

    def settimeout(self, seconds):
        self.outer.settimeout(seconds)


def authenticate_proxy(config, context, conn, begin, report, credential):
    begin("ProxyTls", config["connect"], conn)
    trust = ssl.create_default_context()
    trust.minimum_version = ssl.TLSVersion.TLSv1_2
    with trust.wrap_socket(conn, server_hostname=config["proxy"][0]) as outer:
        passed = report["passed"]
        passed.append("ProxyTls")
        begin("Connect", config["read"], outer)
        request = CONNECT
        if credential:
            # Proxy credentials belong exclusively to the outer CONNECT.
            token = base64.b64encode(credential)
            request = CONNECT[:-2] + b"Proxy-Authorization: Basic " + token + b"\r\n\r\n"
        status = exchange(outer, request)
        if status != 200:
            return "ProxyAuthRequired" if status == 407 else "ProxyRefused"
        passed.append("Connect")
        begin("Tls", config["connect"], outer)
        inner = Tunnel(outer, context)
        passed.append("Tls")
        begin("Endpoint", config["read"], inner)
        report["status"] = exchange(inner, GET)
        passed.append("Endpoint")
        report["failed"] = None
        return "Reachable"


def attempt(config, context, deadline, report, path, body, marks, credential):
    proxy = config["proxy"]
    host = config.get("origin", MODEL)
    target = proxy or (host, 443)
    passed = report["passed"]

    def begin(stage, seconds, conn=None):
        report["failed"] = stage
        now = time.monotonic()
        marks.append((stage, now))
        stage_deadline = min(deadline, now + seconds)
        remaining = stage_deadline - now
        if remaining <= 0:
            raise TimeoutError
        # Bound the entire stage even when response bytes arrive very slowly.
        signal.setitimer(signal.ITIMER_REAL, remaining)
        if conn is not None:
            conn.settimeout(remaining)
        return stage_deadline

    begin("Dns", config["connect"])
    if config.get("gateway"):
        # Use the absolute name once. Check the entire answer before truncating
        # and dial only the numeric addresses in that same answer.
        addresses = socket.getaddrinfo(
            host + ".",
            443,
            family=socket.AF_INET,
            type=socket.SOCK_STREAM,
            proto=socket.IPPROTO_TCP,
        )
        if not all(map(public_destination, addresses)):
            return "AddressDenied"
    else:
        addresses = socket.getaddrinfo(*target, type=socket.SOCK_STREAM)
    if not addresses:
        raise socket.gaierror
    if config.get("remote"):
        # Use only these same numeric answers for the subsequent connection.
        for entry in addresses:
            address = ipaddress.ip_address(entry[4][0])
            address = getattr(address, "ipv4_mapped", None) or address
            if address.is_loopback or address.is_unspecified:
                return "AddressDenied"
    passed.append("Dns")
    tcp_deadline = begin("Tcp", config["connect"])
    # Share the remaining TCP budget across addresses of this hop only.
    candidates = addresses[:8]
    timed_out = False
    for index, (family, kind, protocol, _, address) in enumerate(candidates):
        remaining = tcp_deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError
        conn = None
        try:
            conn = socket.socket(family, kind, protocol)
            conn.settimeout(remaining / (len(candidates) - index))
            conn.connect(address)
            break
        except (TimeoutError, socket.timeout):
            timed_out = True
        except OSError:
            pass
        if conn is not None:
            conn.close()
    else:
        if timed_out:
            raise TimeoutError
        return "ProxyRefused" if proxy else "TcpFailure"

    with conn:
        passed.append("Tcp")
        if config.get("proxyTls"):
            return authenticate_proxy(config, context, conn, begin, report, credential)
        if proxy:
            begin("Connect", config["read"], conn)
            status = exchange(conn, CONNECT)
            if status == 407:
                return "ProxyAuthRequired"
            if status != 200:
                return "ProxyRefused"
            passed.append("Connect")
        begin("Tls", config["connect"], conn)
        with context.wrap_socket(conn, server_hostname=host) as tls:
            passed.append("Tls")
            begin("Endpoint", config["read"], tls)
            if path is not None:
                result = fetch(tls, host, path, report, body)
                if result != "Reachable":
                    return result
            else:
                report["status"] = exchange(tls, GET)
                if config.get("gateway") and 300 <= report["status"] < 400:
                    return "RedirectDenied"
            passed.append("Endpoint")
            report["failed"] = None
            return "Reachable"


def run(config, body=None, credential=None):
    if config.get("proxyTls") and (
        not config.get("proxy") or config.get("gateway") or config.get("remote")
    ):
        return {"code": "PolicyDenied", "passed": [], "attempt": 0}
    if credential is not None or config.get("proxyKey"):
        if (
            not config.get("proxyKey")
            or not config.get("proxyTls")
            or config["ca"] is not None
            or config["attempts"] != 1
        ):
            return {"code": "PolicyDenied", "passed": [], "attempt": 0}
        if (
            not credential
            or len(credential) > 512
            or not re.fullmatch(rb"[!-9;-~]+:[!-~]+", credential)
        ):
            return {"code": "MissingCredential", "passed": [], "attempt": 0}
    path = None
    if "origin" in config or "request" in config:
        path = fetch_path(config.get("origin", ""), config.get("request", ""))
        if path is None or not config.get("gateway") or body is None:
            return {"code": "PolicyDenied", "passed": [], "attempt": 0}
    if config.get("gateway") and (
        config["proxy"] is not None or config["attempts"] != 1 or config["ca"] is not None
    ):
        return {"code": "PolicyDenied", "passed": [], "attempt": 0}
    deadline = time.monotonic() + config["total"]
    try:
        context = ssl.create_default_context(cadata=config["ca"])
        context.minimum_version = ssl.TLSVersion.TLSv1_2
    except (OSError, ValueError):
        return {"code": "InvalidCa", "passed": [], "attempt": 0}

    previous = signal.signal(signal.SIGALRM, expire)
    try:
        for number in range(1, config["attempts"] + 1):
            report = {"passed": [], "attempt": number}
            marks = []
            try:
                code = attempt(config, context, deadline, report, path, body, marks, credential)
            except (TimeoutError, socket.timeout):
                code = "Timeout"
            except socket.gaierror:
                code = "DnsFailure"
            except ssl.SSLCertVerificationError:
                code = "Certificate"
            except ssl.SSLError:
                code = "TlsFailure"
            except (ValueError, OSError, http.client.HTTPException):
                code = "ProtocolFailure"
            finally:
                signal.setitimer(signal.ITIMER_REAL, 0)
            if config.get("timed"):
                marks.append((None, time.monotonic()))
                report["durations"] = {
                    stage: int((marks[i + 1][1] - start) * 1000)
                    for i, (stage, start) in enumerate(marks[:-1])
                }
            report["code"] = code
            if code not in ("Timeout", "DnsFailure", "TcpFailure") or time.monotonic() >= deadline:
                break
        return report
    finally:
        signal.signal(signal.SIGALRM, previous)


if __name__ == "__main__":
    try:
        payload = bytearray()
        config = json.loads(sys.stdin.buffer.readline(131073))
        key = None
        if config.get("proxyKey"):
            frame = sys.stdin.buffer.readline(514)
            if frame.endswith(b"\n"):
                key = frame[:-1]
        result = run(config, payload, key)
        # Binary payload travels only on the private pipe to the guest.
        sys.stdout.buffer.write(json.dumps(result).encode("ascii") + b"\n")
        if result["code"] == "Reachable":
            sys.stdout.buffer.write(payload)
    except Exception:
        # Never emit exception text, hostnames, response data or environment values.
        sys.exit(1)
