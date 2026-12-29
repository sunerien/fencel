# ADR 0012 — Lifecycle observation and recovery

Status · Adopted for the opt-in local controller, issue #7.

## Evidence before mutation

The directory lock serializes access to one context. A private v1 journal
binds the owner, engine, generation, random sandbox ID, volume nonce,
template, profile revision, creation time and last operation. A mutation
requires the current grant, context, generation, sequence and a fresh request
number. Replay of an identical creation ID leaves the existing result intact.
A different request for the same active name conflicts.

Record intent before effects. The first event sequence of each operation
becomes its operation ID. The private channel carries snapshots after each
durable transition, including reviewed cleanup. Clients ignore older
watermarks and recover from a fresh snapshot after loss. A disconnected
view cannot cancel a command. Activity shows the latest five events. The
journal retains twelve. Use the current resources for recovery after a gap.

| Last evidence | Recovery decision |
| --- | --- |
| Creation intent, no volume or container | Mark failed. Retire the journal entry through review. |
| Owned volume, no compute | Keep the files. Recheck for delayed allocation on refresh. |
| Created, unstarted compute | Compensate an interrupted local start by exact identity. Late compute or a remote survivor requires cleanup review. |
| Started, readiness incomplete | Recheck isolation and the selected gateway before admission. An ambiguous probe blocks success. A definite failed readiness check can quarantine that instance. |
| Stop interrupted | Check ownership and start time. A local stop can resume on the same incarnation. Reconnect to SSH for observation and explicit retry. |
| Removal interrupted | Confirm absence or review surviving compute again. Keep the volume. |
| Purge interrupted | Check the volume. Never retry permanent removal from a journal entry alone. Preserve the journal for manual review if the outcome is uncertain. |

The final Docker stop checks the full ID and start time again. Docker
does not offer an atomic stop conditioned on a start timestamp. Concurrent
administrative changes after the last check remain outside the controller's
lock. Keep exclusive control of managed compute. A started task without a
durable container ID needs operator inspection. Never substitute a matching
display name.

## Reading current state

With the GUI controller closed and the same local engine selected, run
`target/debug/fencel --inspect`. The command takes the same lock and
runs ownership and health checks. It never resumes an intent, launches a
workload, changes a profile, requests a model or removes resources.
It may create the private controller directory on first use.

Schema 1 returns a timestamp in milliseconds, sequence, endpointEpoch
and an items array. Each item contains the hexadecimal ID, name, template,
creation time, profile revision, operationId, recorded phase and observed
phase. Purged tombstones stay private. A process awaiting admission can
still be starting. Treat observations as samples taken in succession.
A failure returns a nonzero exit and a fixed error category without
partial results. An unavailable or busy context gives no evidence of
absence. No proxy URLs, paths, raw engine IDs or volume nonces are emitted.

Compare endpointEpoch only for the same selected context. It fingerprints
the engine and Unix socket metadata. A changed value flags a possible
daemon restart, socket replacement or forwarding change. A changed guest
start time independently reports restarted. OOM and missing compute need
affirmative engine evidence. A transport failure leaves the outcome unknown.
[Docker live restore](https://docs.docker.com/engine/daemon/live-restore/)
can preserve a guest across daemon restarts. A transparent restart behind
a stable forwarder has no reliable signal in these observations. Use the
engine service log if that distinction matters.

## Recovery checks

Back up the controller directory privately while stopped. Preserve both
copies if metadata cannot be read. Compare the owner, engine, generation
and exact IDs first. Restore only compatible metadata with the controller
stopped. Recheck actual state before another mutation. Never overwrite
workspace contents with a metadata backup. This change keeps the v1 disk
layout. Unknown versions and symlink substitutions fail closed.

Run `cargo test --locked --all-features recovery_` for missed replies,
metadata recovery, endpoint replacement, stale stop and ordered cleanup.
Run the [isolated live tests](../local-runtime.md) for the two-workspace
review race, an external restart, retained bytes and a separate purge.
Compare owner-labelled container and volume IDs before and after.
