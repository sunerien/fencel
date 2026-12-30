# ADR 0001 — Local sandbox control for the macOS client

**Proposed for maintainer review** · M0 · [Issue #3](https://github.com/sunerien/fencel/issues/3) · [Product scope](../gui-v1.md) · [Experiment and results](../../experiments/adr-0001/README.md)

## Decision

Choose a native Rust/CPUI client, a separate per-user controller, private
inherited IPC and a local Linux Docker Engine. The controller owns each
operation. The view can disappear while the operation continues. A Linux
desktop runs **inside** each sandbox. It is a distinct execution surface
from the macOS window that displays it.

**Go for the local architecture proposal. No-go for general workload access.**
The experiment establishes a bounded local path from CPUI controls to a real
guest and back. It uses an offscreen client, disposable Python controller and
synthetic workload. It does not install a service or add host privileges to
the interaction prototype. Core implementation (#5) waits for maintainer
acceptance of this ADR and the [threat model](https://github.com/sunerien/fencel/issues/4).
Desktop, networked Claude and credential features stay disabled until their
own checks pass.

## Selection matrix

| Decision | Alpha choice and cost | Alternatives and rejection rationale |
| --- | --- | --- |
| Delivery | A signed macOS application for one local user. A native picker grants selected files. The controller mediates Keychain references. Budget for packaging, notarization, upgrades and version negotiation. | A browser console adds a web session, CSRF, Origin, TLS, WebSocket and upload boundaries. A hybrid client also needs navigation and bridge restrictions. Neither simplifies the selected first host. |
| Client | [CPUI](https://github.com/DEEIX-AI/cpui) 0.1.3 (Apache-2.0) with Rust. Reuse the bilingual client and offscreen tests. Budget for native window, IME, accessibility, terminal rendering and framebuffer integration. | [Tauri](https://github.com/tauri-apps/tauri) (MIT or Apache-2.0) adds a webview and IPC bridge. [Electron](https://github.com/electron/electron) (MIT) adds bundled Chromium and Node updates. Neither removes the guest PTY or remote display work. No comparative package size claim. |
| Runtime | A narrow adapter to a user-provided Linux Docker Engine. The [Moby engine](https://github.com/moby/moby) is Apache-2.0. Require a working local VM, supported resource controls and a verified network mode. Controller access to the daemon is privileged. | [OpenSandbox](https://github.com/opensandbox-group/OpenSandbox) (Apache-2.0) adds a runtime service to operate. [sandbox-runtime](https://github.com/anthropics/sandbox-runtime) (Apache-2.0) alone does not provide a Linux desktop on a Mac. [gVisor](https://github.com/google/gvisor) and [Firecracker](https://github.com/firecracker-microvm/firecracker) (Apache-2.0) need separate compatibility, kernel or KVM work in #21. |
| Target | Local Linux engine through an explicitly selected Unix socket. No public Docker or controller port. Test capabilities at the target on every attach. | SSH to a user-owned host adds host key verification, remote supervision, transfer and offline reconciliation. Defer to #15. Never silently redirect a local action to a remote context. |
| Control | The controller spawns the trusted view with private descriptors. Use a fresh grant per view and a closed set of versioned messages. Keep long-running work outside the view. | A shared in-process engine ties work to UI lifetime. A listening HTTP API requires an additional authentication surface. An unauthenticated local socket or loopback server fails the caller requirement. |

The controller's production language, serialization library, PTY emulator
and display decoder are **TBD**. The probe's Python and Docker CLI are
test tools. The architecture requires domain operations, not a CLI protocol.
Verify redistribution terms for the chosen VM, Docker distribution, images,
browser, codecs and fonts individually before #20. Keep third-party notices.
Measure signed bundle size and update cost on packaged builds.

## Authority and data flow

```mermaid
flowchart TB
    subgraph Mac["macOS · one signed-in user"]
        UI["CPUI view · untrusted content, no runtime handles"]
        C["Per-user controller · grants, journal, policy, supervision"]
        K["Keychain · secret values"]
        F["Picker grants · selected file descriptors"]
        UI -->|"private domain requests"| C
        C -->|"redacted snapshots, events and bounded streams"| UI
        C -->|"resolve scoped references"| K
        C -->|"revalidate and copy"| F
    end
    subgraph Linux["Local Linux execution target"]
        D["Docker Engine · resource authority"]
        G["Policy gateway · outside workload"]
        subgraph Guest["Untrusted non-root sandbox"]
            P["Task supervisor · PTY, Claude Code and API sessions"]
            W["Dedicated workspace"]
            X["Linux desktop · display server and browser"]
            P --> W
            X --> W
        end
        D -->|"create, limit and stop"| Guest
        Guest -->|"only when policy verified"| G
    end
    C -->|"private runtime adapter"| D
    C <-->|"scoped input and bounded frames via adapter"| X
    G -->|"approved destinations only"| E["Model or package service"]
```

- The app launcher starts or activates the per-user controller. Only the
  controller can launch a privileged view session. Verify the bundled view's
  identity, close unrelated descriptors and send a fresh short-lived grant
  down its private channel. Reopening requests a new view from the existing
  controller. A future [signed activation service](https://developer.apple.com/documentation/xpc/xpc_listener_set_peer_requirement)
  must verify the peer before activation. Never accept a claimed origin,
  URL, PID or window title as identity. Production bootstrap is unverified.
- A pipe limits the interface available to its peer. It cannot by itself
  prevent an unsandboxed process under the same UID from opening another
  socket. Verify macOS sandbox entitlements deny direct engine, shell,
  Keychain and unrelated file access before distributing the client.
  Treat controller compromise as potential host compromise. See
  [Docker Engine security](https://docs.docker.com/engine/security/).
- Child windows, external links, guest content and model Markdown receive
  no grant. Render text and paths as data. Drop unsafe URL schemes, terminal
  clipboard commands and unrequested file transfers. Only an explicit user
  action may open a reviewed link outside the client.
- Keep runtime administration, SSH identities and proxy credentials out of
  the sandbox. Use dedicated secret entry outside ordinary view queries.
  Resolve an authorized SecretRef only for the chosen target and session.
  A workload receiving a model key may read it. Use scoped, revocable keys,
  clear temporary material and redact events before storage or delivery.

## Domain contract for #5 and the GUI

Only accepted contracts can become dependencies. The experiment's button
labels, line protocol and filesystem paths are private test details.

Each request carries a protocol version, requestId, targetId and the relevant
resource IDs. Bind the user and view grant to the authenticated channel.
Check ownership, target capabilities, allowed state and policy revision
before dispatch and again at destructive commit. Reject unknown versions,
fields and actions before allocating resources.

| Operations | Required constraints and return value |
| --- | --- |
| CheckTarget, Snapshot, Subscribe | Return service and schema versions, supported capabilities, execution site, observed time, policy state, resource IDs and sequence watermark. Distinguish stale and unknown. |
| Create, Stop, Remove, PurgeWorkspace | Snapshot template digest, limits, workspace, profile revision and credential references. Stop keeps files. Remove releases compute. Purge requires a fresh confirmed ownership preview. |
| StartExecution, Attach, Resize, Cancel | Scope argv, cwd, dimensions and streams to one sandbox and sessionId. No host exec. Separate Claude Code PTY from API messages. Explicit cancellation targets the process group or request. |
| PreviewImport, Import, PreviewExport, Export | Resolve short-lived picker grants against an open directory. Reject links, escapes, special files and size violations. Stage copies, check conflicts and publish atomically. Never execute project hooks on import. |
| SaveProfile, TestProfile, ApplyProfile | Compare configuration revision, preview affected sandboxes and report DNS, routing, TLS, enforcement and authentication independently. No implicit hot updates. |
| StoreSecret, ListSecretRefs, RevokeSecret | Use a dedicated write channel. Return only metadata, scope and affected references. Never serialize raw values into snapshots. |
| CheckEnvironment, ExportDiagnostics | Read-only checks by default. Return location, timings and correlation IDs. Preview and redact bounded exports. Require explicit authorization for paid checks. |
| OpenDisplay, GrantInput, ReleaseInput, CloseDisplay | Issue separate viewing and input grants scoped to owner, target, sandbox and session. Expose no host navigation or clipboard bridge. |

**Mutation identity.** A fresh requestId traces one attempt. Retain one
idempotency key for a single user intent, including create, transfer, start,
cancel and delete. Before effects, persist the key with owner, target, action,
canonical inputs and operationId. A matching retry returns the same operation.
Different inputs under the same key return CONFLICT. A new intentional run
requires a new key. A sessionId identifies the execution or display across
attachments. A lost reply never authorizes a second paid request.

**Events.** Journal operationId, sessionId when present, monotonic sequence
per target and journal generation, UTC time, event type and redacted payload.
Read a snapshot at a watermark, then replay strictly after it. Deduplicate
old events. On gaps, generation changes or expired history, request a new
snapshot. Bound replay by bytes and age. Keep raw terminal bytes and frames
outside the journal. Use flow control, mark truncated output and discard
obsolete frames. Queue sizes and retention thresholds await measurements.

**Errors.** Include code, retryable, requestId, operationId if allocated,
location and a safe recovery hint. DENIED, INVALID_INPUT, UNSUPPORTED and
POLICY_UNAVAILABLE block execution. OFFLINE and UNKNOWN_OUTCOME require
reconciliation before retry. Never infer success from display text.

## Recovery rules

| Event | Authority and recovery |
| --- | --- |
| Duplicate click or lost creation reply | Controller looks up the intent and reconciles the exact resource ID and ownership labels. Never clean by name prefix. |
| Window close, reload or display loss | Revoke input and detach the view. The controller retains tasks and TTL. Restore from a snapshot, then attach explicitly. Stop and cancel remain distinct. |
| Controller restart | Load the journal and verify target identity, labels and actual state. Reattach only to a verified live supervisor. Preserve ambiguous resources and report unknown outcomes. Never replay commands, key presses or charges. |
| SSH loss on a future target | Mark the last snapshot stale and read-only. Verify the host key and version again before inspecting remote IDs. Require target confirmation for cancellation, stop or removal. |
| Policy or runtime failure | Block startup or suspend affected work, preserve files, revoke grants and reconcile partial allocations. Do not switch to privileged execution, host networking or a weaker profile. |

## Embedded desktop work

Choose a restricted [RFB](https://www.rfc-editor.org/rfc/rfc6143) stream
inside an authenticated controller transport. A guest-only display endpoint
connects through the execution adapter. No published VNC port. RFB provides
frame updates and pointer and key events. WebRTC adds signaling and media
negotiation. A browser-based VNC viewer would add a web surface.
The [local implementation and measurements](0014-private-desktop.md) cover
the restricted profile on one supported ARM64 target.

1. [Display transport and runtime #29](https://github.com/sunerien/fencel/issues/29).
   Validate pixel format, dimensions, rectangle bounds, encoding and decoded
   byte budget before allocation. Limit queued frames and request a full
   refresh after resize or reconnect. Retain browser sandbox protections.
2. [Viewer and input authorization #30](https://github.com/sunerien/fencel/issues/30).
   Start read-only. Permit one input holder, map coordinates against the
   current frame and release all keys on focus loss, expiry or disconnect.
   Reject stale frames, replay and cross-session input.
3. [Clipboard, recording and transfers #31](https://github.com/sunerien/fencel/issues/31).
   Disable clipboard messages in both directions, recording, drag and drop
   and file extensions. Use only #8 and #25 for reviewed transfers. Never
   persist frames or include them in diagnostics. External OS capture is
   outside this guarantee.

## Acceptance boundary

The selected local route passed the [limited experiment](../../experiments/adr-0001/README.md).
That experiment did not test a signed installation, a real interactive Linux desktop,
production controller restart, remote hosts, provider login or safe execution
of arbitrary hostile workloads. The online profile requires verified
enforcement in #10 including direct IP, private destinations, IPv6, DNS, UDP,
redirects and gateway loss. Neither proxy configuration nor a Docker internal
network establishes that policy. Reject unsupported modes. Record any change
to this decision in a superseding ADR after review.
