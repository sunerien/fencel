# Navigating the local client

[Issue #22](https://github.com/sunerien/fencel/issues/22) · [Local development build](local-runtime.md)

## Walkthrough

Open the local build with the selected engine. The development launcher
still requires [explicit engine selection](local-runtime.md#launch). The
default mock and the [design prototype](../prototype/README.md) remain
separate from this control surface.

1. Wait for **Connecting** to finish. If setup is blocked, follow the
   diagnostics for the engine, image or private state directory. Reopen the
   app after repairing the environment. An empty list has setup instructions
   and a creation path. It contains no example workspaces.
2. Press Tab twice from a fresh connected list, then Enter. **Settings**
   shows the execution target, hosts, diagnostics and applicable local
   controls. Use Tab or Shift-Tab to move focus. The navigation buttons use
   a focus outline and text labels. **Sandboxes** returns to the list.
3. Follow the [creation steps](local-runtime.md#launch) or open a workspace
   by its hexadecimal ID. The same slot name may appear in
   several retained rows. **Overview**, **Terminal** or **Claude Code**,
   **Files** and **Events** act on the selected ID. **Claude API** appears
   for the Messages profile. **Resources** inspects that workspace.
4. Open an existing terminal session. Visit **Files** and **Events** and
   return. The client reads the original session by ID, starting with the
   available output. If it expired, inspect **Sessions**. Navigating away
   discards unsent input and previews. **Detach** leaves the process running
   and returns to the session list on the next visit.
   Explicit cancellation, stopping compute and deleting files are separate
   operations. Closing a window preserves accepted background work subject
   to [session and lifetime limits](local-runtime.md).
5. After a timeout, note the request number in the pinned header. The last
   dashboard rows remain visible as **Stale · Read only**. **Reconnect**
   requests current state. Check the original session or operation before
   deciding whether to retry. A closed controller requires reopening the app.
   A lost SSH tunnel offers host recovery or **Use Local**. Switching clears
   the previous target's rows, selected workspace, drafts and session IDs.

## Interpreting state

| Cue | Meaning and recovery |
| --- | --- |
| Connecting or In progress | One request is pending. Wait for its result. Only explicitly cancellable operations expose cancellation. |
| Connected | The controller responded. The UTC time records receipt of the last full workspace snapshot. Individual tool results have separate lifetimes. |
| History gap | The full list replaced an older snapshot. The event window could not cover the intervening changes. Check the current phase and inspect resources. |
| Offline | The controller did not respond or SSH disconnected. Refresh through the original controller or reconnect to the verified host. |
| Engine unavailable | The controller replied but could not inspect the engine. Check the selected engine and verified image. |
| Access denied | Check account, private storage and engine permissions. |
| Update required | Use a matching controller and client. Preserve the journal during upgrades. |
| Unexpected reply | Reopen the app and use the request number for diagnosis. Raw replies stay out of the error message. |

## Control boundary

The view inherits a private datagram socket. No URL handler, listener,
shell command, engine socket or SSH key is added. The controller verifies
the channel grant, version, monotonic request number, target, journal
generation and sequence before dispatch. The view accepts progress for
the single pending request. An idle disconnect notice must identify the
active SSH host and journal. The controller sends complete bounded lists
for lifecycle updates, including up to five recent events. A fresh query
reconciles gaps. Older and duplicate progress cannot keep the view waiting.
The periodic read pauses during a confirmation, a tool interaction, an
unconfirmed project import or a connection error. Terminal and API panels read their own session updates.

The request deadline is 45 seconds by default and 180 seconds for longer
operations. It limits waiting in the view. A timeout cannot establish that
a remote action failed or stopped. Only identifiers and display metadata
survive a tab switch for resuming work. No navigation preferences, output
or secrets are written by the navigation layer. Untrusted text is inert.
Restoring the previous client requires no navigation data migration.
Keep the existing private journal and workspace volumes.

## Reproduce the checks

The CPUI tests use actual offscreen frames and accessibility bounds at
800 × 640 and 1040 × 720. They drive keyboard selection, late and duplicate
responses, a lost stop result, a smaller sequence in a replacement journal,
long content, SSH loss and mismatched grants or versions.

```sh
cargo test --locked -p fencel --all-features navigation_tests
```

On a disposable local engine with the verified templates, run the
[opt-in checks](local-runtime.md) including `live_gui_lifecycle` and
`live_execution_sessions`. The latter verifies the session ID, exit code,
terminal dimensions and Unicode output after reattachment.
