# ADR 0011 — Local diagnostics and reviewed reports

## Decision

The [Docker GUI](../local-runtime.md#launch) offers **Diagnostics** on the
dashboard, in **Network settings** and in the **Hosts** list. It uses the
existing selected host, private socket, revision and journal boundaries.
The simulator does not access a real engine. A blocked Docker launch opens
a restricted diagnostic view. No lifecycle action is accepted there. Fix
the reported problem and reopen the app.

**Check again** reads the Mac and controller versions, native architecture,
available home filesystem space, SSH selection, Docker server version,
Linux architecture, cgroup generation and pinned image IDs. No SSH target
is contacted until it is selected through the [pinned host flow](0009-ssh-hosts.md).
An interrupted tunnel reports a stale target without reconnecting. Use
**Hosts** for key verification, agent and forwarding checks and the
separate remote connection test. A working local engine is still required
to select an SSH host.

For the first running sandbox on the selected engine, the controller checks
ownership, launch policy, mount and start identity. A fixed guest process
queries write permission and filesystem space as the sandbox user. It
creates no file. This is a point-in-time permission check. Free space can
change and the volume does not guarantee a [quota](0010-resource-limits.md).
For a local workspace the controller looks up only Keychain item references
for its two Claude roles. A reference cannot prove that a key works.
Unavailable checks are skipped. The doctor never installs dependencies,
fixes permissions, changes proxies, edits SSH settings or sends prompts.

Preview pages show up to three events alongside all checks. **Older** and
**Newer** move within the same frozen set. **Save locally** includes all
events in that set, regardless of the visible page. Both endpoints of the
inherited channel reserve space for a complete 4096-byte protocol message,
including on macOS hosts with smaller default datagram buffers. The message
limit and rejection of oversized requests are unchanged.

## Connection checks

A normal run has no public network traffic. To test a connection, open
**Network settings**, choose a saved direct or proxy diagnostic revision,
then **Diagnostics** and **Test saved connection**. Review the saved revision
before leaving settings. Unsaved edits are discarded. The [existing probe](0002-local-network-profiles.md)
performs a credential-free HTTPS GET to the fixed models endpoint.
Its attempt count and timeouts come from the revision. Gateway-only
workload profiles retain their own policy. Use **Cancel check** to stop
the diagnostic worker without cancelling other jobs. No test calls a model.
A successful TLS exchange followed by HTTP 401 still demonstrates
connectivity. Model authentication stays skipped.

The result includes the layer, location, a closed code, status, milliseconds
and a built-in next step. Network stage times describe the last attempt.
Related checks from one Docker query share elapsed time. A zero can mean
a skipped check or a sub-millisecond operation. Suggestions are static
text. Diagnostics never execute a suggested command.

| Example in a redacted report | Interpretation and recovery |
| --- | --- |
| `Configuration` | Check both absolute engine paths in the launch instructions. |
| `Isolation` or `Gateway` | Check sandbox limits, mounts and the selected policy. Successful CONNECT or TLS checks cannot clear a policy failure. |
| `Daemon` | The selected socket or daemon is unavailable. Start that engine and reopen the GUI. |
| `Permission` or `Ssh.Permission` | Verify the selected user's socket access, SSH agent and forwarding permission. Keep the socket private. |
| `Image(dev)` with a warning | Load the pinned Development image and verify the catalog ID. |
| `Network.ProxyAuthRequired` | The proxy returned 407. Use an approved route without embedded credentials. |
| `Network.DnsFailure` | Check DNS for the first hop. A proxy may resolve the destination. |
| `Network.Certificate` or `Network.TlsFailure` | Check the hostname, system clock and CA chain. Keep verification enabled. |
| `FreeSpace` with a warning | Less than 16 MiB is available. Export valuable work and free space at the indicated location. |
| `Authentication` | Review the credential reference. A model session rejected the key or the key was unavailable. |
| `PolicyDenied` | Check the original sandbox and its allowed operation before retrying. |
| `Runtime.UNAVAILABLE` or `Process.Timeout` | Inspect the selected engine or command deadline. Verify the previous result first. |
| `Model` | Check the requested model and account access. No model name is retained. |

The table uses dot notation for nested codes. The optional machine entry
point `cargo run --locked --offline --features local-runtime -- --doctor`
prints one schema-1 JSON object to stdout. Logs use stderr. A failed check
or serialization failure returns nonzero. It checks the selected local
socket without opening a workspace journal, loading saved routes or
contacting a provider.

## Review and retention

**Preview report** freezes the current checks and recent events for one
context. Inspect older pages before choosing **Save locally**. A single-use
review expires in five minutes. A new check or context switch invalidates it.
The controller writes a private local JSON file, replacing only the previous
report. There is no automatic upload or arbitrary path selection.

- Local reports live at `~/.fencel-local/diagnostics-v1.json`. SSH reports
  stay on the Mac in the corresponding `host-<16 hex digits>` subdirectory.
  Host management events are local. Session and disconnect events follow
  the selected context.
- The independent `events-v1.json` ring keeps the latest 64 events. Reads
  exclude records older than seven days and future timestamps. Rotation
  happens on the next write. A file exceeding 64 KiB is rejected at
  preview and replaced on the next event. Malformed history blocks export.
  History failures do not change command results or replay work.
- The report is capped at 64 KiB. It records the check time, event range,
  categories omitted, profile revision and opaque identifiers. Times are
  Unix milliseconds. Session events describe requests and observed results.
  Repeated identical terminal observations are coalesced. Detached work
  can finish before its outcome is observed.
- The exporter projects typed fields only. It never scans workspaces,
  reads credential directories or copies console logs. It excludes raw
  exceptions, addresses, account names, command arguments, environment,
  headers, prompts and output. Automatic filtering cannot guarantee
  anonymity. IDs, times, software versions and error patterns can identify
  activity. Review the JSON before sharing it.
- To clear diagnostics, close Fencel and delete only the two diagnostic
  files for the selected context. Previously saved reports persist until
  replaced or removed. Older controllers ignore both files. Keep lifecycle,
  transfer, session and credential data intact for recovery.

## Evidence and references

Run `cargo test --locked --all-features doctor`, the Python preflight tests
and the [local integration suite](../local-runtime.md#local-checks).
Use disposable stores, a loopback proxy and synthetic markers. Verify that
only the explicitly selected check reaches the proxy, cancellation closes
the test worker, a rejected report produces no new file, and another
session stays active during Docker inspection.

See the [Claude network guide](https://code.claude.com/docs/en/network-config)
and [Docker daemon access guide](https://docs.docker.com/engine/security/protect-access/).
The doctor does not reconfigure either service.
