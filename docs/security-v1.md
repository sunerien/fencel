# Sandbox threat model and default policy v1

**Proposed for maintainer review** · [Issue #4](https://github.com/sunerien/fencel/issues/4) · [Report a vulnerability](../SECURITY.md)

## Decision requested

Approve a **single user on a personally controlled Mac**, a local Linux
VM and a default offline sandbox. Require explicit grants for project
copies, exports, network services, credentials and desktop input. Start
security implementation only after maintainer acceptance. The
[GUI proposal](gui-v1.md) and [ADR 0001](adr/0001-local-sandbox.md) define
the product and control interfaces. This proposal defines what must be
denied and how to verify it.

The [ADR experiment](../experiments/adr-0001/README.md) used a disposable
controller, fixture directories and a fake model. It verified selected
local cases only. The tests below are requirements for future implementations.
Keep a capability unavailable until its checks pass on the selected target.

## Trust boundaries

```mermaid
flowchart TB
    subgraph Host["One macOS user"]
        V["CPUI presentation and untrusted rendered content"]
        C["Trusted controller and restricted host bridge"]
        K["Keychain and dedicated secret entry"]
        F["User-selected file handles"]
        V -->|"private IPC and scoped requests"| C
        C -->|"bounded events and display frames"| V
        K -->|"scoped credential resolution"| C
        F <-->|"reviewed copies only"| C
    end
    subgraph Target["Verified local Linux VM"]
        R["Trusted runtime and execution adapter"]
        G["Trusted policy gateway outside workloads"]
        subgraph Guest["Untrusted sandbox"]
            P["PTY, Claude Code, API client and package scripts"]
            D["Linux desktop and browser"]
            W["Dedicated workspace copy"]
            P --> W
            D --> W
        end
        R -->|"limits and lifecycle"| Guest
        Guest -->|"approved services only"| G
    end
    C -->|"privileged runtime channel"| R
    C <-->|"authorized input and display via adapter"| D
    G -->|"permitted connections"| E["External providers and registries"]
```

Trust the user's explicit target selection, authenticated controller,
runtime, VM, policy enforcement and OS credential store. Verify the
endpoint behind a local socket. The controller alone holds runtime
authority. Treat its compromise as potential host compromise. On a future
SSH target, trust the operator and host only after identity verification.

Treat repositories, dependencies, guest processes, browser pages, model
responses, terminal bytes, filenames and URLs as adversarial. The view can
request actions within a grant. It cannot decide ownership or policy.
External services receive the data sent to them and have no control grant.

**Accepted limitation.** Containers share the Linux VM kernel. A compromised
kernel, daemon, target operator or host account can defeat these boundaries.
Exclude hostile multi-tenancy and workloads requiring protection from the
host. Stronger isolation requires separate evaluation in [#21].
See [Docker's daemon trust model](https://docs.docker.com/engine/security/).

## Default policy and exceptions

- **Creation.** Resolve the target, owner, image digest, workspace, policy
  revision and measured resource limits before starting. Require non-root,
  drop all capabilities, set no-new-privileges and use a read-only root.
  Permit writes only to the dedicated workspace and bounded private
  temporary storage. Deny privileged mode, host namespaces, devices,
  runtime sockets, published ports, home mounts, SSH agents, Git credential
  helpers and inheritance of the full host environment. Check the
  [effective limits](https://docs.docker.com/engine/containers/resource_constraints/)
  on the target. The small ADR fixture limits are unsuitable as desktop
  defaults. Target-specific budgets await measurements in [#16].
- **Connectivity.** Open internet access makes installers easier to use but
  permits arbitrary uploads. Start offline. A user may select a verified
  profile for named model or package endpoints. Show destinations, ports,
  effective limits and enforcement status before creation. Apply the same
  rules to the browser, terminal and installers. Block model calls offline.
  A working proxy demonstrates routing only.
- **Transfers.** Copy selected content into a dedicated workspace.
  Never mount the source. Preview both directions, including exclusions,
  sizes, conflicts and destination. Require confirmation before publishing
  an export. Stop preserves the workspace. Purge is a separate decision.
- **Exceptions.** Permit only the bounded choices in this policy. Record
  approving user, reason, affected target and sandbox, operation, scope,
  policy revision, expiry and recovery action before applying a grant.
  Use reason codes without free text. Require a new preview for expanded
  scope. Expire or revoke grants, close affected streams, restore the
  previous restrictive profile and verify it before resuming. No user
  exception can enable host administration or unrestricted networking.
- **Failure.** Missing or stale enforcement, unsupported quotas and unknown
  policy versions block admission. On loss of enforcement, isolate affected
  workloads at the target, revoke grants and stop compute. If the target
  cannot confirm containment, show an unknown outcome, freeze mutations and
  require operator intervention. Never repair access by widening permissions,
  disabling TLS checks or retrying directly.

## Threats and acceptance tests

Each row names the implementation work, response class, observable test and
remaining exposure. Use synthetic fixtures on disposable targets. [#18]
must exercise the integrated paths and record versions, policy revisions,
expected and actual outcomes and cleanup. A simulated UI alone cannot
establish isolation.

### Host and controller

| Asset and threat | Response and implementation | Required observation | Residual risk |
| --- | --- | --- | --- |
| Host files and daemon access from guest code | Prevention [#6] [#7] — enforce creation policy and inspect effective settings | Reject a privileged template. A guest cannot see a synthetic home marker, Docker socket, agent or host port mapping. | Trusted runtime can still access host resources. |
| Original project and neighboring workspaces compromised by traversal or symlink swaps | Prevention [#8] [#25] — bind native picker grants to open directories, revalidate each component, reject links and special files, stage copies and confirm conflicts | Swap a directory for a link after preview, submit a parent path and interrupt export. No outside read, overwrite or partial publication occurs. | A reviewed export can still contain harmful code. Never run hooks during transfer. |
| Forged origin, external window or stale view invokes host operations | Prevention [#5] [#22] — verify signed peer and fresh channel grant, bind grants to owner, target, resource and action, restrict OS permissions and reject unknown calls | A second window, old grant and wrong target receive denial with no side effects. The view cannot open the daemon, Keychain or host shell directly. | A compromised authorized view can misuse its active grants. |
| Reload or close transfers task authority or repeats a charge | Prevention [#5] [#7] [#24] — controller owns operations, validates owner and intent, revokes view grants and reconciles snapshots | Close during creation, reopen and repeat the intent. Observe one resource, no automatic resend and denial on the old channel. | An interrupted provider request can leave billing uncertain. |
| Wrong workspace purged during cleanup | Prevention [#7] [#16] [#23] — check exact IDs, ownership labels, journal and fresh confirmation at commit | A stale preview or conflicting owner blocks deletion. Stop and compute removal preserve files. | Verified permanent purge is irreversible. |
| SSH impersonation or unexpected remote execution | Prevention [#15] — disable remote mode until host keys and target identity are verified | Reject changed keys and remote contexts on the local path before sending data. | A verified host operator can read guest data. |

### Network, secrets and resource limits

| Asset and threat | Response and implementation | Required observation | Residual risk |
| --- | --- | --- | --- |
| Private services, metadata and external destinations reached outside policy | Prevention [#9] [#10] — enforce outside the guest, allow only required gateway endpoints and trusted resolution, recheck addresses on every connection | Controlled receivers see no unauthorized traffic for private, loopback, link-local, metadata, direct IP, IPv6, UDP or alternate DNS cases, including after proxy removal. | Permitted services can carry sensitive content. |
| Redirects, DNS changes or gateway failure expand access | Prevention [#10] [#13] — validate destination, port, TLS identity and every redirect the client follows. Deny unverifiable rules. | A redirect to a denied host, changed DNS answer, invalid certificate or gateway outage blocks the request. The managed API client never forwards credentials across origins. | End-to-end TLS limits gateway visibility into paths and payloads. |
| Model or proxy credentials exposed to other principals | Mitigation [#9] [#11] [#14] — scope delivery as specified below and keep proxy authentication outside the guest | Distinct canaries stay out of image layers, inspection data, other sandboxes and diagnostics. Proxy canary is absent throughout the workload. | Code with the model client's privileges may read its credential. |
| Sensitive project data sent in model requests | Mitigation [#13] [#14] [#24] — preview API payload and destination, require explicit send and warn about agent access to the workspace | No automatic uploads, terminal-to-API conversion or replay after reconnect. Removing an attachment excludes it from the captured test request. | An authorized agent may transmit accessible files to a permitted provider. |
| Fork bomb, CPU exhaustion, OOM or disk exhaustion | Mitigation [#7] [#16] — enforce CPU, memory, PID, temporary storage, workspace, output and lifetime limits | Exercise bounded limits on a disposable target. Detect OOM separately from exit, keep another sandbox responsive and preserve previous exports on disk full. | Work in memory may be lost. Shared VM pressure remains possible. |
| Sensitive stdout or errors copied into diagnostics | Detection [#11] [#17] — verify redaction before persistence and export | Seed nested errors, split output and filenames with canaries. Verify clean persisted records. Reject a deliberately contaminated bundle with a safe failure code. | A live user can still see sensitive output. |

### Presentation and embedded Linux desktop

| Asset and threat | Response and implementation | Required observation | Residual risk |
| --- | --- | --- | --- |
| Model Markdown, logs or filenames invoke the bridge or open local files | Prevention [#22] [#24] [#25] — render inert text, disable raw HTML and scripts, escape controls and require confirmation for reviewed HTTPS links outside the client | A synthetic script, file URL and deceptive filename produce no navigation, file access or IPC. | Misleading text can still influence a user. |
| Terminal sequences alter the clipboard or flood the view | Prevention [#12] [#24] — allow only supported display controls, bound output and disable clipboard, file and link actions | A split clipboard sequence has no effect. A large stream is truncated visibly and cancellation still works. | Terminal output can imitate prompts. |
| Unauthorized viewer or hostile framebuffer | Prevention [#29] [#30] — authenticate private RFB transport, scope view grants and bound frame decoding before allocation | Reject a foreign session, expired grant and oversized rectangle. No public VNC listener exists. | A valid viewer sees every visible pixel. |
| Session takeover through replayed keyboard or mouse input | Prevention [#30] — read-only attach, one explicit input holder and local escape shortcut | Reject stale input, release all keys and buttons on focus loss, close or expiry, and require a fresh grant after reconnect. | The guest can observe input while authorized. |
| Clipboard, file transfer or recording leaks data | Prevention [#31] [#25] — disable both clipboard directions, drag and drop, recording and protocol file extensions. Use reviewed copies only. | A synthetic clipboard marker never crosses either way. No frames or raw input survive in logs, storage or diagnostics. | External OS capture and guest-side recording remain possible. |

A web console is outside ADR 0001. Expose no HTTP or WebSocket control
listener. Reopening that choice requires a new review under [#5] covering
authenticated TLS sessions, CSRF protection, strict Origin checks,
cross-site request denial and per-message WebSocket authorization.

## Credentials and private data

Use dedicated secret entry and a host credential store. [#11] and [#26]
must return only scoped SecretRef metadata to ordinary views. Bind access
to the owner, target, sandbox, purpose and session. Recheck before delivery.
Disable unverified modes independently. An interactive login does not
authorize an independent API session. Test each credential path with a
fresh home directory, a revoked credential and an interrupted login.

| Material | Who can see plaintext | Conditions and recovery |
| --- | --- | --- |
| API key for independent API sessions or Claude Code key mode | Secret entry, credential store, authorized controller, receiving guest client, code with equivalent access and the selected provider | Verify key mode separately for [#13] and [#14]. Require explicit opt-in to workload visibility. Prefer a dedicated short-lived, quota-limited key. Use private ephemeral delivery, clear on exit and revoke at the provider after suspected exposure. Never redirect a key to a new endpoint automatically. |
| Claude Code subscription or OAuth login | Guest login process, same-privilege code, trusted runtime operator and identity provider | Verify the pinned client and supported login flow separately. Use a fresh private HOME and configuration directory outside the workspace. Never import host login state. Revoke sessions and refresh tokens at the issuer and clear guest state on teardown. |
| Proxy authentication | Host store, authorized controller, external gateway and upstream proxy | Require evidence that authentication terminates outside the workload. Disable authenticated proxy profiles if that cannot be demonstrated. Rotate on exposure. |
| Management identities | OS credential service and authorized controller or signing agent | Keep control grants scoped to their peer. Never forward SSH agents, private keys or Docker administration credentials into workloads. Revoke grants and replace compromised identities. |

Treat the following as private even when a file has restrictive permissions.

- Keychain entries, SSH keys, Docker and Git auth files, proxy URLs with
  user information, environment files, credential mounts, OAuth callbacks,
  cookies, login codes, access and refresh tokens, `Authorization`,
  `Proxy-Authorization` and `x-api-key` fields.
- Claude Code's `~/.claude/`, `~/.claude.json`, the configured
  `CLAUDE_CONFIG_DIR`, its `.credentials.json`, session history, tool
  configuration and transcripts. Check paths against the pinned version
  using [Claude Code authentication](https://code.claude.com/docs/en/authentication).
- Project contents, absolute paths, prompts, attachments, responses,
  commands, stdout, stderr, screenshots, raw input and crash dumps.
  Exclude secret stores from transfers. Preview intentional transfers of
  user content separately from diagnostics.

Environment variables and file permissions cannot hide a key from a process
already allowed to read it. If that exposure is unacceptable, deny credential
delivery. Do not assume a container protects credentials from repository
code. See the [Claude Code development container warning](https://code.claude.com/docs/en/devcontainer).

## Audit, recovery and approval

**Audit** [#11] [#17]. Record UTC time, opaque actor and resource IDs,
request and operation IDs, policy revision, action, decision, exception
scope and expiry where relevant, and safe result codes. Include grant,
denial, revocation, transfer and destructive actions. Allowlist fields
before events enter the journal, UI, telemetry or diagnostic bundles.
Keep live PTY and API streams separate from audit events.
Drop unknown fields and raw payloads, bound retention by age and bytes,
restrict local access and require a redacted preview before export.
Block export if sanitization fails. Follow the
[OWASP logging guidance](https://cheatsheetseries.owasp.org/cheatsheets/Logging_Cheat_Sheet.html).

**Incident response** [#7] [#11] [#17]. On exposure or misconfiguration,
isolate and stop affected workloads, revoke credentials at their issuers,
invalidate grants and preserve ownership records. Check affected destinations,
charges and artifacts privately. Correct the policy, repeat the failed test
with synthetic data and require fresh authorization before restarting.
Follow the [private reporting procedure](../SECURITY.md).

**Review** [#18] [#20]. Before enabling a capability, require maintainer
review of the boundary change, a passing normal case, negative and recovery
tests on the exact candidate, sanitized evidence and a rollback that restores
the restrictive default. For grants, verify that expiry removes access
even during a reconnect and that failed authorization leaves no partial
effects. Record any accepted residual risk and its owner.
Reject unsupported combinations. Reassess before release and document policy
changes in a superseding version.

[#5]: https://github.com/sunerien/fencel/issues/5
[#6]: https://github.com/sunerien/fencel/issues/6
[#7]: https://github.com/sunerien/fencel/issues/7
[#8]: https://github.com/sunerien/fencel/issues/8
[#9]: https://github.com/sunerien/fencel/issues/9
[#10]: https://github.com/sunerien/fencel/issues/10
[#11]: https://github.com/sunerien/fencel/issues/11
[#12]: https://github.com/sunerien/fencel/issues/12
[#13]: https://github.com/sunerien/fencel/issues/13
[#14]: https://github.com/sunerien/fencel/issues/14
[#15]: https://github.com/sunerien/fencel/issues/15
[#16]: https://github.com/sunerien/fencel/issues/16
[#17]: https://github.com/sunerien/fencel/issues/17
[#18]: https://github.com/sunerien/fencel/issues/18
[#20]: https://github.com/sunerien/fencel/issues/20
[#21]: https://github.com/sunerien/fencel/issues/21
[#22]: https://github.com/sunerien/fencel/issues/22
[#23]: https://github.com/sunerien/fencel/issues/23
[#24]: https://github.com/sunerien/fencel/issues/24
[#25]: https://github.com/sunerien/fencel/issues/25
[#26]: https://github.com/sunerien/fencel/issues/26
[#29]: https://github.com/sunerien/fencel/issues/29
[#30]: https://github.com/sunerien/fencel/issues/30
[#31]: https://github.com/sunerien/fencel/issues/31
