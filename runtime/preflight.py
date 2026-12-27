"""One controller-owned probe. Input is a validated route, never a URL or shell command."""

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
        and not ip.is_multicast
        and not ip.is_reserved
        and ip not in ipaddress.IPv4Network("192.0.0.0/24")
        and ip not in ipaddress.IPv4Network("192.88.99.0/24")
    )


def attempt(config, context, deadline, report):
    proxy = config["proxy"]
    target = proxy or (MODEL, 443)
    passed = report["passed"]

    def begin(stage, seconds, conn=None):
        report["failed"] = stage
        now = time.monotonic()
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
            MODEL + ".",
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
        if proxy:
            begin("Connect", config["read"], conn)
            status = exchange(conn, CONNECT)
            if status == 407:
                return "ProxyAuthRequired"
            if status != 200:
                return "ProxyRefused"
            passed.append("Connect")
        begin("Tls", config["connect"], conn)
        with context.wrap_socket(conn, server_hostname=MODEL) as tls:
            passed.append("Tls")
            begin("Endpoint", config["read"], tls)
            report["status"] = exchange(tls, GET)
            if config.get("gateway") and 300 <= report["status"] < 400:
                return "RedirectDenied"
            passed.append("Endpoint")
            report["failed"] = None
            return "Reachable"


def run(config):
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
            try:
                code = attempt(config, context, deadline, report)
            except (TimeoutError, socket.timeout):
                code = "Timeout"
            except socket.gaierror:
                code = "DnsFailure"
            except ssl.SSLCertVerificationError:
                code = "Certificate"
            except ssl.SSLError:
                code = "TlsFailure"
            except (ValueError, OSError):
                code = "ProtocolFailure"
            finally:
                signal.setitimer(signal.ITIMER_REAL, 0)
            report["code"] = code
            if code not in ("Timeout", "DnsFailure", "TcpFailure") or time.monotonic() >= deadline:
                break
        return report
    finally:
        signal.signal(signal.SIGALRM, previous)


if __name__ == "__main__":
    try:
        print(json.dumps(run(json.load(sys.stdin))))
    except Exception:
        # Never emit exception text, hostnames, response data or environment values.
        sys.exit(1)
