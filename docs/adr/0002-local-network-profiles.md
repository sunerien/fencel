# ADR 0002 — Local routing profiles and credential-free diagnostics

**Proposed for [#9](https://github.com/sunerien/fencel/issues/9).** This adds
a diagnostic path to [ADR 0001](0001-local-sandbox.md). The only supported
execution site is the Mac controller. A sandbox can reference a route for
diagnostics. Its workload runs with Docker networking set to `none`.
A successful check cannot authorize a guest connection.

## Try it

1. Launch [local development](../local-runtime.md) and open **Network settings**.
   Revision 0 is always offline. Choose **Direct** or **HTTP proxy**.
   Enter only an HTTP origin with an explicit port, such as
   `http://127.0.0.1:3128` or `http://[::1]:3128`. Use a proxy you control
   or are authorized to test. Never paste an account, token or password.
2. Review the first hop, DNS responsibility, certificate source and timeouts.
   The buttons cycle between two time budgets and one or two attempts.
   The sole optional bypass matches exactly `api.anthropic.com`. Selecting
   it explicitly sends the check directly from the Mac. No suffixes, lists,
   environment overrides or wildcards apply.
3. **Test on Mac** checks the draft once. **Cancel check** terminates the
   worker and waits for it to exit. **Check remote support** validates the
   location only and never opens a connection. Loopback denotes the local
   machine at the point of execution. Inside a container it denotes that
   container. On SSH it would denote the remote host. Fencel never rewrites
   loopback to a host gateway.
4. **Save revision** records a valid configuration without testing the
   network or changing the current selection. **Use for next sandbox**
   selects the saved revision for one creation. The creation request consumes
   the selection. No connection runs at creation, on refresh or on restart.
   **Route rN** on a workspace opens its original settings for another
   explicit Mac test.
5. Recover with **Discard edits**, **Previous** or **Next**. Choose r0 to
   disable tests. Saving another revision never changes an existing sandbox.
   After a failed journal write, reopen the controller and inspect the
   last durable revision before retrying.

The private lifecycle journal stores at most 24 distinct saved configurations
per selected engine and owner. IDs are append-only. Identical saves reuse an
ID. Full history permits selection but blocks new distinct entries. Older
journals without these fields start at r0. Protect the journal and the
private settings channel. Both contain the configured proxy hostname.
Diagnostics contain only fixed stage names, codes, attempt and HTTP status.
Profile debug formatting suppresses the address. No URL with user information,
path, fragment or query is accepted. The controller checks again at save and
load. The settings response includes the site, configuration source, route,
DNS responsibility, exact exception, destination, environment handling,
effective workload policy and authentication status.

## Connection contract

The controller launches an isolated Python process with a cleared environment,
a fixed program and a private pipe. It does not run a shell, mount project files
or forward host proxy variables. Docker commands also use an empty system
configuration directory to prevent client-side injection into container
environments. The controller checks the template environment before start.

| Step | Behavior and recovery |
| --- | --- |
| Validate | Offline opens no sockets. Unsupported modes, malformed endpoints and unavailable proxy SecretRefs fail closed. Remote loopback returns `RemoteLocalhost`. Other remote requests return `UnsupportedTarget`. |
| DNS and TCP | Direct resolves the fixed model host. Proxy mode resolves only the proxy on the Mac. Up to eight addresses for the chosen host share one TCP deadline. After a timeout, the next address can use its share of the remaining time without switching routes. Check resolver settings for `DnsFailure`, address and port for `TcpFailure` or `ProxyRefused`. |
| HTTP CONNECT | The proxy receives the fixed host and port, and resolves the model name. Only 200 opens the tunnel. A 407 returns `ProxyAuthRequired`. No challenge response, redirect or direct retry follows. |
| TLS | Require TLS 1.2 or later, hostname validation and a trusted chain. Check the named bundle for `InvalidCa`, the chain and hostname for `Certificate`, and protocol support for `TlsFailure`. |
| Endpoint | Send one unauthenticated GET to the [list models endpoint](https://platform.claude.com/docs/en/api/models/list) per attempt. Read up to 8 KiB of HTTP headers, discard their contents and close. No message generation, keys, cookies, credentials, response bodies or redirect following. Even a 401 only establishes an HTTP response. |
| Timeout | Quick uses 2 seconds for connect stages, 2 for reads and 5 overall. Normal uses 5, 5 and 15. Only DNS failure, direct TCP failure or timeout may repeat the same idempotent check once within the overall budget. A controller watchdog covers blocking resolution and worker startup. |

The default TLS source is the system Python runtime's trust store. Optional
**network-ca.pem** explicitly selects a controller-managed PEM bundle at
`~/.fencel-local/network-ca.pem` instead. Provision only public CA certificates
in an owner-controlled regular file of at most 64 KiB, with no links or group
or other write access. A missing or rejected file blocks the test. The choice
stores a reference. Replacing the file changes the trust source for future
explicit checks. No bundle is copied to the workload.

## Compatibility and remaining evidence

| Consumer | Verified locally | Unsupported or unverified |
| --- | --- | --- |
| Claude API diagnostics | Mac Python sockets, direct TLS, HTTP CONNECT for HTTPS, exact host bypass selection, default rejection and explicit test CA trust, offline. Synthetic loopback services only. | Live provider, SDK and streaming behavior, account eligibility, authenticated requests, HTTPS proxy transport, SOCKS and mTLS. |
| Claude Code | The template stays offline. No proxy parameters have been verified in a running Claude Code session. | The [client documentation](https://code.claude.com/docs/en/network-config) describes HTTP_PROXY, HTTPS_PROXY, NO_PROXY and NODE_EXTRA_CA_CERTS. Fencel does not inject these or claim support. SOCKS is excluded. |

[Docker security](https://docs.docker.com/engine/security/) and the
[security policy](../security-v1.md) apply independently of connectivity.
Guest routing awaits [#10](https://github.com/sunerien/fencel/issues/10).
Proxy authentication requires delivery outside the workload and a verified
[credential service](https://github.com/sunerien/fencel/issues/11).
API authentication will require a separate explicit action. No model
authentication control is enabled here. A real guest or remote preflight
needs its own target-specific evidence. No provider-policy guarantees follow
from reachability.

## Reproduce

Use macOS, system Python 3 with TLS, OpenSSL for temporary fixture certificates,
and the pinned Rust toolchain. The fixtures bind only to loopback. They test
CONNECT, rejected certificates and hostnames, cancellation with a connected
socket, hostile headers, no credentials, restart and CPUI selection.

```sh
python3 -I -B -m unittest discover -s runtime -p test_preflight.py
cargo test --locked --offline --features local-runtime network
```

With the [local Docker prerequisites](../local-runtime.md), run the complete
ignored suite against disposable volumes. The lifecycle test assigns a
synthetic proxy profile and checks the container inspection for leakage.

```sh
cargo test --locked --offline --features local-runtime local:: -- --ignored --test-threads=1
```
