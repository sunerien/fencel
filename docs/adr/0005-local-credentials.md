# ADR 0005 — Local Keychain references and single-use delivery

Proposed for [#11](https://github.com/sunerien/fencel/issues/11). This implements
the local credential boundary in [ADR 0001](0001-local-sandbox.md) under the
[threat model](../security-v1.md#credentials-and-private-data). The controller
and local Docker engine are trusted. The unsigned Alpha is for development.

## Decision

| Option | Decision |
| --- | --- |
| Plaintext project settings or image configuration | Reject. A checkout, backup or inspect result could expose the value. |
| Restricted file or environment reference | Defer. The local contract needs neither a path picker for secrets nor inherited secret variables. Never accept a file path, variable name or arbitrary account from the view. |
| Keychain reference and ephemeral input | Use the existing macOS trust boundary and private Docker exec pipe. No secret directory, shell expansion, bind mount or per-session file is needed. |
| Host signing gateway | Requires a separate decision about request authorization and credential forwarding. The [existing gateway](0004-local-egress.md) stays credential-free. |

Use [Keychain Services](https://developer.apple.com/documentation/security/keychain-services)
and a controller-owned [secure field](https://developer.apple.com/documentation/appkit/nssecuretextfield).
The ordinary view channel carries a closed, versioned reference. The provider
is fixed to Anthropic. A valid selection looks like this.

```json
{"source":"keychain-v1","workspace":"studio","purpose":"api"}
```

The service is `dev.fencel.local.anthropic.v1`. The account combines the
private journal generation, workspace slot and role. Only Studio and
Scratch are supported. API and Code use separate entries. The journal
binds the owner and engine. Save the generation before adding the first
item even when there are no sandboxes yet. The Keychain holds the only
persistent value managed by Fencel. The journal contains no key, stable
key digest or recoverable copy. The controller reads the selected item to
return availability and four bytes of a SHA-256 fingerprint. It never
returns raw input or Keychain error text to the view.

## Review and delivery

1. Start the [local build](../local-runtime.md#launch). Open **Credentials**,
   choose the workspace and purpose, then **Add key**. Review and continue
   to the native prompt. Use synthetic data for development. This Alpha
   accepts 16–512 ASCII letters, digits, dots, underscores or hyphens and
   rejects the known subscription token prefix. Local validation cannot
   prove the issuer, account, billing status or validity of an opaque string.
2. Create a sandbox with guest access off. For this offline check
   **Independent API** accepts Development or Assistant. **Claude Code key**
   requires Assistant. Desktop never receives the key, since guest
   applications can run outside the controller's command journal. Creating
   a sandbox, saving a profile or loading a page never injects a credential.
3. Choose **Review delivery** and verify the ID, role and profile. Confirm
   within 30 seconds, then approve the native prompt within two minutes
   of the review. Cancellation consumes the preview. The controller rechecks
   the original item digest, owner-bound journal, engine, mount, network
   policy, log driver and running instance. Rotation, missing or inaccessible
   items, malformed references, a stopped or replaced instance and stale
   approvals block the worker. Refresh never retries delivery.
4. The controller launches a fixed unprivileged [receiver](../../runtime/credential.py)
   with isolated Python, passes a length-prefixed value on stdin and closes
   the pipe. The process validates one complete frame and exits. The only
   outcome is a status. The task cannot contact a provider. There is no
   arbitrary executable, command argument, Docker environment, log capture,
   label or volume containing the key.

The slot survives workspace recreation. Every new instance requires explicit
selection and consent. The receiving process, same-privilege code, Docker
operator and trusted host components may access a delivered value. See
[Docker security](https://docs.docker.com/engine/security/). Decline delivery
if this is unacceptable. Do not run hostile code in this development build.

## Other credential classes

- Independent messaging and Claude Code client integration remain in
  [#13](https://github.com/sunerien/fencel/issues/13) and
  [#14](https://github.com/sunerien/fencel/issues/14). No host Claude home,
  OAuth session, cookie or subscription login is imported.
- [Proxy configuration](https://code.claude.com/docs/en/network-config)
  stays separate. Authenticated proxy profiles remain disabled pending a
  verified external authentication path. Never pass management identities,
  proxy secrets or SSH agents to a workload.
- [SSH is deferred to #15](https://github.com/sunerien/fencel/issues/15).
  Remote selectors are rejected before lookup. No SSH command or remote
  file can be created. Before enabling that target, require host verification,
  a private input stream and interruption and reconnect cleanup tests.
  Actual SSH recovery has no implementation in this local milestone.

## Logs, rotation and recovery

The worker has a five-second alarm. The parent waits up to eight seconds,
kills and reaps a failed or cancelled client and never captures worker
stdout or stderr. The receiver clears its mutable buffer on exit or
interrupt. The controller clears the field, uses zeroizing Rust buffers
and disables core dumps, as does the receiver. Process exit discards
remaining process memory. This does not guarantee erasure of OS buffers,
Keychain backups, clipboard contents or crash diagnostics. Avoid copying
secrets through the clipboard.

Following the [logging guidance](https://cheatsheetseries.owasp.org/cheatsheets/Logging_Cheat_Sheet.html),
credential events use a closed set of fields on controller stderr. Only
time, request number, operation category, slot, fixed failure and completed
action including a relevant sandbox ID can appear. Raw output retention
is zero bytes. Discarding both streams also excludes split Authorization
headers, proxy credentials, URL user information, nested fields and echoed
values. No raw PTY stream exists here. Future live terminal traffic must
keep protocol bytes separate from persistent audit events. User-selected
project transfers have a [separate policy](../workspace-transfers.md#file-policy).
Unknown secrets may evade file filters or appear in tool logs.

**Replace key** updates the item in place for future sessions. **Review
revocation** shows matching active resources and their profile revisions.
Profiles do not hold keys or authorize delivery. Local revocation deletes
the selected item and verifies its absence. It cannot recall a delivered
value, revoke an issuer token or reverse API charges. The API account owner
is responsible for charges. Revoke old keys at the issuer.

After a crash, reopen the original journal and Keychain and inspect the
current fingerprint. No preview survives restart and there is no injection
directory to recover. If access is lost, restore the original Keychain or
revoke at the provider and provision a fresh key. On suspected exposure,
stop affected work, suspend logging and exports, revoke at the issuer and
follow [SECURITY.md](../../SECURITY.md). For rollback, revoke entries before
downgrading and preserve the private journal. Never fall back to plaintext.

## Verification

Run the [local checks](../local-runtime.md#local-checks). Automated tests use
synthetic canaries only. A live provider test requires separate authorization
and a dedicated quota-limited key.

| Contract | Evidence |
| --- | --- |
| Scope and visibility | Reference parsing rejects arbitrary paths, accounts, remote workspaces and unsupported roles. CPUI tests verify impact and confirmation at 800 × 640. |
| Missing, locked or invalid input | Controller tests block delivery before worker creation and preserve the previous item after failed replacement. |
| Rotation and revocation | A disposable macOS Keychain exercises add, lookup, replace, delete and cross-generation isolation. Controller tests reject stale approvals and replay after restart. |
| Normal exit, interruption and failure | Python tests interrupt a partial frame with SIGINT and verify zeroed memory, no traceback and an empty working directory. Rust exercises cancellation and noisy failures. |
| Redaction and export | Captured subprocess tests reject any echoed canary. Live tests use distinct Keychain items on both pinned images and check inspect, log configuration, image history, state, transfer receipts and exported files. |
