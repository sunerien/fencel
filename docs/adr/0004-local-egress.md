# ADR 0004 — Deny direct egress and authorize individual HTTPS requests

Proposed for [#10](https://github.com/sunerien/fencel/issues/10). This extends
[ADR 0003](0003-status-gateway.md) with a second, independent capability.
The local Docker and profile interfaces in [ADR 0001](0001-local-sandbox.md)
and [ADR 0002](0002-local-network-profiles.md) are the only supported target.
The open work on lifecycle and routing in #7 and #9 remains separate.

## Decision

Use [Docker network none](https://docs.docker.com/engine/network/drivers/none/)
for every workload. No bridge, host listener, published port, DNS exception,
firewall change or proxy setting is needed. The gateway runs in the trusted
Mac controller. Docker exec pipes carry a single operation. A dedicated
[Linux network namespace](https://man7.org/linux/man-pages/man7/network_namespaces.7.html)
also isolates the abstract Unix socket used by the guest relay. Loopback
within a guest stays local to that guest. Neither policy can reach host
loopback through the gateway.

| Saved policy | What the user can authorize |
| --- | --- |
| r0, legacy, direct diagnostics or proxy diagnostics | No guest egress |
| `models-v1` | One status-only GET to `api.anthropic.com:443/v1/models` |
| `fetch-v1` | One GET to a single exact DNS name on TCP 443 with up to 1 MiB returned to the guest |

The [Claude network documentation](https://code.claude.com/docs/en/network-config)
and [list models API](https://platform.claude.com/docs/en/api/models/list)
identify the host and operation required by this Alpha. The API hostname is
reserved for the fixed status check. Login, telemetry, updates and inference
are disabled. Future model traffic can disclose readable data to the provider.
Even a permitted GET can disclose workspace data in its path and reveal timing
and the Mac's network address. Treat every process in the workspace as able
to consume the grant. Grant access only to a trusted destination.

## User flow

1. [Launch the local runtime](../local-runtime.md#launch). Open **Network
   settings**, select **Direct**, **System CA**, **Attempts 1** and **HTTPS GET**.
   Select **npm registry** (`registry.npmjs.org`), **PyPI** (`pypi.org`) or
   type a lowercase ASCII DNS name of up to 128 characters. No wildcard,
   implicit subdomain, IP, port, scheme or URL path is accepted. Registry
   selection grants no additional CDN or package host.
2. Check the scope and select **Save revision**, **Use for next sandbox**,
   then **Create sandbox**. Saving, creating and refreshing make no provider
   request. The selected revision is immutable. A new selection applies to
   one new sandbox. Existing workspaces keep their original policy.
3. On a running workspace select **Review HTTPS access**. Check its ID,
   revision and host. **Allow one GET** must be the next action within 30
   seconds. Refreshing, switching workspaces or restarting invalidates the
   preview. The relay waits up to 15 seconds for a client. **Cancel check**
   stops the exchange. A request already sent cannot be recalled.
4. Inspect the outcome. Each further operation needs a new review.
   Use **Stop** to end access, retain files and recreate with r0 to return
   to offline operation. Use the separate [API status flow](0003-status-gateway.md#use-and-recovery)
   only with explicit authorization for a live check.

## Protocol and enforcement

During the grant the first guest client to connect to the abstract
`AF_UNIX` stream address `\0fencel.https.v1` consumes the listener.
It sends one ASCII request of at most 1024 bytes and half-closes its write
side. Example bytes for a controlled test origin, with no trailing newline:

```text
GET https://packages.example.test:443/@scope/tool
```

The client reads three status digits, a newline and raw body bytes until
EOF. Treat `000`, timeout, malformed data and transport loss as failure.
There is no automatic retry. The [disposable Docker test](../../src/local/tests.rs)
includes a client. The readiness task itself remains idle. A general shell,
transparent curl proxy and package installer are outside this release.

The controller checks the channel, workspace, locked profile revision, engine,
volume, running container, start time and isolation. It checks again after
receiving a fetch request. The guest relay has no policy authority. The
controller builds the request itself from the approved host and a restricted
ASCII path. It accepts no custom headers, cookies, body, query, fragment,
CONNECT, path matching rules or TLS tunnel. It resolves the absolute DNS name
through the Mac resolver and rejects the whole answer if any IPv4 address is
restricted, including private, loopback, link-local, metadata or
[Azure platform addresses](https://learn.microsoft.com/en-us/azure/virtual-network/what-is-ip-address-168-63-129-16).
Only validated numeric addresses are dialed. IPv6 transport is disabled.
Each grant performs fresh resolution.

The managed client initiates its own TLS connection with system trust,
hostname verification and matching SNI and Host. No guest TLS interception
or custom trust roots are used. All redirects fail without a second request.
Responses require unambiguous framing and a complete bounded body. The
controller sends only a status and payload to the guest. It never includes
the request, answer addresses, response body or exception text in diagnostics.
The GUI shows a status or fixed failure category. HTTP errors can still
establish reachability.

## Failures and recovery

- Before readiness the controller verifies the loopback-only interface and
  requires nine specific denials from [the Linux checks](../../runtime/check_egress.py).
  Gateway profiles also require a local handshake. Failed verification blocks
  startup, records a fixed reason and removes the verified unready compute
  while preserving its volume. If ownership or cleanup is uncertain, inspect
  the original engine and refresh before retrying.
- Controller loss closes the pipe. The guest relay cannot open an outbound
  connection. No ambient authorization survives a restart. DNS failure or a
  changed instance requires a new action or recreation. A failed journal
  write blocks further access until recovery from durable state. No fallback
  route exists. Preserve private state and use a compatible client for
  cleanup before downgrading.
- Controller stderr records timestamp, revision and fixed outcomes for
  readiness probes and gateway operations. Linux test logs record the
  denial categories. These diagnostics do not trace arbitrary kernel
  syscalls. The engine, host resolver, system trust store and controller
  are trusted. Production confinement, remote and rootless targets require
  separate review under the [threat model](../security-v1.md).

## Acceptance evidence

Run [local checks](../local-runtime.md#local-checks). The automated tests
use controlled responses and require no provider credentials.

A separate CLI check used the pinned dev image with a temporary memory
filesystem. The Alpine-signed ARM64 curl 8.24.0 package passed offline
`apk verify`. Both `curl -q --max-time 2 https://192.0.2.1/` in an empty
environment and the same command with `HTTPS_PROXY=http://192.0.2.2:3128`
returned exit code 7 in the isolated container. The image was unchanged.

| #10 requirement | Repeatable check |
| --- | --- |
| Socket and curl behavior independent of proxy variables | Both pinned images and each local creation run TCP, UDP, DNS, alternate proxy and libcurl probes with absent and changed proxy settings. The images ship libcurl through Git. |
| Exact host and port | Python TLS fixtures assert the numeric dial, Host and SNI, reject lookalikes, other ports, unauthorized subdomains and supplied headers before DNS. |
| Linux denial matrix | The image checks cover private, metadata, IPv6 and UDP. Linux gateway fixtures reject mixed answers, rebinding and redirects to loopback or metadata, and emit redacted outcomes. |
| Separate policies on one engine | `live_gateway_grants_are_private_and_used_once` exercises two origins, a synthetic response through the real relay, cross-workspace denial, controller restart and deletion of one workspace. |
| Downtime and failed changes | Tests cover missing relays, stale or malformed edits, cancellation, failed isolation, retained files and a DNS outage followed by a denied answer and a verified local TLS response. |
| Claude requirements | One explicitly authorized credential-free GET through the status gateway reached HTTP 401 after successful DNS, TCP and TLS. No inference or credentials were used. Do not repeat without new authorization. |
| GUI preview and update semantics | CPUI tests save, select and review a revision, reject stale, cross-workspace and replayed confirmations and keep existing policies unchanged. |
| GUI-created workload checks | `live_gateway_isolates_two_workspaces` creates two workloads through the GUI controller channel and verifies the nine denials in both namespaces after reconnect. |
