# Local lifecycle development

The default [GUI Alpha](gui-alpha.md) stays in mock mode. This opt-in build
uses an explicitly selected Linux ARM64 Docker Engine and a verified local
image to start an offline session service. It exercises the lifecycle
in [issue #7](https://github.com/sunerien/fencel/issues/7).
[Reviewed file transfers](workspace-transfers.md) and
[Mac network diagnostics](adr/0013-network-preflight.md) support direct,
offline, HTTP and HTTPS proxy checks. Use **Network settings** for a
revision-specific HTTPS proxy key. The native dialog confirms each use.
An opt-in [API status gateway](adr/0003-status-gateway.md) lets a running
workspace request one credential-free check through the controller.
A separate [HTTPS GET policy](adr/0004-local-egress.md) allows a single
reviewed request to one exact registry or user destination per grant.
The optional settings panel can test a saved route without granting the guest
network access. [Keychain references](adr/0005-local-credentials.md) support an
explicit offline delivery check. A separate [Claude API profile](adr/0007-claude-messages.md)
enables individually approved paid messages. A distinct [Claude Code profile](adr/0008-claude-code.md)
supports the interactive CLI. The optional local [Linux desktop](adr/0014-private-desktop.md)
opens in its own CPUI window. The prototype and mock mode cannot grant access.

The **Hosts** settings also support a [verified SSH target](adr/0009-ssh-hosts.md).
Launch with a working local engine. Only the Development template and offline
workloads are available over SSH. A separate model access check runs on the
selected host. Use Local for Keychain, Claude Code and API conversations.

## Navigation and recovery

The local build uses the [navigation walkthrough](navigation.md) for first
launch, settings, per-sandbox tabs and read-only recovery. Use **Sandboxes**
to return to the list and **Open** with the workspace ID to inspect one row.

## Launch

When both engine variables are absent, run
`cargo run --locked --offline --features local-runtime -- --local` and
review the engine paths in the native dialog. The default action is
**Cancel**. Choose only a trusted installation with a running Linux ARM64
engine and an actual local Unix socket. Each selection lasts one launch.

| Choice | Docker CLI | Unix socket |
| --- | --- | --- |
| Kiri | `/Applications/Kiri.app/Contents/Resources/bin/docker` | `~/.kiri/run/docker.sock` |
| Docker Desktop | `/Applications/Docker.app/Contents/Resources/bin/docker` | `~/.docker/run/docker.sock` |

A preset identifies candidate paths. Its presence says nothing about the
installed engine, image store or isolation capabilities. Fencel never
chooses an alternative after a failed check. An existing journal stays
bound to its original socket and engine ID. Reopen on the original engine
to recover those workspaces.

For other installations, supply both absolute paths. Setting either variable
suppresses the chooser, including when a value is missing or invalid.
Do not point the socket at a remote forwarding service. For example, use
the following commands with Kiri.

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

1. Check the target in the header. Choose Studio or Scratch and a template.
   Development and an empty offline workspace are the defaults. Choose
   **Advanced** for limits, tools, dotfile policy and key references.
   Use **Network settings** to select a different profile. An SSH target
   supports offline Development only. Changing targets clears the draft.
2. Choose **Review sandbox** or **Project copy** and **Choose folder**.
   Check the host, sandbox ID, image policy, resource limits, profile and
   credential scope. For a copy, review the [source and skipped entries](workspace-transfers.md#copy-during-creation).
   **Edit configuration** drops the review. No project script or paid
   session starts automatically.
3. **Create sandbox** uses the reviewed ID once. The controller reserves
   the slot, verifies the installed image, creates private storage and
   starts compute. It checks the mount policy, UID/GID, loopback-only
   interface, read-only root and cgroup limits. It requires all nine Linux
   egress denials and verifies any selected gateway before Running.
   Progress shows actual journal stages and elapsed time. A missing or
   mismatched image requires operator installation and a fresh review.
4. Check **Overview**, then enter **Terminal** or **Files**.
   For a running local Desktop sandbox choose **Open desktop**. The view
   expires in four minutes. **Allow input** lasts up to 60 seconds.
   **Release input** or Esc stops control. A fresh attachment is read only.
   Use Dillo for local static pages and the main **Files** tab for transfers.
   **Resources** shows target measurements, remaining time and active work.
   New compute exits at the first of **Stop**, five minutes of inactivity
   or the 15-minute creation deadline. Closing the window leaves the guest
   supervisor running. **Refresh** reconciles the engine with the journal.
5. **Stop** reviews the sandbox ID, target, active commands and API
   streams. An unknown count means work may still be in progress.
   **Keep running** cancels. **Confirm stop** ends compute and its
   sessions after a fresh check. Unsaved work can be lost. Files in the
   workspace remain available.
6. Choose **Remove compute · Keep files** for one stopped sandbox or
   **Preview cleanup** for the selected host. Review the IDs, ownership and
   retention scope. **Confirm compute cleanup** removes matching containers
   by full ID. The retained volume keeps its own ID. Reusing a slot creates
   a new empty workspace. Use **Files & export** on the retained ID to recover
   results. See [limits and recovery](adr/0010-resource-limits.md).
7. **Review deletion** requests a one-use preview for that retained volume.
   **Keep files** cancels it. **Confirm permanent deletion** expires after
   30 seconds. The controller rechecks ownership before removing the exact
   named volume. A crash during deletion requires inspection. The controller
   never replays a purge.

If a request times out, reconnect or reopen and find the original ID in
the list and **Events** before choosing another action. Correlate the
request number with **Diagnostics**. A review expires after three minutes
or a change to its host or journal. An accepted operation can continue
after the window closes. See [lifecycle recovery](adr/0012-lifecycle-recovery.md)
for interrupted creation, uncertain ownership and cleanup.

## Settings

Use **Settings** to configure a host or return to the next sandbox without
editing a configuration file.

1. **Hosts** lists saved SSH aliases. Check the active host in the header.
   Verify a new
   fingerprint independently, then choose **Test host**. **Use host**
   switches the target. The SSH host has its own offline-only profile and
   separate connection check. **Use Local** returns to this Mac.
2. In **Network settings**, choose a route. Enter only a proxy origin.
   The editor masks input and displays the parsed address separately.
   Use **Test on Mac** on a diagnostic route to check connectivity.
   Editing makes the earlier result stale. **Check remote support** checks
   compatibility only. The remote connection test runs under **Hosts**.
3. Review any sandbox IDs that will keep the old revision. **Save revision**
   creates an immutable local profile without testing it. **Use for next
   sandbox** returns to creation. Running sandboxes keep their policy.
   On a version conflict, reload and compare the current revision before
   reapplying edits. No previous profile is overwritten.
4. **Credentials** manages separate Keychain references per workspace
   slot and role. Check the affected profiles and sandboxes before replacement
   or revocation. Enter values only in the native secure dialog. The view
   receives reference metadata. Remove the original key at the provider
   separately. **Back to sandboxes** returns to the wizard.
5. Select the saved route and matching template, then **Review sandbox**.
   A successful check never authorizes a model request. See the
   [network guide](adr/0013-network-preflight.md) for HTTPS proxy keys.

## Diagnostics

Open **Diagnostics** on the dashboard or from Network settings or Hosts.
Check the selected engine, review failures and choose **Preview report**
before saving a local copy. See the [diagnostics guide](adr/0011-diagnostics.md)
for connection tests, redaction, file retention and recovery.

## Commands and terminals

Use **Terminal** on a running sandbox created with this build. Recognized legacy
supervisors lack session counts. Their stop review shows an unknown count
and still checks ownership and the running instance. Create a new sandbox to
use the session service. Imported files never start commands automatically.

- **Run command** takes a JSON argument array. Try `["pwd"]` or
  `["printf", "%s", "a b; $(literal)"]`. Enter a directory under
  `/workspace` and optional finite stdin. Separate streams are the default.
  Toggle **Separate streams** to use a PTY with merged output instead.
  The deadline button switches between 60 and 600 seconds. The sandbox
  stops at its absolute deadline even when a command is running.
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

## Interactive Claude Code

Check the host in the pinned header, the slot, hexadecimal sandbox ID,
last known runtime state and profile before entering anything. **Manage
key** opens the Code reference for this slot. **Network settings** shows
its revision. **Diagnostics** checks prerequisites. A profile change
applies to a new sandbox. Real accounts and live model access remain
unverified. Subscription and OAuth login are unsupported.

1. Build the [assistant image](../runtime/README.md) with Bash. Older
   assistant workspaces can still be inspected and exported. Create a
   new sandbox to start Code.
2. Under **Credentials**, choose Studio or Scratch and **Claude Code key**.
   Store a dedicated, quota-limited API key using the native Keychain
   dialog. Skip **Review delivery**, which tests a separate offline path.
   This Claude Code profile excludes subscription, browser login, OAuth callbacks and SSH.
3. In **Network settings**, choose **Direct**, **System CA**, one attempt
   and **Claude Code**. Save the revision and choose **Use for next sandbox**.
   Select the matching workspace and **Assistant**. Create the sandbox,
   then [import a reviewed copy](workspace-transfers.md) of a trusted project.
4. Open **Claude Code** on its row. Leave settings empty or enter only
   `{"language":"English"}` or `{"language":"Chinese"}`. Choose **Review
   Claude Code**. Verify the key fingerprint and project before **Approve
   paid session**. This grants the sandbox up to eight paid requests over
   ten minutes, within the sandbox lifetime. The cost depends on model and
   usage. Workspace processes can spend the same grant.
5. Use the arrow buttons and **Enter** to select a theme, approve the
   disposable local key and read the security notice. Trust the workspace
   only after review. Never enter a real secret or follow login links in
   the terminal. Use **Send** to stage text in the CLI, then **Enter** to
   submit. Check each proposed edit and command before approving it.
6. **Detach** or close the window to leave the session running. Reopen
   **Claude Code** and select the existing entry. If the screen is incomplete,
   resize or press **Ctrl-L** for a redraw before responding. No input is
   replayed. Use `/exit`, **Cancel process** or **Stop** to end access.
   Process status and exit codes describe the CLI. Check its visible
   output for model errors. The session entry remains under **Claude
   Code** even after compute stops, when only recorded outcomes remain.
   Preview the files before export. A new session needs fresh compute.

Use the input field to compose Chinese text. Preedit text stays in the
view. **Paste** stages a single line for review, up to 800 UTF-8 bytes.
Controls and directional overrides are refused. **Ctrl-C** interrupts the
foreground task. **Cancel process** requests termination and waits for
the controller. Neither operation refunds charges.

If review fails, check the workspace key, Keychain access and the image ID.
After a 401, replace an invalid or expired key. For 403, verify model and
account access. For network denial, check direct Mac DNS and TLS. Stop the
sandbox and check prior charges before starting over. Revoke a compromised
key at the provider and remove its local reference. See [ADR 0008](adr/0008-claude-code.md)
for retention and the limits of offline verification.

## Independent Claude API

The message panel uses a different key from the terminal. Check the host,
slot, sandbox ID and profile before entering a message. Use **Manage key**
for the Independent API reference and **Diagnostics** for connection or
permission failures. The local fixtures verify behavior without provider
access. Live account, model compatibility and actual charges are unverified.

1. In **Credentials**, choose Studio or Scratch and **Independent API**.
   Use the native Keychain prompt to store a dedicated API key. The
   separate **Review delivery** action checks offline guest delivery.
   Skip that action for messaging.
2. Under **Network settings**, select **Direct**, **System CA**, one
   attempt and **Claude API**. Choose **Save revision**, then **Use for
   next sandbox**. Create the sandbox in the matching workspace. Existing
   profiles keep their original permissions.
3. Open **Claude API** on that sandbox. Enter a model ID available to
   your account. Click the token and duration buttons to choose limits.
   Write one message. Optionally enter the name of one small UTF-8 file
   directly under `/workspace`. Only simple names ending in `.txt`,
   `.md`, `.rs` or `.py` are accepted. The file limit is 512 bytes.
4. Choose **Review message**. Check the workspace, destination, key
   fingerprint, model, limits and complete text including any file.
   **Send paid request** sends this snapshot once and can incur charges.
   The token limit does not guarantee a spending limit. No automated
   retries, previous messages or terminal context are included.
5. **Stop generation** requests cancellation. Wait for a final status.
   Generation can finish while cancellation is pending. **Detach** or
   closing the window leaves the bounded request running. Reopen
   **Claude API** on the same sandbox and choose the original session.
   Check its session ID, request ID, usage, result and partial text.
   **Earlier**, **Later** and **Latest** page through long replies.
   Markdown, HTML and links are inert text.
6. A lost response may still be billable. Check the account before a
   retry. **Review retry** appears for an incomplete response while the
   original draft is available in that view. It reads any selected file
   again and opens a new preview. Only **Send paid request** authorizes
   another charge. After detaching, enter a fresh message.
7. **Export reply** previews one text file from private history. Select
   a Mac folder and confirm the [reviewed export](workspace-transfers.md#export-and-cancellation).
   This works after stop or compute removal while the volume is retained.
   The file contains only the response, including any text the model
   echoed. Separately, **Save to workspace** creates
   `/workspace/claude-<session-id>.txt` on running compute without
   overwriting an existing file.

Local history includes response text in private, unencrypted session
files. Keep the state directory private. Stopping the sandbox cancels
active generation and keeps this history. Confirming permanent workspace
deletion also removes the local replies. Copies and provider records
have their own retention. See [ADR 0007](adr/0007-claude-messages.md)
for partial results, credential handling and limits.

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
  A pending stop can resume after verification on the local engine.
  If removal was interrupted, refresh and review any surviving compute again.
- Restarted means the container start timestamp changed. Oom and Missing
  reflect an engine-reported OOM or absent container. The endpoint warning
  indicates a possible daemon or socket forwarder restart. Restore the
  original connection and refresh before retrying. A transparent daemon
  restart can leave both the endpoint and guest unchanged.
- For a live JSON sample, close the controller and run
  `target/debug/fencel --inspect` with the selected engine. Compare
  `recorded` with `observed`. On nonzero exit, inspect `error` and
  keep the previous journal. See [ADR 0012](adr/0012-lifecycle-recovery.md)
  for the schema, interruption cases and limits.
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
run the lifecycle, execution, transfer, credential, Code, API and gateway tests against disposable
resources. The resource test deliberately restarts one of two disposable
containers during a cleanup review. The credential tests need permission to create a temporary
macOS Keychain. They do not open the user's login Keychain.

```sh
cargo test --locked --offline -p fencel --all-features local:: -- --ignored --nocapture --test-threads=1 --skip local::remote::tests::live_ssh
```

Run the [disposable SSH test](adr/0009-ssh-hosts.md#verification) separately
with its own agent and guest.

These tests drive the CPUI controls offscreen, reattach to existing compute,
read a synthetic file through a read-only volume mount and verify egress
denials on two workspaces with different policies. They use no provider keys.
After interrupted tests, inspect the exact IDs and ownership labels before
cleanup. Do not prune unrelated Docker resources.
