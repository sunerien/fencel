# Fencel GUI Alpha development build

[Issue #5](https://github.com/sunerien/fencel/issues/5) · [Architecture](adr/0001-local-sandbox.md) · [Threat model](security-v1.md)

For the opt-in Docker lifecycle build, see [Local lifecycle development](local-runtime.md).

## Launch on macOS

Install the Xcode command line tools and Rust through rustup. Run these
contributor commands from the repository root. Rustup reads the pinned
[toolchain](../rust-toolchain.toml). Cargo uses the shared lockfile.

```sh
cargo run --locked
```

The first window should show **MOCK MODE**, the connected controller
version, configuration version, offline profile, mock model reply and a
request number. The service checks actual access to its private state
directory and validates settings and saved state. The mock model answers
a fixed probe. Nothing checks Docker readiness or reaches a provider.

1. Select **Development** or **Claude Code** on an ARM64 Mac. Inspect
   the [template](../runtime/README.md), tool versions and reference digest.
   Select **Create sample**. Simulated download, verification, extraction
   and startup precede workspace preparation and model readiness.
   **Cancel pull** releases the current mock reservation. **Retry pull**
   starts a new attempt after cancellation or a failed digest check.
   The GUI never downloads an image or allocates Docker resources.
2. Close the window during creation. The controller finishes the accepted
   operation, saves progress and exits. Launch again to see the same
   operation. If the first controller still holds the lock, wait briefly
   and select **Retry connection**.
3. Select **Refresh** to fetch a snapshot followed by events after its
   sequence number. A new request number identifies each call. The sample
   persists across launches. No action is automatically resubmitted.

The [bilingual interaction prototype](../prototype/README.md) remains
available with `cargo run --locked -p fencel-prototype`. The new client
has an English first screen and one local sample per user. Both builds
exclude actual execution, container access, file transfer and secret entry.

## Settings and recovery

The controller creates `~/.fencel-alpha` with owner-only access. Its
optional `settings.json` accepts the following defaults.

```json
{"version":1,"workspace":"studio","network":"offline"}
```

Version 1 accepts only `studio` or `scratch` as logical workspace names.
Neither resolves to a project path. Only `offline` is supported. Settings
are read-only to the service. Back up the file before editing it.
New settings apply before creation. An existing `sandbox.json` keeps the
settings captured at creation, owner and up to seven ordered events for
the current attempt. Earlier three-event samples without templates remain
readable. Back up the original state before upgrading.
Files must be regular, singly linked, owned by the user, at most 4096 bytes
and not writable by other users.

| Code | Recovery |
| --- | --- |
| INVALID_CONFIG or INCOMPATIBLE | Preserve the original. Correct the settings or move them aside to use defaults. For a protocol mismatch, relaunch with matching binaries. |
| INVALID_STATE or DENIED | Check ownership and directory permissions. Preserve the state file and restore a verified backup if damaged. Never widen permissions. |
| UNAVAILABLE | Check for another controller or a storage failure. If the private channel is gone, close the view and launch again. |
| CONFLICT or SNAPSHOT_REQUIRED | Refresh and inspect current ownership and progress before acting. |
| INVALID_INPUT | Use the supported client and schema. Unknown calls, arbitrary paths and unexpected fields are rejected. |

For a clean demo, quit the client, wait for the controller to exit and
move the private directory to a secure backup location. Keep backups
private. To roll back, preserve new state separately and restore the
corresponding pre-upgrade backup. Older clients cannot read pull events.

## Control contract

- The controller starts the same executable as a separate view with
  a minimal environment. A private inherited Unix datagram socket carries
  bounded JSON messages. There is no listener. Each view receives a fresh
  random grant, owner, target and protocol version. A request repeats
  this binding with a channel-local requestId and one typed action.
  Unknown senders, mismatched owners and unsupported fields fail closed.
- Capabilities include Snapshot, Subscribe, CreateMock and ManageMockPull. Subscribe
  reads a bounded delta after the supplied watermark. The client polls
  while work is active and refreshes on demand when idle. After disconnect,
  the next launch starts with a snapshot. A sequence gap requires refresh.
- Replies include serviceVersion, targetId, requestId, optional operationId,
  errorCode and retryable. The report carries operation status, capabilities,
  settings and probe metadata. Each event has an operationId, sequence,
  UTC timestamp in milliseconds and typed payload. Errors exclude parser
  text, raw requests, paths and credentials. Invalid envelopes without a
  usable correlation ID receive zero.
- The owner, local mock target and single creation slot identify one intent.
  Repeated creation returns the current operation. Changing the workspace
  or selected template conflicts. Cancel and retry require the current
  attempt ID. Retry advances the event sequence and drops old history.
  A cursor older than the retained window requires a fresh snapshot. The controller commits a private file by atomic rename before
  acknowledging a mutation. It recovers pending mock work on reattachment.
- SecretRef can only indicate absence. The Session probe cannot receive
  user text. A future secret entry channel must be distinct from view
  queries. No navigation, host shell or terminal RPC is available. This
  unsigned development build does not isolate a compromised process
  running as the same OS user. Signed activation, OS restrictions and
  real workload controls remain prerequisites for privileged operations.

### Reserved mutations

Only mock creation and pull controls are implemented. Under ADR 0001 each future mutation
needs a durable operationId bound to owner, target, action, intent key
and canonical inputs. A matching retry returns the original outcome.
Reject changed inputs under the same key. Reconcile unknown outcomes
before allowing another attempt.

| Action | Inputs bound to the intent | Duplicate behavior |
| --- | --- | --- |
| Stop | Sandbox ID and runtime generation | Observe the original stop. Preserve the workspace. |
| Import or export | Direction, workspace revision, approved manifest and destination grant | Return the committed transfer result without a second copy. Require a new preview for changes. |
| Execute | Sandbox, session, approved request and policy revision | Reattach to the existing execution. Never repeat a command or charge. |
| Cancel | Exact operation or session and generation | Return the terminal outcome without signaling a replacement task. |

## Verify

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
python3 -I -B experiments/adr-0001/run.py
cargo test --workspace --locked
cargo build --workspace --locked
```

The CPUI tests drive offscreen controls in a separate process, including
close during creation, recovery, progress delivery and incompatible settings.
The tests use disposable directories. The [live ADR experiment](../experiments/adr-0001/README.md)
remains optional and separate from CI.
