"""Run only inside a disposable Linux network=none workload. No host firewall edits."""

import ctypes
import errno
import os
import socket


def blocked(name, host, port, kind=socket.SOCK_STREAM):
    family = socket.AF_INET6 if ":" in host else socket.AF_INET
    try:
        with socket.socket(family, kind) as client:
            client.settimeout(1)
            client.connect((host, port))
    except OSError as exc:
        if exc.errno in (errno.ENETUNREACH, errno.EAFNOSUPPORT, errno.EHOSTUNREACH):
            print("denied", name)
            return
        raise
    raise RuntimeError(name)


def curl(name):
    # The development image contains libcurl via Git, without the curl CLI.
    lib = ctypes.CDLL("libcurl.so.4")
    lib.curl_easy_init.restype = ctypes.c_void_p
    handle = ctypes.c_void_p(lib.curl_easy_init())
    if not handle:
        raise RuntimeError("curl initialization")
    try:
        for option, value in [
            (10002, b"https://192.0.2.1/"),  # CURLOPT_URL
            (155, ctypes.c_long(1000)),  # CURLOPT_TIMEOUT_MS
        ]:
            if lib.curl_easy_setopt(handle, option, value):
                raise RuntimeError("curl configuration")
        if lib.curl_easy_perform(handle) != 7:  # CURLE_COULDNT_CONNECT
            raise RuntimeError(name)
        print("denied", name)
    finally:
        lib.curl_easy_cleanup(handle)


if __name__ == "__main__":
    if {name for _, name in socket.if_nameindex()} != {"lo"}:
        raise RuntimeError("expected isolated network namespace")
    os.environ.clear()
    blocked("direct", "192.0.2.1", 443)
    blocked("private", "10.0.0.1", 443)
    blocked("metadata", "169.254.169.254", 80)
    blocked("ipv6", "2001:db8::1", 443)
    blocked("udp", "192.0.2.1", 443, socket.SOCK_DGRAM)
    blocked("dns", "192.0.2.53", 53, socket.SOCK_DGRAM)
    blocked("alternate-proxy", "192.0.2.2", 3128)
    curl("without-proxy")
    os.environ["HTTPS_PROXY"] = "http://192.0.2.2:3128"
    curl("changed-proxy")
