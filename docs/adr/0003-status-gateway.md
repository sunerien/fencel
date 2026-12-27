# ADR 0003 — A one-use API status gateway for local sandboxes

**Proposed for [#10](https://github.com/sunerien/fencel/issues/10).**
This experiment extends [ADR 0002](0002-local-network-profiles.md) for the
local development target. The general online workload in
[ADR 0001](0001-local-sandbox.md) remains gated. Both the lifecycle and
network profile issues still need acceptance.

## Decision

Keep every workload on [Docker's none network](https://docs.docker.com/engine/network/drivers/none/).
A bridge would add a DNS service, a host route and a new listener to review.
The current readiness task only needs a single status operation. A local
controller can mediate that operation over an existing Docker exec pipe.
The guest gets no direct external interface, proxy variables, published
port, host socket, provider credentials or policy administration endpoint.
Local loopback remains available within its own namespace.

| Revision | External guest sockets | Explicit status operation |
| --- | --- | --- |
| Existing profile, offline, ordinary direct or HTTP proxy | Denied | Denied |
| Direct with `models-v1`, system trust and one attempt | Denied | Per click, only while the original instance is running |

The [Claude network requirements](https://code.claude.com/docs/en/network-config)
identify `api.anthropic.com` as an API host. This capability permits one
credential-free [list models request](https://platform.claude.com/docs/en/api/models/list)
over HTTPS on TCP 443. Account sign-in, messaging, package registries,
user destinations, subdomains, wildcard policies and arbitrary CONNECT
tunnels remain unavailable. No proxy or custom CA is eligible. A future
capability requires a new policy version and review. An allowed service
can still observe the source address and timing of a request.

## Use and recovery

1. In [local development](../local-runtime.md), open **Network settings**.
   Choose **Direct**, **System CA**, **Attempts 1** and **Allow API status check**.
   Review the destination and scope before saving. **Test on Mac** is a
   separate network action. Saving a revision makes no provider request.
2. Select **Use for next sandbox**. Check the revision and **Gateway v1**
   summary before creating the sandbox. The controller records the immutable
   revision and verifies a local handshake without DNS or a provider call.
   A failed handshake stops and removes the unready compute after ownership
   verification. Refresh and review retained files. If cleanup fails,
   inspect the original engine before retrying.
3. Only with permission to contact the provider, choose **Check API status**
   on that workspace. **Cancel check** stops the local exchange. An HTTP 401
   confirms a response without establishing authentication, account access
   or model readiness. Reopening the view and refreshing never replay it.
4. Stop the workspace to disable the operation. Choose r0 for the next
   sandbox. Changing or saving a profile never updates an active task.
   A changed container start timestamp blocks use until recreation. Old
   profiles omit the new field and remain offline. Before downgrading,
   preserve the private journal and use a compatible client to manage
   existing resources. Older clients reject the new policy field.

## Boundary and failure behavior

- The view can request a saved revision and sandbox ID. The controller
  checks the channel grant, generation, sequence, revision, engine, volume,
  running instance, start timestamp and Docker policy. Guest data cannot
  choose the engine, executable, environment or route.
- A fixed unprivileged worker sends a single bounded operation over stdin
  and stdout. The controller matches the canonical frame and builds its own
  request. It forwards no guest headers, TLS bytes or body. A missing
  worker, malformed frame or disconnected channel cannot enable networking.
  The guest receives only a three-digit status or `000` on denial.
- The Mac resolves the absolute name once per action through the system
  resolver. Every IPv4 answer must pass the destination checks, including
  answers beyond the connection candidate limit. A mixed answer blocks the
  entire attempt. The controller dials only validated numeric addresses.
  IPv6 transport is unsupported. A private DNS answer, DNS error, TLS error
  or redirect never selects another route. Host and SNI are fixed to the
  same name and the system TLS verifier checks the peer. The controller
  terminates its own TLS connection without intercepting guest TLS.
- The private response reports stages and a fixed result code. Controller
  diagnostics include a policy version, revision and outcome. The Linux
  checks emit fixed denial categories. There is no continuous audit of
  every rejected kernel socket operation. No raw DNS answer, request,
  redirect target, certificate or response body goes into these events.

## Evidence and limits

Run the Python and Rust suites and the disposable Docker tests in
[local checks](../local-runtime.md#local-checks). The test suite uses local
TLS fixtures with controlled resolution. It covers a mixed answer, changed
DNS, a redirect to metadata, unauthorized ports and hosts, unavailable
gateways, cancellation, revision isolation and two concurrent workspaces.
The Linux [image check](../../runtime/check_egress.py) requires nine denials
including raw sockets and libcurl with absent and changed proxy settings.
The development image ships libcurl through Git. The check uses that library
directly. The automated suite does not require access to a provider.

An explicitly authorized local check through the gateway received HTTP 401
after DNS, TCP and TLS succeeded. No credentials or generation requests were
sent. This evidence applies only to that operation. The controller and local
Docker engine are trusted. No support is claimed for hostile workloads,
general guest HTTPS, rootless targets, SSH, an interactive Claude session or
a production security boundary. Expanding beyond the fixed operation needs
a reviewed design for end-to-end workload TLS, destination policy, proxy
and gateway failure, and traffic auditing.
