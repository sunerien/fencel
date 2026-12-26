# ADR 0001 experiment log

This is a disposable test of the [local control path](../../docs/adr/0001-local-sandbox.md).
The [offscreen CPUI client](../../prototype/examples/adr_0001.rs) clicks
buttons and checks the rendered accessibility tree after each reply.
The [controller](run.py) owns Docker access, file descriptors and the
running task. The normal bilingual prototype stays simulated.

## Reproduce from the repository root

Use an ordinary user on a test Mac without sensitive data. Keep Python
assertions enabled. The default check uses the Python standard library,
creates temporary files and needs neither Docker nor a model account.
It also compiles all three Python sources. CI runs this check on macOS.

```sh
python3 -I -B experiments/adr-0001/run.py
```

For a live run, use a disposable local Linux Docker engine with cgroup v2.
Check the selected Docker context and verify where its Unix socket leads.
The script rejects TCP, SSH and explicit endpoint overrides. A Unix socket
alone cannot establish that the daemon is local. Docker access is privileged.
Use the default Cargo target directory and an OpenSSL build with
`req -addext` in PATH. Build and cache the pinned image before running.
Only these preparation steps may need external downloads.

```sh
docker context inspect --format '{{.Endpoints.docker.Host}}'
cargo build --locked --manifest-path prototype/Cargo.toml --example adr_0001
docker pull python@sha256:2dafa4c95926379dcc636436837cce19e084c7c42cf65f141e011529febca06e
for sample in 1 2 3; do
  python3 -I -B experiments/adr-0001/run.py --docker || exit 1
done
```

Each invocation prints a unique owner ID. Expect a zero exit code, a
`Stop -> Local: stopped` event and a final
`Cleanup verified: zero owned containers or networks` line. A timeout,
failed assertion or cleanup error invalidates that sample. Do not weaken
the isolation settings to make a run pass.

## Observations on 2026-12-26 UTC

Three consecutive live runs on one machine passed. Each used a fresh
controller, two CPUI processes, one workload container and two short-lived
network fixtures. These are functional observations. This sample does not
establish performance thresholds, reliability targets or cross-host support.

| Component | Tested configuration |
| --- | --- |
| Host | Apple Silicon, macOS 27.2.1 arm64, Python 3.9.6, OpenSSL 4.1.1 |
| Client | Rust and Cargo 1.100.1, debug build, CPUI 0.1.3, 800 × 640 offscreen |
| Target | Kiri VM, local Linux arm64, Docker CLI 29.9.2, Engine 27.5.1, cgroup v2 |
| Guest | Pinned Python 3.13 Alpine image above, Python 3.13.18, fixed synthetic inputs |

| Probe | Observed in all three runs |
| --- | --- |
| Call authority | Each view received a new grant over inherited pipes. A forged sender and a valid grant with an unsupported host shell call were denied before dispatch. |
| Progress and recovery | The view rendered allocation after Docker create and running after guest checks. Three clicks on Create across two views resolved to one container. After the first view exited, the second queried the live state of the same ID. |
| [Guest isolation](guest.py) | UID and GID 65534, no effective capabilities, no new privileges, read-only root, no Docker socket. Cgroup files reported 0.5 CPU, 128 MiB and 32 PIDs. Only loopback was present. A direct TCP connection to 192.0.2.1 port 443 returned ENETUNREACH. |
| Credential handling | A random canary arrived on stdin. The guest used a mode 0600 file on a dedicated 4 KiB tmpfs and unlinked it before starting the fake model. Checks found no canary in the guest environment values, container inspection or view replies. |
| Directory grants | The import and export buttons selected pre-opened fixture directories. A single regular file passed through the controller into an 8 MiB guest tmpfs. The edited result was exported without changing the source or an existing destination. No host path was mounted. |
| Negative cases | Symlink, oversized input, parent traversal, absolute path, SSH URI, newline in a name, unreadable file and overwrite were rejected. The narrow reply filter rejected a terminal clipboard sequence and oversized output. |
| PTY | The same fake model reported 80 × 24 before and after reconnect, then 100 × 36 after resize. Pausing reads blocked a nonblocking writer. The reader retained only the last 4096 bytes. Group cancellation delivered SIGTERM and the child was reaped. |
| [Network](network.py) | Two helpers on a separate internal network resolved the proxy alias. Direct TCP to the same documentation address had no route. CONNECT to denied.test returned 403. TLS to model.test failed with the default trust store and succeeded with the temporary certificate. The view explicitly marked the remote target untested. |
| Shutdown | The controller inspected the stopped workload and verified zero containers and networks bearing the run's ownership label after cleanup. |

## Interpretation and cleanup

The proxy terminates the test request itself. It forwards no traffic and
publishes no port. This exercises DNS, CONNECT, TLS and a single direct-IP
denial at the execution site. It cannot establish comprehensive egress
enforcement. Resource checks read configured limits without saturating
them. The controller keeps one creation intent in memory. The test covers
a view restart while the controller lives. Production identity checks,
journal recovery, native file dialogs, recursive transfers, persistent
storage, a full terminal emulator, Linux display, SSH and real Claude
sessions remain untested. No real secrets or billable requests are needed.

The controller removes resources by exact ownership label and ID on normal
exit and handled errors. The guest sleep expires after 180 seconds. After
an interruption, use the printed 24-digit hexadecimal owner value on the
same verified target to inspect leftovers.

```sh
docker container ls -a --filter "label=dev.fencel.adr0001=$owner"
docker network ls --filter "label=dev.fencel.adr0001=$owner"
```

Verify the exact label and ID before removing each leftover container with
`docker container rm -f ID`, then its network with `docker network rm ID`.
Repeat both listings to verify cleanup. Never prune shared resources.
Temporary host fixtures and certificates use Python temporary directories.
The pinned image and Cargo build outputs stay cached for repeat runs.
