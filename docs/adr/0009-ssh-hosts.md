# ADR 0009 — Manage a trusted Linux host over SSH

Proposed for [#15](https://github.com/sunerien/fencel/issues/15). This extends
[ADR 0001](0001-local-sandbox.md). It uses the merged lifecycle, reviewed
file copies, isolation checks and session protocol. The [Linux desktop](0014-private-desktop.md)
remains local only. The local engine remains the startup
target. No new daemon or cloud provisioning is required.

## Decision

| Option | Assessment |
| --- | --- |
| Public HTTP control | Rejected. It would expose an administration endpoint and require another authentication and lifecycle system. |
| Docker over verified SSH | Selected. OpenSSH forwards a controller-private Unix socket to the target socket. The existing Docker client, identity checks and file protocol work unchanged across this boundary. |
| Minimal remote CLI RPC | A restricted agent could enforce narrower privileges. Installing, upgrading and authenticating that agent adds a second deployment and recovery protocol. Revisit for less trusted environments. |

[Docker over SSH](https://docs.docker.com/engine/security/protect-access/)
protects transport. [Docker administration](https://docs.docker.com/engine/security/)
can grant full host control. Use a dedicated, trusted machine and account.
The host operator can see guest files, commands, results and network checks.
Do not use shared or untrusted hosts. Fencel never runs sudo, changes SSH
or firewall policy, opens a Docker TCP listener or manages a VPN.

## Setup

1. Follow [Launch](../local-runtime.md#launch) on an Apple Silicon Mac.
   Prepare a Linux ARM64 host with an Ed25519 host key, public-key access,
   SSH stream-local forwarding, Python 3.10+ at `/usr/bin/python3`, cgroup v2
   and access to `/var/run/docker.sock`. The Docker client and server must
   negotiate a compatible API. The server must advertise 1.41 or newer
   in the 1.x series. Load the exact Development image from the
   [catalog](../../runtime/templates.json). Verify the config ID with
   `docker image inspect --format '{{.Id}}' IMAGE` on the target.
   A containerd image store reporting a manifest ID instead of that config
   ID fails this check. Use a compatible engine with a verified image.
2. Load the selected SSH identity into a dedicated agent before launch.
   The controller passes only the agent socket and a fixed PATH to
   [OpenSSH](https://man.openbsd.org/ssh_config). It uses explicit host,
   login and port fields. A resolvable DNS alias works. User SSH config
   aliases, jump commands, password entry, private key paths, SSH connection
   sharing, agent forwarding and X11 forwarding are disabled. This excludes
   arbitrary configuration commands and identity discovery from the GUI.
3. Under **Hosts** choose **Add SSH host**. Enter a unique alias, hostname
   or IP, port and user. **Review host key** obtains an untrusted candidate.
   Compare the full SHA-256 fingerprint independently, for example with
   `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` at the server console.
   Only then choose **Confirm verified key** within two minutes. A different
   operation invalidates the review. A scan alone never authenticates a host.
   A catalog change during review also invalidates confirmation. Reload
   the alias and verify it again. Leaving the form discards unsaved inputs.
4. **Test host** validates the pin, permissions, platform, API, image and
   any existing journal binding. It runs a disposable Development container
   with a temporary workspace and no project mounts. It checks the guest
   UID, read-only root, writable workspace, loopback-only network and
   effective CPU, memory and PID limits. Extra interfaces, even unused
   tunnel devices created by the kernel, fail the network check.
   **Cancel check** stops the local worker and discards the result. A
   container already launched can complete independently with `--rm`.
   **Use host** binds the engine ID and reconciles the target journal.
   It skips the disposable test. Real creation still verifies isolation.
   Check the SSH alias in the header before **Open sandboxes**. Choose
   **Create sandbox**, **Terminal** or **Files & export** as on the Mac.
   Development workloads keep the same 15-minute lifetime, UID, CPU,
   memory, PID, read-only root and network isolation checks. Use only trusted
   inputs. The [copy policy](../workspace-transfers.md) applies in both
   directions. The target never mounts the Mac project.
5. To change an address or rotate a key, switch to **Use Local**, select
   the saved alias, choose **Edit** and verify the new fingerprint. Stop if
   the change is unexpected. An engine replacement requires a new context.
   Recover outstanding work on the original engine.

Each connection uses a fresh private directory for the pin and socket.
Strict host key checks remain enabled during authentication, even if the
endpoint changes after the scan. The controller sends fixed host programs
and structured data on stdin. User commands enter the sandbox as argv
through the [execution service](0006-local-execution.md). Closing the link
does not stop the sandbox. Normal shutdown removes the private socket and
pin. A hard crash can leave a private temporary directory.

## Target networking

A blank target proxy selects direct access. An optional HTTP proxy has the
form `http://host:port`. Credentials in the URL, loopback and unspecified
addresses are rejected. The target checks the resolved addresses again.
**Check model access from host** explicitly requests one credential-free
HTTPS GET to `api.anthropic.com/v1/models` from the verified host with its
system trust store. A 401 can demonstrate connectivity. A 407 indicates
proxy authentication is required. There is no automatic retry or fallback.
This test grants no workload egress. No Mac profile, private CA, proxy
password or Keychain item is sent. Authenticated proxies, paid operations
and arbitrary port forwards are outside this remote profile.

## Failure and recovery

- The private host catalog lives at `~/.fencel-local/hosts.json`. Each
  `host-<id>` directory contains a separate engine-bound journal. Protect
  these files and host settings as private data. Never attach them, SSH logs,
  terminal output or previews to public reports. Public errors contain fixed
  categories. The controller discards SSH stderr after classification.
- Every GUI request carries a context. A switch clears outstanding reviews.
  The controller records resource and operation IDs before mutations.
  On **Stale**, reconnect to observe the existing resources. Inspect the
  terminal session ID for a running or completed process after a lost reply.
  Check the last transfer receipt and browse results before another import.
  An interrupted upload before commit leaves the published tree untouched.
  After commit a lost reply leaves the outcome unknown until inspection.
- A pending stop or removal needs target evidence before success. Refresh
  never replays a create, session launch, paid request or purge. It can
  quarantine unhealthy compute using the existing readiness cleanup.
  If the target still shows the old state, review it before requesting
  another stop or removal. Keep the original journal if recovery fails.
- **Review removal** shows last known resource IDs and phases. **Remove
  alias only** disconnects and archives that entry locally. It leaves
  remote compute and volumes in place. Select the removed alias, choose
  **Restore alias**, then **Use host** to recover. The catalog holds eight
  entries including recovery records. Export results before separately
  approving permanent volume deletion.

## Verification

Run the [local checks](../local-runtime.md#local-checks). For the additional
live test, use a disposable Linux ARM64 VM with no Mac home mount, an
isolated test agent and a loopback-only SSH listener. Set
`FENCEL_DOCKER_BIN`, `FENCEL_TEST_USER`, `FENCEL_TEST_PORT` and
`FENCEL_TEST_PIN` (the SHA256 fingerprint from the VM console).
Leave `FENCEL_TEST_PROXY` unset to skip model diagnostics or set it only
to an isolated guest HTTP fixture that returns 407 to CONNECT and never
forwards the request.

```sh
cargo test --locked --offline --all-features local::remote::tests::live_ssh -- --ignored
```

The test drives CPUI host management, verifies the independent pin,
checks the disposable isolation result without switching hosts, kills
the tunnel during upload, reconnects to existing compute, reads a session
after controller restart and checks literal paths and arguments. It then
stops and removes compute, restores the archived alias, exports the retained
files and purges only the test volume. Inspect the disposable engine for
remaining compute and volumes before destroying the VM. Use the local
fixtures for version, route, permission and timeout failures.
