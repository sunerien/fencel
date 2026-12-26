# Fencel GUI proposal v1

[Issue #2](https://github.com/sunerien/fencel/issues/2) · M0 · Proposed for review

## What the first release must do

A developer on a Mac wants Claude to edit a copy of a project, inspect the
result in a browser inside the sandbox and bring selected changes home.
Today the repository ships no client. The whole journey should work without
Fencel management commands.

The maintainer chose a macOS desktop client, one user, local containers
first, an embedded **interactive Linux desktop**, and both Claude paths.
CPUI is the candidate for this [prototype](../prototype/README.md).
Architecture and security approval remain open in
[#3](https://github.com/sunerien/fencel/issues/3) and
[#4](https://github.com/sunerien/fencel/issues/4).

## Choices and trade-offs

| Option | Installation and maintenance | Files, credentials and remote access |
| --- | --- | --- |
| macOS desktop (selected) | One OS first. Budget for packaging, signing and updates. | Use a native picker and a restricted service for keychain access and eventual SSH. |
| Browser console | Easier cross-platform client updates, but requires a deployed, authenticated service. | Needs upload semantics, service-side secret storage and a protected remote channel. |
| IDE extension | Depends on editor versions and distribution. Excludes users outside that editor. | Editor file and credential privileges would need separate restrictions. Remote support varies by editor. |

[Goose](https://github.com/aaif-goose/goose) provides a desktop agent
reference. [Coder](https://github.com/coder/coder) illustrates the workspace
model. Fencel keeps local project selection and a single-user scope. A
terminal-only management panel would leave the browser and window workflow
uncovered. A full IDE, shared tenancy, billing service, public control API and
general model gateway are out of scope. Remote SSH remains a separate path
in [#15](https://github.com/sunerien/fencel/issues/15).

## Ownership and actions

An execution target owns each sandbox. Creation copies the selected project
into a dedicated workspace, snapshots the network profile and resource
limits, and links optional credential references. Show where data goes,
the effective egress policy and the credential scope before submission.
Keep advanced settings optional. A sandbox may have multiple sessions.
Track operations separately so repeated actions reuse the same operation.

Claude Code runs in a sandbox PTY ([#14](https://github.com/sunerien/fencel/issues/14)).
Independent API messages stream in a separate view
([#13](https://github.com/sunerien/fencel/issues/13)). Both belong in
[#24](https://github.com/sunerien/fencel/issues/24). Show the payload and
potential charge before sending. No automatic paid checks, implicit project
uploads or conversion of terminal output into API requests. Verify API keys
and subscription login separately. Support only verified login modes.

## Stories and observable outcomes

| Story | Normal path | Failure | Recovery |
| --- | --- | --- | --- |
| First launch | Check the local runtime and offer creation from the empty list. | Runtime unavailable or unsupported. | Show the failed check and retry after repair. |
| Create | Select host, project copy, template, network, credentials and limits. Follow actual preparation stages. | Double click, lost reply or failed import. | Look up the operation first. Retry only after reconciling owned resources. Keep the original intact. |
| Missing Claude credentials | Select a scoped reference for either Claude path. | Missing or expired key blocks only that path. | Return from settings with a replacement reference. Require an explicit send. |
| Proxy failure | Check routing, policy and authentication separately on the target. | A proxy refuses access or enforcement fails. | Block creation, fix the profile and recheck. Never fall back to direct access. |
| Remote disconnect | Once remote targets are supported, show the target and current operation. | Loss of contact makes the last snapshot stale. | Reconnect, verify identity and refresh before attaching. Never recreate or replay a charge. |
| Cancel | Cancel only the selected task and wait for confirmation. | Acknowledgement is lost. | Inspect status and keep partial output marked incomplete. Cancellation cannot reverse costs. |
| Export | Preview selected changes and destination, then copy out. | Conflict, disk full or interrupted transfer. | Keep prior files intact and retry through a new destination or explicit conflict choice. |
| Permanent deletion | Stop preserves files. Remove compute separately. | Wrong owner, stale preview or missing confirmation. | Refuse deletion, refresh scope and require fresh confirmation. Warn before irreversible purge. |
| Linux desktop | Enter the embedded desktop, authorize keyboard and mouse, switch windows and use its browser. | Display drops or authorization expires. | Release input, preserve tasks and require fresh authorization on reattach. |

## Desktop work required before implementation

- **Runtime and transport.** Provide the Linux display server, window manager
  and browser inside the sandbox. Authenticate each display connection to
  its owner and sandbox, expire grants and expose no public display port.
  Compare protocols in the ADR and test resize, bounded frames, reconnect,
  cross-sandbox denial, shutdown and resource cleanup.
- **Client and input.** Show the active target and an explicit input grant.
  Release on focus loss, detach, close and expiry. Test keyboard layout,
  pointer mapping, focus escape, window switching and browser interaction.
  Disable shared clipboard, drag and drop, file sharing and recording by
  default. Route transfers through reviewed import and export only.
- **Verification.** Test against a real desktop before claiming support.
  Exercise unauthorized viewers, stale grants, input after disconnect,
  clipboard isolation, recording and session takeover. Verify the browser
  obeys the same network policy as other workloads.

Closing Fencel or detaching from a terminal or desktop leaves jobs owned by
the service. Reopen from a snapshot and resume ordered events. Explicit
cancellation ends a task. Stop ends compute. Removal leaves the workspace
available for export. Permanent deletion requires independent confirmation.

After maintainer acceptance, freeze this version and record changes in a
new proposal. The walkthrough verifies interaction only.
