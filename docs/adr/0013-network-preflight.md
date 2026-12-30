# ADR 0013 — Local proxy authentication and route evidence

Status · Adopted for #9. Extends [ADR 0002](0002-local-network-profiles.md)
and the proxy section of [ADR 0005](0005-local-credentials.md). The verified
host-side path below replaces the disabled proxy credential selector.
[Guest egress policy](0004-local-egress.md) remains independent.

## Configure and recover

1. Open **Network settings** in the local build. Choose **Offline**,
   **Direct** or **HTTP proxy**. Enter an explicit origin with port, such
   as `http://127.0.0.1:3128` or `https://proxy.example.org:8443`.
   HTTPS proxy origins require a dotted name or IP address. Use a proxy
   you control or have permission to check. Keep all credentials, paths,
   query strings and fragments out of the address.
2. Review connect, read and total limits. Quick uses 2, 2 and 5 seconds.
   Normal uses 5, 5 and 15. A second attempt is optional for unauthenticated
   checks on transient failures within the same overall budget. No route
   fallback is allowed. **Cancel check** terminates and reaps the worker.
3. **Test on Mac** checks the draft without saving. **Save revision**
   records the settings. **Use for next sandbox** chooses the immutable
   revision for a future creation. Existing workspaces keep their own
   revisions. Use **Previous** to recover a working configuration or select
   r0 for offline operation. A saved profile grants no direct guest network.
4. To authenticate to an HTTPS proxy, select **Use a Keychain proxy key**, **System
   CA** and one attempt without bypass. Save the revision. Choose **Set
   proxy key** and enter `user:password` only in the native secure field.
   Use visible ASCII, at most 512 bytes, a nonempty user without a colon
   and a nonempty password. The same action rotates that revision's key.
   A missing, invalid or locked item blocks the authenticated check.
5. Choose **Test with key**. Check the endpoint and revision in the native
   prompt and approve one use. A cancellation, rejected certificate or
   proxy challenge ends the test. **Remove proxy key** deletes the local
   item after confirmation. Revoke credentials at the proxy separately.
   Saving settings, inspecting resources, running Diagnostics or creating
   compute cannot trigger authentication.

## What each path verifies

| Path | Tested behavior | Boundary |
| --- | --- | --- |
| Mac model endpoint check | Direct TLS, HTTP CONNECT, HTTPS CONNECT including optional Basic, exact bypass and offline. DNS resolves the first hop. A proxy resolves the model name. | One credential-free model GET per attempt. Proxies can see the destination. A 401 establishes HTTP reachability only. |
| SSH host check | The selected host runs its own direct or unauthenticated HTTP CONNECT check with system trust. Loopback and unspecified proxy addresses are rejected before dialing, including DNS results. | Use **Hosts** for a real target. **Check remote support** only validates a draft. No Mac credentials, custom CA or HTTPS proxy are forwarded. Remote guests remain offline. |
| Independent Claude API | [Messages gateway](0007-claude-messages.md) with a separately approved API key and direct system TLS. | No arbitrary proxy settings, proxy credentials or custom CA for billable operations. |
| Claude Code | [Controller signing and local bridge](0008-claude-code.md) with its own dedicated credential. | The [client's environment options](https://code.claude.com/docs/en/network-config) are outside this verified path. Fencel does not inject HTTP_PROXY, HTTPS_PROXY, NO_PROXY or NODE_EXTRA_CA_CERTS. SOCKS is unsupported. |

The only bypass matches `api.anthropic.com` exactly. The controller ignores
inherited proxy and CA variables. The optional private `network-ca.pem`
reference applies to model TLS on unauthenticated diagnostic profiles.
The outer HTTPS proxy always uses system trust. Keep TLS verification
enabled. [Python MemoryBIO](https://docs.python.org/3/library/ssl.html#ssl.SSLContext.wrap_bio)
carries the separately verified inner TLS connection across the outer one.

The Mac Keychain service `dev.fencel.local.proxy.v1` scopes the account
by installation generation, revision and exact endpoint digest. The
controller checks for concurrent changes across a native replacement or
removal dialog. An intervening edit requires a fresh confirmation. A
connection test reads the key only after approval. The controller sends
the approved value on a bounded private pipe, separate
from JSON. [Basic authentication](https://www.rfc-editor.org/rfc/rfc7617)
is used only on the verified outer CONNECT. The short-lived worker and
the selected proxy can read it. A compromised host or proxy remains a
risk. The model request, guest, logs and reports receive no such header.
Protect controller backups. They include the configured proxy origin.
Older binaries may reject new HTTPS revisions. Preserve both journals
and follow [metadata recovery](0012-lifecycle-recovery.md) before rollback.

## Interpreting failures

Read DNS, TCP, proxy TLS where selected, CONNECT, model TLS and endpoint
independently. **DnsFailure** indicates first-hop resolution.
**ProxyRefused** covers refused TCP or rejected CONNECT. **ProxyAuthRequired**
indicates HTTP 407. **Certificate** distinguishes the failed TLS stage.
**Timeout** ends the current budget. **RemoteLocalhost** refers to the
target's own loopback. Check the saved origin and trust configuration
before another attempt. **Diagnostics** skips authenticated checks.
`--inspect` shows the applied source, DNS responsibility, timeout policy,
credential mode and guest restrictions without exposing the proxy address.

Run `python3 -I -B -m unittest discover -s runtime -p test_preflight.py`
for loopback TLS and CONNECT fixtures. Use
`cargo test --locked --all-features network_` for validation, CPUI,
private transport and cancellation. The [opt-in tests](../local-runtime.md)
also use a disposable Keychain and both offline images. These checks
use synthetic credentials and make no live model request.
