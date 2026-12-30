# ADR 0010 — Target leases and reviewed compute cleanup

Proposed for [#16](https://github.com/sunerien/fencel/issues/16). This extends
the [execution service](0006-local-execution.md), [file workflow](../workspace-transfers.md)
and [SSH adapter](0009-ssh-hosts.md). The default simulated GUI is unchanged.
The merged lifecycle, file and command interfaces cover this work. The [desktop](0014-private-desktop.md) uses the same resource limits.

## Decision

Keep capacity limits separate from expiry, as in the
[OpenSandbox lifecycle schema](https://github.com/opensandbox-group/OpenSandbox/blob/2e145ffb079dcf4062b75a2af0750a854bb72751/specs/sandbox-lifecycle.yml).
Use [Docker resource controls](https://docs.docker.com/engine/containers/resource_constraints/)
and the existing target supervisor. Avoid installing a privileged host service
or depending on a connected Mac to stop work.

| Resource | Default and evidence |
| --- | --- |
| CPU | One core equivalent of scheduling time. Check the cgroup v2 quota and period. Parallel jobs share this allowance. |
| Memory | 512 MiB cgroup RAM limit. Swap depends on the engine. Inspect OOM kill counts while running and Docker's OOM flag after exit. Exit code 137 alone is ambiguous. |
| Processes | 64 cgroup tasks, including threads and helpers. Four concurrent jobs and 16 session records per sandbox. |
| Temporary storage | 64 MiB at `/tmp` and 8 MiB at `/run/claude`. The root filesystem is read-only. Inspect tmpfs capacity inside the guest. |
| Output | 16 KiB per stream per command in a ring. PTYs merge streams. A read returns up to 384 bytes per stream. Docker logging is disabled. |
| Workspace | Named [Docker volumes](https://docs.docker.com/engine/storage/volumes/) on the selected engine. No verified hard disk quota. The inspector shows shared filesystem space available to the guest and warns below one maximum 16 MiB transfer. |

These conservative Alpha defaults keep the existing environment usable for
shells, builds and the assistant CLI. A single workspace can still fill
shared storage. Monitor the backing filesystem independently. Avoid untrusted
workloads. Use **Resources** for a target sample with the current sandbox ID,
command IDs, active API stream count and time budgets. Refresh the sample
after ten seconds. Missing measurements, prior supervisors and disconnected
targets cannot establish current limits.

## Three clocks

- At creation the controller records the creation timestamp in the durable
  journal and passes the absolute deadline 900 seconds later as an immutable
  Docker command argument. The unprivileged Python service under Tini reads
  that deadline at startup. Linux BOOTTIME includes suspension. The service uses
  whichever remaining budget is shorter. Clock rollback cannot restore
  spent time in a running service. A forward jump can end work early.
  Keep the Mac and SSH host clocks synchronized. A separate 900-second
  alarm caps an uninterrupted process.
- Idle time uses BOOTTIME. Five minutes allows a short pause for reviewing
  output while reclaiming unused compute before the lifetime cap. A running
  command, PTY, Code session or API lifetime connection keeps the service
  active. The response worker holds that connection even between chunks.
  A complete desktop key or pointer event refreshes activity, coalesced
  to once per second. Frame refreshes, polling, file previews and an open
  GUI do not renew idle time.
- Each command has a separate 1–600 second monotonic timeout. The absolute
  lease can interrupt a command or stream earlier. Check for partial writes
  before resuming. Expiry ends the guest and preserves its volume.

Controller restarts and SSH disconnection leave these clocks on the target.
The engine has no automatic restart policy for these containers. An external
restart starts a new idle interval with the original absolute deadline.
Fencel treats a changed start timestamp as a restart, never as permission
to reissue a job. A stopped engine cannot run the supervisor. After a host
clock change across a restart, only the persisted wall deadline and a new
elapsed cap are available.

## Cleanup contract

1. Select a host. Review one stopped sandbox or choose **Preview cleanup**.
   The controller inspects only journaled IDs on that engine. It excludes
   active or uncertain resources, retained workspaces and all volumes from
   deletion. It verifies the owner tuple, volume driver and options, image,
   container ID and stopped or absent state. A confirmed absence can finish
   an interrupted removal while keeping its volume. A journal-only entry
   can retire a failed creation with no container or volume after a second
   absence check. It issues no Docker removal. The preview reads
   metadata without starting helpers, changing the journal or stopping work.
2. Check the host, status, sandbox IDs and container prefixes. A single-use
   60-second token refers to the controller's full plan. A switch, other
   request, revision change or restart invalidates approval. Before each
   removal the controller rechecks the engine, labels, volume creation
   evidence and exact Docker state. It records the intent, rechecks again
   and removes only the full ID without force. A fresh review can capture
   an already stopped incarnation after an unseen restart. Another restart
   invalidates that evidence even if the container exits again. Docker has no transaction
   spanning inspection and removal. Avoid concurrent administration.
3. Refresh after a failure. Completed removals stay recorded. A surviving
   container requires another review. The old plan never authorizes newly
   stopped work. If space is exhausted, free space on the indicated host or
   destination, reopen the controller after a journal write failure and
   inspect before retrying. Check the destination after an unknown publish.
4. Recover files with **Files & export** after stop or removal. Automatic
   expiry and cleanup never purge workspaces. Only the separate retained
   volume review and permanent confirmation can delete unexported work and
   local replies. Never run global prune for recovery.

## Verification and rollback

On Apple Silicon with a two-CPU Linux ARM64 engine, cgroup v2 and overlayfs,
the running inspector reported 1000 mCPU, 512 MiB RAM, 64 tasks and 64/8 MiB
temporary filesystems. The partial cleanup drill restarted the second
container after preview. Only the first was removed. A second review after
stop reclaimed the remaining compute. Both volumes survived until explicit
test teardown. A separate transfer test verified export after removal.

Run the [local suite](../local-runtime.md#local-checks) with the verified
Development and Assistant images. For a bounded fault drill with the same
engine variables, allow five minutes and use a disposable Linux engine with
at least two CPUs.

```sh
python3 -I -B -u runtime/check_resources.py
```

The drill saw CPU throttling, EAGAIN at 64 tasks and ENOSPC in a dedicated
1 MiB tmpfs followed by a successful retry. It used a reduced 64 MiB cgroup
for the OOM case, distinguished an ordinary exit 137, checked a live peer,
and observed actual exits on a shortened absolute deadline and a full idle
interval. No project directory, user volume or published port is involved.
The final check requires zero containers bearing the unique drill label.
Run the [SSH test](0009-ssh-hosts.md#verification) separately to check target
measurements, falling TTL on reconnect, reviewed cleanup and retained export.

No new journal format or persistent daemon is required. Older supervisors
keep their previous lifetime and lack the new measurements. The controller
recognizes their pinned programs for recovery. Before downgrading, stop new
compute, export results and remove compute with this version. Preserve the
journal and retained volumes. Older binaries cannot validate the new task
program. Reopen the current build to reconcile interrupted cleanup.
