# Local development images

[GUI Alpha](../docs/gui-alpha.md) · [Architecture](../docs/adr/0001-local-sandbox.md) · [Threat model](../docs/security-v1.md)

## Support matrix

All three 0.1.0 targets run on native **Linux ARM64** Docker engines. The
[shared catalog](templates.json) records the Alpine 3.25.1 base by digest,
tool versions, input URLs and reference manifests from local verification.
The desktop client checks the Mac architecture for its simulation. The
builder checks the actual daemon independently and rejects other platforms.
Do not enable emulation to bypass the check.

| ID | Contents | Scope |
| --- | --- | --- |
| dev | Git 2.56.1, Python 3.14.11, ripgrep 16.0.0, Tini 0.19.0 | Offline shell and scripts |
| assistant | dev plus Bash 5.3.9 and Claude Code 2.1.358 for Linux ARM64 musl | [Interactive Code](../docs/local-runtime.md#interactive-claude-code) with explicit approval. Build checks stay offline |
| desktop | dev plus TigerVNC, JWM, XTerm, Xfe, Dillo and libseccomp | [Linux desktop](../docs/adr/0014-private-desktop.md) on a selected local engine only |

Prebuilding moves tool installation and verification out of task startup.
This costs storage and requires explicit rebuilds for security fixes.
Project dependencies belong to each task's workspace. The native Claude
executable needs no Node runtime. None of the templates include model
credentials or an API client service.

## Reproduce a build

Use a trusted local Docker context with a Unix socket, the default Buildx
builder, Python 3.9+, curl and Trivy 0.77.0 on PATH. Clear DOCKER_HOST and
DOCKER_CONTEXT overrides. Use an empty output path for each run. The
[workflow](../.github/workflows/ci.yml) pins the Linux ARM64 scanner
archive by SHA-256. Run from the repository root.

CI passes `--prefetch-base` to try public ECR, Docker Hub and the Google
mirror in order when a pull fails or times out. Every source must supply
the catalog's exact Alpine manifest for Linux ARM64. The builder writes
the selected source only in its temporary Dockerfile and records it in
`build.json` as `base` alongside `catalogBase`. A platform mismatch or
three failed pulls stops the build. Local builds without the flag use ECR.

```sh
python3 -I -B -m unittest discover -s runtime
python3 -I -B runtime/image.py dev target/runtime-dev
python3 -I -B runtime/image.py desktop target/runtime-desktop
```

For a local opt-in build after reviewing the terms below, run

```sh
python3 -I -B runtime/image.py assistant target/runtime-assistant
```

The host fetches pinned inputs and Trivy's vulnerability database. A
pre-populated directory passed as `--cache DIR` can supply `apks/<filename>`
plus `desktop/<filename>` for desktop or `claude.tgz` and `bash.apk` for
assistant, all with the same checksum verification. Keep the
base image and scanner database available separately. Alpine mirrors may
retire packages. Restore the original verified inputs or review a new
version when this happens. Never silently substitute a newer package.

- The [lock](packages.sha256) lists exact APK files from Alpine main and
  community. Verify replacements against signed indexes on ARM64, refresh
  the dependency closure and review changes to licenses and hashes.
  The [catalog](templates.json) separately pins the assistant-only Alpine
  Bash package. Review its GPL terms before any distribution. The development
  stage remains unchanged. APK checks signatures during offline installation. The optional npm
  archive is hashed before extracting just its executable and license.
- The [desktop lock](desktop.sha256) adds the signed packages for a local
  Linux desktop. Compare [component terms](desktop-notices.md) with each
  package. The builder checks installed versions, license strings and
  architecture, and adds the exact upstream recipe links to the generated
  notices. Retain those notices alongside the SBOM. Complete the license
  and source review before any external distribution.
- BuildKit receives a temporary allowlisted context. No project checkout,
  home directory, keys or secret build arguments are needed. Installation
  runs without network access. A synthetic marker in the host environment
  and excluded file must be absent from logs, history, image configuration
  and every saved layer, including content deleted by later layers.
- `build.json` records target, base, flags, lock hash, observed versions,
  unique local tag, manifest digest and config digest. The latter identifies
  the configuration in the saved archive. The manifest source is either
  the BuildKit descriptor or, on classic drivers, the verified OCI manifest
  from Docker save. An exported manifest can differ from a registry
  manifest. Compare like sources before deployment. Builder and compression differences
  can change digests. A successful local build does not approve a new digest.
- `scan.json` must match the saved configuration, include Alpine package
  inventory and contain no HIGH or CRITICAL findings, including unfixed
  ones. `sbom.cdx.json` is the CycloneDX inventory. CI retains only these
  reports and the build record for dev and desktop plus the generated desktop
  notices. Keep raw archives, logs, caches
  and BuildKit metadata local. Only use results from a successful run.

## Runtime contract

The [Dockerfile](Dockerfile) sets user and group 10001, working directory
`/workspace` and [Tini](https://github.com/krallin/tini) as PID 1.
Tini forwards signals to the process group, reaps orphans and reports
the child's exit status. The default shell exits at EOF.

The [verification launcher](image.py) supplies **required runtime flags**.
A plain Docker invocation cannot inherit a read-only root filesystem from
an image. Keep these defaults in the future lifecycle adapter for #7.

- No host mounts, network, extra privileges, capabilities or runtime pulls.
  Use a read-only root, one CPU, 512 MiB RAM and a 64-process ceiling.
- Mount private, nodev, nosuid tmpfs directories owned by 10001 with mode
  0700. Allow 128 MiB for the disposable workspace, 64 MiB for temporary
  data including HOME and XDG caches, and 8 MiB for CLAUDE_CONFIG_DIR at
  `/run/claude`. No host Claude settings are shared.
- [Guest probes](guest.py) test ownership, root mount flags, prohibited
  writes, allowed writes and orphan reaping. The host checks exit 37 and a
  SIGTERM handler exiting 42. Test containers carry a random per-run owner
  label and cleanup checks that no matching containers remain.
- Interrupting a run removes its temporary inputs on unwind. An interrupted
  download may wait for bounded curl retries. After an abrupt kill, inspect
  the printed owner label and local tag before removing only that run's
  resources. Never prune shared layers or delete another task's workspace.

The disposable mount exercises permissions only. For persistent workspaces
in #8, copy approved regular files into a separate revision as 10001:10001.
Preserve the approved executable bit, strip setuid, setgid and foreign
metadata, and reject links and special files. Preview exports and write
as the receiving user without reusing guest ownership. Retain the previous
revision and test recovery on a copy before changing UID or layout.

## Risk, licenses and rollback

Local ARM64 verification on 2026-12-26 used Trivy 0.77.0 with the
07:15 UTC database. Upgrading the BusyBox family from 1.38.0-r9 to
1.38.0-r13 resolved three HIGH results for CVE-2026-124747. Both final
scans reported 45 Alpine packages and zero findings. Trivy warned that
Alpine 3.25 was absent from its end-of-life list. The scan cannot establish
support lifetime or assess the internals of the standalone Claude binary.
The assistant SBOM adds that executable's SHA-256 and license separately.

Fencel's Apache-2.0 license covers its own code. Review individual package
licenses in the scan and SBOM, including Git and BusyBox (GPL), Python
(PSF), ripgrep and Tini (permissive licenses). Preserve notices and meet
applicable corresponding-source obligations before any distribution.
Review the [Claude Code terms](https://code.claude.com/docs/en/legal-and-compliance)
separately. Keep the executable unmodified, preserve its license and native
authentication, and require the user's own authorized account. This local
check grants no redistribution rights. CI does not package Claude Code.

There is no previous published image. Retain the last verified image,
digest, catalog, reports and matching workspace revision together. On
failure, stop new starts, restore that exact verified manifest by digest
and verify recovery on a copy. If unavailable, leave workspaces intact and
block startup. Never rebuild a previous version and assume identity.
Registry publication, signing and distribution review belong to #20.
See [Docker security](https://docs.docker.com/engine/security/) for the
daemon trust boundary. Do not grant the GUI access to a Docker socket.
