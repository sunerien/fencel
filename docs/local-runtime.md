# Local lifecycle development

The default [GUI Alpha](gui-alpha.md) stays in mock mode. This opt-in build
uses an explicitly selected Linux ARM64 Docker Engine and a verified local
image to start an offline session service. It exercises the lifecycle
in [issue #7](https://github.com/sunerien/fencel/issues/7).
[Reviewed file transfers](workspace-transfers.md) and
[Mac network diagnostics](adr/0002-local-network-profiles.md) are available.
An opt-in [API status gateway](adr/0003-status-gateway.md) lets a running
workspace request one credential-free check through the controller.
A separate [HTTPS GET policy](adr/0004-local-egress.md) allows a single
reviewed request to one exact registry or user destination per grant.
The optional settings panel can test a saved route without granting the guest
network access. [Keychain references](adr/0005-local-credentials.md) support an
explicit offline delivery check. Desktop access, model
generation and authenticated provider calls remain disabled.

## Launch

Use a trusted Docker CLI and local Unix socket. Review the selected paths
before starting the controller. This example is for Kiri on Apple Silicon.
The socket must be a real socket at the supplied absolute path. Do not point
it at a remote forwarding service.

```sh
export FENCEL_DOCKER_BIN="$HOME/.kiri/bin/docker"
export FENCEL_DOCKER_SOCKET="$HOME/.kiri/run/docker.sock"
cargo run --locked --offline --features local-runtime -- --local
```

The build expects dependencies in Cargo's local cache. The selected
[template](../runtime/README.md) must already exist in that engine with
the exact config ID recorded under
`localConfigDigests` in the [catalog](../runtime/templates.json).
A different builder may produce a different ID. Review the image,
build receipt, scan and SBOM before changing the catalog. This controller
never pulls an image or resolves a tag.

1. Choose Studio or Scratch and an image. **Create sandbox** reserves the
   slot, creates a private named Docker volume and starts the task. The
   controller checks the mount policy, UID/GID, loopback-only interface,
   read-only root and actual cgroup limits. It requires all nine Linux
   egress denials and verifies any selected gateway before showing Running.
2. The task exits after 15 minutes or on **Stop**. Closing the window
   does not signal the guest. Relaunch with the same parameters to inspect
   it. **Refresh** reconciles the selected engine with the local journal.
3. **Remove compute · Keep files** removes a stopped container by its full
   ID. The retained volume keeps its own ID. Reusing a slot creates a new
   empty workspace. Use **Files & export** on the retained ID to recover results.
4. **Review deletion** requests a one-use preview for that retained volume.
   **Keep files** cancels it. **Confirm permanent deletion** expires after
   30 seconds. The controller rechecks ownership before removing the exact
   named volume. A crash during deletion requires inspection. The controller
   never replays a purge.

## Commands and terminals

Use **Terminal** on a running sandbox created with this build. Legacy idle
containers can be stopped and removed normally. Create a new sandbox to
use the session service. Imported files never start commands automatically.

- **Run command** takes a JSON argument array. Try `["pwd"]` or
  `["printf", "%s", "a b; $(literal)"]`. Enter a directory under
  `/workspace` and optional finite stdin. Separate streams are the default.
  Toggle **Separate streams** to use a PTY with merged output instead.
  The deadline button switches between 60 and 600 seconds. The sandbox
  still stops 15 minutes after it starts.
- **Open shell** explicitly launches `/bin/sh -i` with a PTY. Type or
  paste a single line, review it and choose **Send** or **Enter** to append
  a newline. Check the selected dimensions with `stty size`. **Ctrl-C**
  sends the terminal interrupt character. **Cancel process** ends the tree.
- **History** expands retained text. **Copy** puts that stream's retained
  plain text on the Mac clipboard. Programs cannot request clipboard access.
  Never enter secrets here. Use a fresh sandbox for credential checks.
- Both modes continue on **Detach**, window close and controller loss.
  Go back to **Terminal** and select the original session ID under **Recent
  sessions** to inspect it. After a transport error, refresh the dashboard
  first. Never start a replacement until you have checked the original
  outcome and any changes to files. A missing acknowledgment is ambiguous.
- Stopping compute ends all sessions. Final status is available only if
  observed before shutdown. The controller records metadata in
  `~/.fencel-local/sessions-<sandbox-id>.json`. Read the latest entry with
  `jq '.entries[-1]' FILE`. Session output is ephemeral. See the
  [execution contract](adr/0006-local-execution.md) for limits and recovery.

## State and recovery

The private controller owns a directory lock and writes
`~/.fencel-local/lifecycle.json` by atomic rename. This schema is separate
from mock state. Scripts can read the snapshot without opening a Docker
socket, for example with `jq '{seq, items, events}' ~/.fencel-local/lifecycle.json`.
Treat the journal as private. It records the last observation. It cannot
establish current runtime state on a disconnected target.

- The controller binds the engine ID and socket path to the local owner.
  The view receives a fresh private grant and bounded snapshots over an
  inherited socket. Each mutation requires the current generation and
  sequence. Progress updates carry operation and resource IDs.
- An interrupted start reconciles the exact container and ownership labels.
  A created but unstarted container can be removed without deleting its
  volume. Unknown ownership or lost connectivity blocks dependent actions.
  Stopping and removing compute can resume after verification.
- Restarted means the container start timestamp changed. Oom and Missing
  reflect an engine-reported OOM or absent container. A daemon restart
  with unchanged identity and unchanged guest timestamp is indistinguishable
  from a brief outage. Refresh after restoring the original connection.
- On an invalid journal or failed write, quit, preserve the state directory,
  and compare a private backup with the actual engine and resource IDs.
  Restore the last compatible journal only after verifying ownership.
  Never clear a volume or restore older workspace contents as part of
  journal repair. Unknown schema versions are rejected without rewriting.
- This first schema keeps 12 recent events, at most 12 outstanding resources
  and 64 total creation IDs including tombstones. Larger histories, schema
  upgrades and volume quotas need further work. Only run reviewed code.
  The unsigned view has no production OS
  isolation. See the
  [security policy](security-v1.md) before expanding the workload.

## Local checks

```sh
python3 -I -B -m unittest discover -s runtime
cargo test --workspace --locked --offline --all-features
cargo clippy --workspace --locked --offline --all-features --all-targets -- -D warnings
```

With the explicit environment above and both verified local images available,
run the lifecycle, execution, transfer, credential and gateway tests against disposable
resources. The credential tests need permission to create a temporary
macOS Keychain. They do not open the user's login Keychain.

```sh
cargo test --locked --offline -p fencel --all-features local:: -- --ignored --nocapture --test-threads=1
```

These tests drive the CPUI controls offscreen, reattach to existing compute,
read a synthetic file through a read-only volume mount and verify egress
denials on two workspaces with different policies. They use no provider keys.
After interrupted tests, inspect the exact IDs and ownership labels before
cleanup. Do not prune unrelated Docker resources.
