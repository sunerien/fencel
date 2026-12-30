# Fencel

[![CI](https://github.com/sunerien/fencel/actions/workflows/ci.yml/badge.svg)](https://github.com/sunerien/fencel/actions/workflows/ci.yml) · [Local runtime](docs/local-runtime.md) · [Security](SECURITY.md)

Fencel is a macOS GUI Alpha for creating and inspecting Linux sandboxes.
The default window simulates a workspace. The optional Docker build runs
commands and interactive shells in a local Linux sandbox after isolation
checks. It supports reviewed file copies and an optional Linux desktop.

## Try the GUI

On an Apple Silicon Mac with Xcode command line tools and Rust installed via
rustup, run this from the repository root.

```sh
cargo run --locked
```

Check for **MOCK MODE**, select **Development** and click **Create sample**.
The controller saves simulated progress in `~/.fencel-alpha`. This flow needs
no Docker engine or provider account. See the [GUI guide](docs/gui-alpha.md)
for recovery and configuration.

## Work with a local sandbox

Follow the [local launch instructions](docs/local-runtime.md#launch) to select
a trusted Linux ARM64 Docker engine and a verified [image](runtime/README.md).
The controller writes private state under `~/.fencel-local` and keeps project
copies in Docker volumes. **Stop** preserves files. Review the
[export preview](docs/workspace-transfers.md) before copying anything back.

Open [Diagnostics](docs/adr/0011-diagnostics.md) to check Docker, inspect
recent session outcomes and preview a private JSON report. The default
check sends no provider request.

The guest starts with direct networking disabled. [Mac route tests](docs/adr/0013-network-preflight.md)
and [approved gateway requests](docs/adr/0004-local-egress.md) can contact
external services. The credential check below makes no network request.

Choose **Terminal** on a running sandbox. Use **Run command** for a JSON
argument array such as `["git", "status"]`, or **Open shell** for an
interactive PTY. **Detach** leaves the process running. **Cancel process**
terminates its tree. See [commands and recovery](docs/local-runtime.md#commands-and-terminals)
before running code. Use trusted projects and keep secrets out of the terminal.

## Inspect limits and recover space

Open **Resources** for a sandbox to check effective limits, remaining time
and active sessions. New compute stops after five idle minutes or at its
15-minute deadline. **Preview cleanup** lists eligible compute for the
selected engine. Confirm to remove those containers while retaining every
workspace. See [resource limits and recovery](docs/adr/0010-resource-limits.md)
before separately deleting any volume.

## Open a Linux desktop

Install the verified **Desktop** image on the selected local engine. Choose
**Desktop** during creation, then **Open desktop** on the running sandbox.
The [CPUI viewer](docs/adr/0014-private-desktop.md) starts read only. Choose
**Allow input** to control Linux windows for up to one minute. Press Esc to
release input. **Detach** leaves the guest running under its time limits.
Use **Files** in the main window for reviewed copies. The guest browser
supports static pages and local previews, with no direct internet access.

## Use a trusted Linux host

In the local build, open **Hosts** and choose **Add SSH host**. Compare
the Ed25519 fingerprint with the server console before confirming. **Test
host** checks the engine and pinned Development image. **Use host** selects
the target for new work. Running tasks stay on the original machine.
Read the [SSH setup and recovery guide](docs/adr/0009-ssh-hosts.md) first.
Docker access can give the SSH account control of the entire host.

## Start Claude Code

In the local build, choose the **Claude Code** network profile and the
**Assistant** template. Review a trusted project copy and your workspace's
Code key before approving a paid session. The [interactive terminal](docs/local-runtime.md#interactive-claude-code)
runs the pinned Linux CLI with native trust and tool prompts. Only API key
mode is available. Subscription and OAuth login are unsupported. Live
model and account compatibility remains unverified. **Manage key** opens
the Code reference for the selected slot.

## Send an independent Claude message

The local build supports an opt-in [Claude API session](docs/local-runtime.md#independent-claude-api).
Use **Network settings** to select **Direct** and **Claude API** for a new
sandbox. Enter your model ID, review the exact message and optional file,
then choose **Send paid request** only if authorized. Every repeat needs
a new approval. **Stop generation** preserves partial text. Reopen
**Claude API** on the same sandbox to inspect prior sessions. Use
**Export reply** to review a text-only Mac export, even after compute
removal. Model access and billing are unverified with real accounts.

## Manage API keys

Use **Credentials** in the local build. Choose a workspace and either
**Independent API** or **Claude Code key**. Add or replace a key only in the
native secure field. The controller stores it in the default macOS Keychain.
The view shows scope, availability and a short fingerprint. Use synthetic
data for development. Keep subscription logins, proxy passwords and SSH
identities out of these fields.

- **Review delivery** authorizes one offline check in the displayed sandbox.
  The controller, Keychain, Docker transport, receiving process and principals
  with equivalent access may see the key. Do not authorize delivery to
  untrusted code. Use a fresh Development or Assistant sandbox after
  command execution. Desktop sandboxes cannot receive credentials.
  The check cannot establish provider access.
- **Replace key** changes future sessions. **Review revocation** lists the
  affected sandbox and profile before local deletion. The next check needs
  a new key. Revoke old or exposed keys at the provider immediately.
- **Billing belongs to the API account owner.** Use a separate quota-limited
  key for any approved live test. Stopping work, deleting a local reference
  or removing logs cannot reverse charges for submitted requests.
- Credential worker output is discarded. Terminal output, tool logs, file
  previews, project files and crash reports can contain private user content.
  Filters cannot detect every secret. Keep these artifacts private. On
  suspected exposure, stop affected work, disable exports and follow the
  [incident policy](SECURITY.md).

If Keychain access fails, unlock the original default Keychain and verify
the selected local engine. If a review expires, reopen it. See
[credential handling](docs/adr/0005-local-credentials.md) for access limits,
recovery and verification.

## Development

Use the unsigned build only with trusted workloads. Check the
[architecture](docs/adr/0001-local-sandbox.md) and [threat model](docs/security-v1.md)
before changing those boundaries.

Run the [local checks](docs/local-runtime.md#local-checks) before submitting
a change and include the linked issue and test evidence. Keep private
security reports out of public issues. Licensed under [Apache 2.0](LICENSE).
