# ADR 0007 — Independent Claude Messages sessions

Proposed for [#13](https://github.com/sunerien/fencel/issues/13). This
extends [local egress](0004-local-egress.md) and [credential handling](0005-local-credentials.md)
for the [single-user GUI](../gui-v1.md). The default build stays simulated.
The [local walkthrough](../local-runtime.md#independent-claude-api) describes
the separate consent steps.

## Decision and trust boundary

Each session sends one user message to the official
[Messages API](https://platform.claude.com/docs/en/api/messages/create)
using the [2023-06-01 version](https://platform.claude.com/docs/en/api/versioning).
The controller constructs JSON with model, max_tokens, stream and messages.
There is no SDK retry layer, automatic history, model alias selection,
tool runner, file search or conversation import. Users choose a model ID
from their own account. Availability comes from the response.

The new `msg-v1` profile requires direct routing, system trust, an empty
custom origin and one attempt. Offline, status-only and GET grants cannot
send paid messages. The new grant cannot use the guest GET gateway or
network probe. Follow the separate [Claude Code network requirements](https://code.claude.com/docs/en/network-config)
when evaluating that future integration.

1. The trusted view selects a sandbox and requests a preview over the
   existing private controller channel. Validate generation, sequence,
   immutable profile, engine, container, start time, volume and running
   policy. The workspace determines the Independent API SecretRef.
2. Read at most one explicitly named document through a fixed isolated
   Docker helper. Require a regular single-link file and reject symlinks,
   directories, nested paths and control characters. Freeze the exact text
   shown in the preview. Changing a file later cannot change the request.
3. Hold the request in controller memory. Bind a random single-use token
   to the sandbox, nonce, revision and full credential digest. The GUI
   sees a short fingerprint. Confirmation expires after 60 seconds.
   Recheck the running target and key before committing a session slot.
   Reopening, editing or losing a preview never confirms it.
4. Keep a fixed process in that sandbox for the request lifetime. The Mac
   controller monitors its Docker connection. A guest exit, sandbox stop,
   cancellation or deadline terminates the network worker. The sandbox
   remains on loopback only. Its processes share a UID, so giving them a
   reusable API key would also expose it to arbitrary commands.
5. Authenticate on the trusted Mac side of the sandbox gateway. A single
   isolated Python worker receives the key and approved body over stdin.
   The host operator, controller, Keychain and network worker must be
   trusted. No key enters a command argument, guest, GUI message, project
   file or inherited environment. Resolve the absolute name once, check
   every IPv4 answer against the existing public address policy and dial
   one numeric address. Require system certificate and hostname validation
   for `api.anthropic.com:443`, TLS 1.2 or newer and POST to `/v1/messages`.
   No endpoint override, redirects, proxy fallback or alternate route.

## Streaming and billing

Parse the [official event stream](https://platform.claude.com/docs/en/build-with-claude/streaming)
as UTF-8 SSE. Accept text blocks and deltas, ignore pings and unknown event
types, and replace cumulative usage counters. Keep input, output, cache
creation and cache read counts separately. Missing usage stays unknown.
Require a valid stop sequence before reporting completion. Distinguish
an empty response from an interrupted one. Render Markdown as plain text.
Neither a link nor a command in a reply triggers an action.

| Observation | Action |
| --- | --- |
| HTTP 401 or 403 | Check the key or account permissions. Never change route or retry automatically. |
| HTTP 404 | Check the model ID and availability. |
| HTTP 429, 5xx or overload event | Keep any partial response. Check usage and service status before considering another request. |
| Network or TLS error | Inspect the original profile and system trust. No certificate override. |
| Missing stop, cancellation, timeout, length limit or unsupported block | Mark incomplete. Inspect retained content and usage before a new approval. |

Keep a validated [request ID](https://platform.claude.com/docs/en/api/errors)
when present in the response header. Drop raw error text. Billing can
begin before the first event. No response status establishes safe paid
resubmission. A deliberate repeat creates a new session after review.
Revocation affects future requests. Contact the provider to revoke
exposed credentials and check charges.

## Bounds and recovery

| Resource | Limit |
| --- | --- |
| Serialized draft and preview text | 900 bytes and 1,080 JSON bytes respectively, including an optional 512-byte workspace file in the preview |
| Generation | 1–4,096 output tokens and 1–120 seconds, with presets in the GUI |
| Stream | 1 MiB SSE body, 64 KiB per line, 32 KiB text and 480 UTF-8 bytes per view page |
| Per sandbox | One active request and eight private response slots of at most 200 KiB each |

Reserve a new owner-only response file before any paid request. The
controller stores API version, target, sandbox identity, profile, model,
limits, creation time and session ID. The worker appends bounded response
events to this private content store. Diagnostic logs receive no message,
reply, error body or key. Treat responses as sensitive even with exact-key
filtering. Providers can echo user input. The files are plaintext, separate
from the lifecycle journal, under `~/.fencel-local/response-*.data`.

The writer holds an exclusive file lock. A reattached controller can read
complete events and set the cancellation flag while the original worker
drains. Ignore an unfinished last row. A vanished writer without a terminal
event leaves an incomplete result. Closing a view releases the lifecycle
lock before waiting for active workers. An independent alarm bounds the
network worker if the controller crashes.

The response cache survives stop and compute removal. Explicit save creates
a new file in the guest workspace. A separate **Export reply** review
uses the controller's private history for a single completed or interrupted
response. It checks the sandbox, slot, profile, session and retained volume.
The same confirmed destination, rejection rules and no-overwrite worker
as [file exports](../workspace-transfers.md) apply. The view cannot choose
an arbitrary response path or supply bytes for publication.

An incoming page must match the requested operation, session and UTF-8
offset. Only the active view holds the retry draft. A retry starts another
review with freshly read context. The controller rejects recognizable key
material and the exact selected credential in request text and model IDs.
These checks cannot identify every secret. Review attachments before use.

Confirmed permanent deletion clears the
volume and its local API cache. A crash between those operations can leave
private response files behind. Inspect the exact sandbox ID and preserve
evidence before manual cleanup. No guarantee covers backups, exported
copies, provider retention or secure erasure.

## Verification and rollback

Run the [local checks](../local-runtime.md#local-checks). Python tests use
socket pairs and synthetic errors. Rust tests reconnect a second controller
to an active mock HTTP stream and check that cancellation closes the peer.
The ignored Docker test drives CPUI at 800×640, mutates the selected file
after preview, verifies exact sent content with a synthetic worker and tests
save, overwrite denial, cancellation and cleanup. No CI test uses provider
credentials or makes a paid request.

A live smoke test requires separate account-owner authorization for the
model, target, data and possible cost. Only then use the GUI with a dedicated
quota-limited key, a synthetic message, no file and the smallest presets.
Record app commit, API version, target, session, model, request ID if present,
usage and outcome without storing prompt, reply or credentials in test logs.
Do not repeat automatically.

For rollback, stop active work, check charges and revoke the key at the
provider if needed. Preserve workspaces and private state. Older controllers
cannot load the new profile revision. Use a clean state directory for older
builds and keep a compatible build available for recovery.
