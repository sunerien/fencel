# ADR 0008 — Interactive Claude Code in a local assistant sandbox

Proposed for [#14](https://github.com/sunerien/fencel/issues/14).
The selected target is a single user on Apple Silicon with a local Linux
ARM64 engine. The existing [lifecycle](../local-runtime.md), [copy workflow](../workspace-transfers.md),
[egress controls](0004-local-egress.md), [Keychain](0005-local-credentials.md)
and [PTY supervisor](0006-local-execution.md) supply the interfaces for
this slice. [Independent API conversations](0007-claude-messages.md)
keep their separate key, history and per-message approval.

## Decision

Run the real interactive CLI. A dedicated `cc-v1` profile grants one
reviewed session on a new assistant sandbox. Code owns its model requests,
tool loop and permission prompts. An ordinary command cannot start in
that profile. Older profiles cannot request this grant. A fresh sandbox
prevents a previously started process sharing the same UID from inheriting
a later grant.

The [catalog](../../runtime/templates.json) pins the npm Linux ARM64 musl
archive for Claude Code 2.1.358 and the Alpine Bash 5.3.9-r2 package by
SHA-256. The existing shell could run ordinary commands but failed a real
Bash tool invocation. The assistant build now installs the signed APK
offline, verifies both versions and returns to UID/GID 10001. The dev
stage stays unchanged. The prior assistant digest remains recognized for
recovery and export only on earlier profiles.

| Mode | Verification and scope |
| --- | --- |
| API key | The real CLI approves a temporary gateway key in a fresh HOME. Synthetic transport tests cover the host key header and provider outcomes. External account access and billing remain unverified. |
| Subscription and OAuth | Unsupported. No automatic account selection, URL opening, callback listener or token import. Do not use the CLI login commands. |
| Remote hosts | Unsupported. The local Unix socket is required. SSH loss has no local transport path. A remote implementation needs its own disconnect tests. |

See the upstream [authentication choices](https://code.claude.com/docs/en/authentication),
[gateway configuration](https://code.claude.com/docs/en/llm-gateway)
and [network requirements](https://code.claude.com/docs/en/network-config).

## Authorization and transport

1. The controller checks the engine, profile revision, volume, running
   container and start timestamp. The workspace selects the Code Keychain
   reference. Review binds a random one-use session ID to the sandbox,
   nonce, lifecycle sequence, settings and full key digest for 30 seconds.
   The UI receives a four-byte fingerprint. Approval rereads the key.
   A durable intent precedes launch. Any uncertain launch consumes this
   sandbox's slot.
2. The [guest adapter](../../runtime/code_guest.py) checks loopback-only
   networking, ownership, workspace access, shell and CLI version.
   It submits the fixed PTY specification to the existing supervisor.
   It listens only on an ephemeral guest loopback port with a random
   disposable API key. No published port, host listener or proxy credentials
   are required. The account key reaches the [host worker](../../runtime/code_signer.py)
   over a separate private stdin pipe. Docker never receives it.
3. Each call uses the existing public IPv4 check, verified system TLS and
   fixed `api.anthropic.com:443` origin. The worker builds a Messages POST
   from a streaming JSON body and a restricted beta header. It ignores
   caller routing and provider response headers. No redirects, proxy
   settings or automatic outbound retries are allowed. Bodies and buffered
   event streams are capped at 1 MiB each. The worker waits up to 60 seconds
   per request. Buffering delays token display until the response completes.
4. Approval allows up to eight requests in ten minutes, including tool
   follow-ups and background requests. It provides no dollar cap. Any
   process in this sandbox may obtain the disposable key, spend that grant
   or send workspace content. Use only trusted projects and a dedicated
   quota-limited account. Provider errors, network failures and malformed
   responses close forwarding for the remaining session. The CLI can try a
   fallback model even with retries disabled. The worker returns a fixed
   local error to those attempts. A lost response can still incur charges.

## Permissions and retention

- Use `/workspace` as cwd and a fresh mode-0700 HOME with its own
  `CLAUDE_CONFIG_DIR` under the 8 MiB `/run/claude` tmpfs. There are no
  host homes, SSH agents or host Claude settings mounted. The launcher
  clears inherited variables and selects `--bare`, strict MCP configuration,
  only fresh user settings, disabled hooks and default permission mode.
  [CLI options](https://code.claude.com/docs/en/cli-reference) are version
  sensitive. The only settings import is a typed English or Chinese
  language field. Never preapprove trust, commands or file edits.
- The [container boundary](https://code.claude.com/docs/en/devcontainer)
  remains essential. This image lacks bubblewrap and socat for a nested
  [sandbox runtime](https://github.com/anthropics/sandbox-runtime/tree/27fce0dbd58925061c57eb8b38707b9a98349dad).
  The GUI discloses this limitation. No privileged fallback, new mounts
  or weakened security options are used.
- The GUI displays a bounded VT screen. Clipboard escapes and OSC links
  cause no host actions. The guest retains only the last 16 KiB of PTY
  bytes. Reattachment after truncation may require a redraw. Keep output
  private. The session journal retains metadata only. No session IDs, login
  URLs, headers or prompts are sent to application logs.
- Closing the view releases the store lock while the controller waits for
  the workers. Another controller can inspect, resize or cancel the same
  session. Reopening never starts Code or replays input. Losing the bridge
  stops forwarding. After a crash inspect the existing session first.
  Cancel or stop the sandbox if uncertain.
- Exit or cancellation reaps descendants and the guest adapter removes
  its temporary directory. Stop discards guest tmpfs even after interrupted
  cleanup. Workspace copies, manually saved output, provider records and
  Keychain items have independent lifetimes. Stop before replacing a key.
  Revoke exposed keys at the issuer, remove local references and inspect
  charges. Purge the workspace separately after export.

## Verification and rollback

CI runs the [fake CLI and transport suite](../../runtime/test_code.py)
and offscreen GUI tests. It checks argv, environment, signal handling,
scope, approval, header construction, error handling and redraws without
provider access. For the opt-in [real PTY tests](../../src/local/execution/code_tests.rs)
use the [local environment](../local-runtime.md#launch) and both pinned images.

```sh
cargo test --locked --offline -p fencel --all-features live_code_ -- --ignored --test-threads=1
```

The tests replace the provider with [synthetic events](../../runtime/check_code.py).
They check a native edit and Bash approval, isolated project test and export,
project hook and MCP markers, 401, 403, network denial, terminal restoration,
GUI closure, single-process ownership, resize, cancel and cleanup. Paid smoke
requires separate account-owner opt-in through the [GUI flow](../local-runtime.md#interactive-claude-code)
and a disposable project. Record only status and a billing check.

For upgrades repeat the build, layer checks, scanner, permission prompts,
configuration exclusions and error matrix. Never follow a floating release.
To disable Code, stop active sessions and choose an offline revision for
new work. Keep a compatible controller to recover journals containing
`cc-v1` and the updated image ID.
