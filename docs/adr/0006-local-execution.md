# ADR 0006 — Local command and PTY sessions

Proposed for [#12](https://github.com/sunerien/fencel/issues/12). The
[local lifecycle](../local-runtime.md) owns the sandbox and its 15-minute
lifetime. This decision covers processes inside that sandbox. Remote
execution, authenticated Claude sessions and graphical desktop access
remain separate decisions.

## Ownership and transport

An attached [Docker exec](https://docs.docker.com/reference/cli/docker/container/exec/)
client alone cannot provide a reconnectable session with independent
output cursors. Keep an unprivileged supervisor under Tini in each new
sandbox. The controller embeds the service in the fixed task definition.
Existing idle tasks remain recognizable for recovery. No image rebuild,
listening TCP port, host shell, shell interpolation or Docker socket mount
is required.

The view uses its inherited private socket and a typed request. The
controller verifies grant, request order, generation and lifecycle sequence.
For live operations it checks engine identity, exact container, start time,
running policy, health and volume ownership. A fixed isolated Python helper
carries one request on stdin and one reply on stdout. The helper never
receives user data via Docker arguments. Both sides check Linux
[peer credentials](https://man7.org/linux/man-pages/man7/unix.7.html)
on an abstract sequenced-packet socket. The helper must have a parent
outside the PID namespace and the server must have Tini as its parent.
Ordinary job descendants cannot act as control clients. Other principals
with Docker access are trusted.

Each job has a separate [Linux subreaper](https://man7.org/linux/man-pages/man2/PR_SET_CHILD_SUBREAPER.2const.html).
The waiter checks its monotonic deadline and cancellation channel. On
exit, cancellation or timeout it kills remaining direct children, waits
for them and repeats for newly adopted descendants. A new process group
or session does not escape collection. The waiter reports completion only
after no children remain. The supervisor drains the pipes before publishing
the terminal result. Loss of a waiter without a result ends the sandbox.
Resource exhaustion can prevent a new helper from starting. Use the
lifecycle stop control if communication fails and the job cannot wait
for its deadline.

## Contract

| Input | Local Alpha behavior |
| --- | --- |
| Command | 1–32 argv strings, no NUL, nonempty executable. Direct spawn. Request a shell explicitly for shell syntax. |
| Directory | Start at `/workspace` and open each child directory without following symlinks. Reject empty components, `.` and `..`. The directory selects initial cwd. Filesystem isolation comes from the container. |
| Environment | Fixed PATH, HOME under `/tmp`, C.UTF-8 and TERM=dumb. No caller environment injection. |
| Pipes | Optional UTF-8 stdin followed by EOF. Separate stdout and stderr. The entire serialized launch specification fits in 1,024 bytes. |
| PTY | Controlling terminal with merged output. Start at 80×24. Support 20–180 columns and 4–60 rows. Resize the live PTY. Send up to 800 UTF-8 bytes per input and queue at most 4 KiB. |
| Deadline | 1–600 seconds within the remaining sandbox lifetime. Cancellation is immediate and can interrupt writes. Inspect files before reuse. |
| Capacity | Four active jobs, sixteen session IDs including history per sandbox. Start a new sandbox when full. |

The [PTY](https://docs.python.org/3/library/os.html#os.login_tty) belongs
to the guest session. Keep it open across detach. Restore saved settings
on completion when the device is still available and close the descriptors.
The Mac never enters raw mode. CPUI stages input and paste for review.
Ctrl-C uses the terminal line discipline. The text view incrementally
parses UTF-8 and escape sequences with bounded VTE buffers. Only printable
text and basic whitespace/editing reach the display. Ignore clipboard
sequences, hyperlinks, terminal queries and formatting. Copy requires a
user click. This is a line-oriented terminal for interactive commands.
Full-screen cursor addressing and terminal graphics are outside this scope.

## Recovery and privacy

- Reserve a random ID in a private atomic journal before launch. A duplicate
  start is a conflict. Use a read to inspect the original job. Require the
  next sequence number for input, resize and cancel. A failed transport
  never triggers automatic replay. Reopening the view only reads state.
- The guest drains bounded pipes into a rolling 16 KiB per stream. Pull
  up to 384 bytes per stream per reply with absolute offsets, totals and
  base64 data. A slow client skips overwritten bytes. CPUI reports gaps,
  resets the parser at a gap and limits rendered history to 16 KiB per
  stream. One outstanding request and one queued user action during a
  read bound delivery. A failed read discards queued input.
- The journal stores ID, mode, request time, observed start/end in Unix
  milliseconds, state, exit code or signal, stream totals and overwritten
  counts. The two-element arrays are ordered stdout then stderr. PTY bytes
  occupy the first slot. States include `exited`, `signalled`, `timeout`,
  `cancelled`, `missing`, `invalidCwd` and `failed`. Check the numeric code
  for `exited`. A null result or a last observation of `running` after
  shutdown means the final outcome is unknown. Query before stopping.
  Each journal is bounded to 16 KiB under the lifecycle's 64-ID limit.
- The view loses scrollback on detach. Reattach can reconstruct only the
  retained guest buffers. Stopping compute discards those buffers. Docker
  logging stays disabled. No raw arguments, input or output are journaled.
  Commands can still write files, display sensitive data or change their
  workspace. Treat clipboard contents and exports as private.
- Jobs share a UID and workspace. They are not mutually isolated. The
  [credential check](0005-local-credentials.md) refuses delivery once an
  execution journal exists, including ambiguous launches and unreadable
  records. Use a fresh sandbox. Never edit or remove journals to restore
  eligibility. Restrict this unsigned build to trusted development tasks.

The [OpenSandbox reference](https://github.com/opensandbox-group/OpenSandbox/tree/2e145ffb079dcf4062b75a2af0750a854bb72751)
informs the separation of execution and lifecycle. Fencel keeps local
control on private channels. The [Claude development container guidance](https://code.claude.com/docs/en/devcontainer)
also motivates keeping credentials out of general interactive sessions.

## Verification

Run the [local checks](../local-runtime.md#local-checks). The ignored
`live_execution_sessions` test drives CPUI offscreen at 800×640 against a
disposable, offline Linux sandbox. It runs the guest contract tests inside
that sandbox. Never launch test payloads on the host. Verify exit and signal
fields, literal arguments, closed stdin, split streams, merged PTY, resize,
Chinese input, SIGINT, canonical mode, reattachment and no replay. The
cleanup test checks a double-forked descendant in a new session through
`/proc` before and after termination, with another job still running. The
volume test stalls the reader during three million bytes per stream without
newlines. Separate tests exercise a disconnected engine, lost acknowledgment,
stale sequences, malformed payloads, bounded datagrams, clipboard filtering
and credential denial.

For rollback, stop new tasks with this build, retain or export workspaces,
then switch builds. Earlier controllers do not recognize the new task.
Preserve journals and never downgrade a running sandbox in place.
