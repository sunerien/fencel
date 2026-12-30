"""Build and verify one native Linux image without exposing host project data."""

import argparse
import concurrent.futures
import gzip
import hashlib
import io
import json
import os
import re
import secrets
import shutil
import signal
import subprocess
import tarfile
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
CATALOG = json.loads((HERE / "templates.json").read_text())
PLATFORM = CATALOG["platform"]
EPOCH = "1798156800"


def require_native(platform):
    if platform not in ("linux/aarch64", "linux/arm64"):
        raise ValueError("Only native linux/arm64 is supported. Emulation is disabled.")


def verify(path, expected):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    if digest.hexdigest() != expected:
        raise ValueError(f"checksum mismatch for {path.name}")


def check_stream(stream, marker):
    tail = b""
    while block := stream.read(65536):
        data = tail + block
        if marker in data:
            raise ValueError("synthetic canary detected")
        tail = data[-len(marker) :]


def check_archive(path, marker):
    with tarfile.open(path) as archive:
        manifest = json.load(archive.extractfile("manifest.json"))
        if len(manifest) != 1:
            raise ValueError("expected a single saved image")
        for entry in manifest:
            for name in entry["Layers"]:
                with archive.extractfile(name) as raw:
                    prefix = raw.peek(4)[:4]
                    if prefix == b"\x28\xb5\x2f\xfd":
                        raise ValueError("unsupported zstd layer")
                    stream = gzip.GzipFile(fileobj=raw) if prefix[:2] == b"\x1f\x8b" else raw
                    check_stream(stream, marker)
        config = archive.extractfile(manifest[0]["Config"]).read()
        if marker in config:
            raise ValueError("synthetic canary detected in config")
        return "sha256:" + hashlib.sha256(config).hexdigest()


def options(owner):
    flags = [
        "--pull=never",
        "--platform=linux/arm64",
        "--network=none",
        "--read-only",
        "--security-opt=no-new-privileges",
        "--cap-drop=ALL",
        "--memory=512m",
        "--cpus=1",
        "--pids-limit=64",
        f"--label=dev.fencel.check={owner}",
    ]
    for path, size in [("/tmp", "64m"), ("/workspace", "128m"), ("/run/claude", "8m")]:
        flags.append(f"--tmpfs={path}:rw,nodev,nosuid,size={size},mode=0700,uid=10001,gid=10001")
    return flags


def fetch(item):
    url, path, _ = item
    subprocess.run(
        [
            "curl",
            "--proto",
            "=https",
            "-fsSL",
            "--retry",
            "3",
            "--max-time",
            "180",
            "-o",
            path,
            url,
        ],
        check=True,
    )


def base_sources():
    repository = "public.ecr.aws/docker/library/alpine"
    digest = CATALOG["base"].removeprefix(repository + "@")
    if not re.fullmatch("sha256:[a-f0-9]{64}", digest):
        raise ValueError("expected a pinned Alpine digest")
    return [
        f"{repo}@{digest}"
        for repo in (repository, "docker.io/library/alpine", "mirror.gcr.io/library/alpine")
    ]


def prefetch():
    for source in base_sources():
        print("Pull pinned base", source, flush=True)
        try:
            docker("pull", "--platform", PLATFORM, source, timeout=120)
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
            continue
        require_native(docker("image", "inspect", "--format", "{{.Os}}/{{.Architecture}}", source))
        return source
    raise RuntimeError("all pinned Alpine sources failed")


def dockerfile(source):
    recipe = (HERE / "Dockerfile").read_text()
    header = "FROM " + CATALOG["base"] + " AS dev"
    if source not in base_sources() or not recipe.startswith(header + "\n"):
        raise ValueError("base digest drift")
    return recipe.replace(header, f"FROM {source} AS dev", 1)


def locked_inputs(context, target):
    if target not in ("dev", "assistant", "desktop"):
        raise ValueError("unknown template")
    items = []
    locks = [("packages.sha256", "apks")]
    if target == "desktop":
        locks.append(("desktop.sha256", "desktop"))
    for lock, directory in locks:
        for line in (HERE / lock).read_text().splitlines():
            checksum, source = line.split()
            if not re.fullmatch(r"(?:main|community)/aarch64/[A-Za-z0-9_.+-]+\.apk", source):
                raise ValueError("invalid APK location")
            items.append(
                (CATALOG["packages"] + source, context / directory / Path(source).name, checksum)
            )
    if target == "assistant":
        cli = CATALOG["claude"]
        shell = CATALOG["bash"]
        items.append((CATALOG["packages"] + shell["source"], context / "bash.apk", shell["sha256"]))
        items.append((cli["source"], context / "claude.tgz", cli["sha256"]))
    return items


def desktop_versions(packages):
    components = CATALOG["desktop"]
    if len(packages) != len(components) or {p["name"] for p in packages} != set(components):
        raise ValueError("missing desktop component")
    versions = []
    for pkg in packages:
        if pkg["arch"] != "aarch64" or [pkg["version"], pkg["license"]] != components[pkg["name"]]:
            raise ValueError("unexpected desktop component")
        versions.append(f"{pkg['name']} {pkg['version']}")
    return versions


def desktop_notices(context, items):
    """Read only the bounded control record of each checksum-verified APK."""
    lines = [(HERE / "desktop-notices.md").read_text().rstrip(), ""]
    for source, path, _ in items:
        if path.parent.name != "desktop":
            continue
        with gzip.open(path, "rb") as archive:
            header = io.BytesIO(archive.read(65536))
        with tarfile.open(fileobj=header, mode="r:", ignore_zeros=True) as tar:
            member = next(item for item in tar if item.name == ".PKGINFO")
            if not member.isfile() or member.size > 32768:
                raise ValueError("invalid package record")
            info = dict(
                line.split(" = ", 1)
                for line in tar.extractfile(member).read().decode().splitlines()
                if " = " in line
            )
        name, version, origin = (info[k] for k in ("pkgname", "pkgver", "origin"))
        if (
            f"{name}-{version}.apk" != path.name
            or info["arch"] not in ("noarch", "aarch64")
            or not re.fullmatch("[0-9a-f]{40}", info["commit"])
            or not re.fullmatch("[A-Za-z0-9_.+-]+", origin)
        ):
            raise ValueError("package identity mismatch")
        repo = source.split("/")[-3]
        recipe = f"https://gitlab.alpinelinux.org/alpine/aports/-/blob/{info['commit']}/{repo}/{origin}/APKBUILD"
        lines.append(f"- [{name} {version}]({recipe}) — {info['license']}")
    (context / "desktop-notices.md").write_text("\n".join(lines) + "\n")


def prepare(context, target, cache, base):
    items = locked_inputs(context, target)
    for _, dest, _ in items:
        dest.parent.mkdir(exist_ok=True)
    print("Download locked inputs", flush=True)
    if cache:
        for _, dest, _ in items:
            shutil.copyfile(cache / dest.relative_to(context), dest)
    else:
        with concurrent.futures.ThreadPoolExecutor(5) as pool:
            list(pool.map(fetch, items))
    print("Verify checksums", flush=True)
    for _, dest, checksum in items:
        verify(dest, checksum)
    if target == "assistant":
        with tarfile.open(context / "claude.tgz") as archive:
            for name in ("claude", "LICENSE.md"):
                member = archive.getmember("package/" + name)
                if not member.isfile():
                    raise ValueError("expected regular package member")
                with (context / name).open("wb") as out:
                    shutil.copyfileobj(archive.extractfile(member), out)
    (context / "Dockerfile").write_text(dockerfile(base))
    allow = ["*", "!apks/"]
    if target == "assistant":
        allow += ["!bash.apk", "!claude", "!LICENSE.md"]
    if target == "desktop":
        desktop_notices(context, items)
        allow += ["!desktop/", "!desktop-notices.md"]
        for name in ("desktop.py", "jwmrc", "start.html"):
            shutil.copyfile(HERE / name, context / name)
            allow.append("!" + name)
    (context / ".dockerignore").write_text("\n".join(allow) + "\n")


DOCKER = ["docker"]


def docker(*args, timeout=600, **kwargs):
    return subprocess.check_output([*DOCKER, *args], timeout=timeout, **kwargs).decode().strip()


def manifest_digest(metadata, archive, config):
    # The Docker driver can put the config ID in containerimage.digest.
    descriptor = metadata.get("containerimage.descriptor", {})
    if descriptor.get("digest"):
        return descriptor["digest"], "buildkit"

    # Classic engines only expose the saved, potentially recompressed manifest.
    with tarfile.open(archive) as saved:
        index = json.load(saved.extractfile("index.json"))
        (entry,) = index["manifests"]
        digest = entry["digest"]
        data = saved.extractfile("blobs/sha256/" + digest.removeprefix("sha256:")).read()
        if digest != "sha256:" + hashlib.sha256(data).hexdigest():
            raise ValueError("export manifest digest mismatch")
        if json.loads(data)["config"]["digest"] != config:
            raise ValueError("export manifest config mismatch")
        return digest, "docker-save"


def build(context, output, target, marker):
    tag = f"fencel-local:{target}-{CATALOG['version']}-{secrets.token_hex(5)}"
    log = output / "build.log"
    args = [
        "--builder",
        "default",
        "--platform",
        PLATFORM,
        "--network=none",
        "--provenance=false",
        "--target",
        target,
        "--build-arg",
        "SOURCE_DATE_EPOCH=" + EPOCH,
    ]
    print("Extract and assemble", tag, flush=True)
    (context / "private.env").write_bytes(marker)
    metadata = output / "metadata.json"
    with log.open("wb") as stream:
        result = subprocess.run(
            [
                *DOCKER,
                "buildx",
                "build",
                *args,
                "--load",
                "--progress=plain",
                "--metadata-file",
                metadata,
                "-t",
                tag,
                context,
            ],
            stdout=stream,
            stderr=subprocess.STDOUT,
            check=False,
            env=dict(os.environ, FENCEL_CANARY=marker.decode()),
            timeout=600,
        )
    with log.open("rb") as stream:
        check_stream(stream, marker)
        if result.returncode:
            stream.seek(max(0, stream.tell() - 2048))
            raise RuntimeError("image build failed: " + stream.read().decode(errors="replace"))
    identity = docker("image", "inspect", tag, "--format", "{{.Id}}")
    if marker.decode() in docker("history", "--no-trunc", identity):
        raise ValueError("canary detected in history")
    return identity, tag, args, json.loads(metadata.read_text())


def smoke(identity, owner, assistant):
    flags = options(owner)

    def run(*command):
        return docker("run", "--rm", *flags, identity, *command)

    print("Startup and lifecycle checks", flush=True)
    run("python3", "-I", "-c", (HERE / "guest.py").read_text())
    events = run("python3", "-I", "-B", "-c", (HERE / "check_egress.py").read_text())
    cases = "direct private metadata ipv6 udp dns alternate-proxy without-proxy changed-proxy"
    if events.splitlines() != [f"denied {case}" for case in cases.split()]:
        raise ValueError("incomplete egress checks")
    print(events, flush=True)
    versions = [
        run("git", "--version"),
        run("python3", "-V"),
        run("rg", "--version").splitlines()[0],
        run("/sbin/tini", "--version"),
    ]
    for tool, result in zip(["Git", "Python", "ripgrep", "Tini"], versions):
        if f"{tool} {result.split()[-1]}" not in CATALOG["tools"].split(" · "):
            raise ValueError(f"{tool} version mismatch")
    if assistant:
        versions.append(run("/bin/bash", "--noprofile", "--norc", "-c", 'echo "$BASH_VERSION"'))
        if not versions[-1].startswith("5.3.9("):
            raise ValueError("Bash version mismatch")
        versions.append(run("claude", "--version"))
        if CATALOG["claude"]["version"] != versions[-1].split()[0]:
            raise ValueError("Claude Code version mismatch")
    else:
        run("sh", "-ec", "test ! -e /usr/local/bin/claude")
    try:
        run("sh", "-c", "exit 37")
    except subprocess.CalledProcessError as exc:
        if exc.returncode != 37:
            raise
    else:
        raise ValueError("task exit status lost")
    child = docker(
        "run",
        "-d",
        *flags,
        identity,
        "python3",
        "-I",
        "-c",
        "import signal,sys; signal.signal(signal.SIGTERM,lambda *_:sys.exit(42)); "
        "print('armed',flush=True); signal.pause()",
    )
    for _ in range(50):
        if docker("logs", child) == "armed":
            break
        time.sleep(0.1)
    else:
        raise TimeoutError("signal handler did not start")
    docker("stop", "--time", "4", child)
    if docker("wait", child) != "42":
        raise ValueError("lost SIGTERM or exit status")
    return versions


def desktop_smoke(identity, owner):
    def run(*command):
        return docker("run", "--rm", *options(owner), identity, *command, timeout=50)

    installed = run(
        "apk",
        "query",
        "--installed",
        "--format",
        "json",
        "--fields",
        "name,version,license,arch",
        *CATALOG["desktop"],
    )
    versions = desktop_versions(json.loads(installed))
    result = run("python3", "-I", "-B", "-c", (HERE / "check_desktop.py").read_text())
    if result != "desktop checks passed":
        raise ValueError("incomplete desktop checks")
    return versions


def validate_scan(report, expected):
    if report["Metadata"]["ImageID"] != expected:
        raise ValueError("scan identity mismatch")
    if not any(r["Type"] == "alpine" and r.get("Packages") for r in report["Results"]):
        raise ValueError("missing Alpine inventory")
    for result in report["Results"]:
        for finding in result.get("Vulnerabilities", []):
            if finding["Severity"] in ("HIGH", "CRITICAL"):
                raise ValueError(f"{finding['Severity']} finding {finding['VulnerabilityID']}")


def audit(output, report):
    command = [
        "trivy",
        "image",
        "--input",
        output / "image.tar",
        "--skip-java-db-update",
        "--offline-scan",
        "--no-progress",
        "--scanners",
        "vuln",
    ]
    scan = output / "scan.json"
    subprocess.run([*command, "--format", "json", "--output", scan], check=True)
    sbom = output / "sbom.cdx.json"
    subprocess.run(
        [*command, "--skip-db-update", "--format", "cyclonedx", "--output", sbom], check=True
    )
    if report["target"] == "assistant":
        # The native executable has no APK record. Identify it without claiming scanner coverage.
        doc = json.loads(sbom.read_text())
        doc["components"].append(
            {
                "type": "application",
                "name": "Claude Code",
                "version": CATALOG["claude"]["version"],
                "hashes": [{"alg": "SHA-256", "content": report["binarySha256"]}],
                "licenses": [{"license": {"name": "Anthropic proprietary terms"}}],
            }
        )
        sbom.write_text(json.dumps(doc, indent=2) + "\n")
    validate_scan(json.loads(scan.read_text()), report["configDigest"])


def main():
    def interrupted(*_):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, interrupted)
    if shutil.which("trivy") is None:
        raise SystemExit("Install Trivy before building")

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=["dev", "assistant", "desktop"])
    parser.add_argument("output", type=Path)
    parser.add_argument("--cache", type=Path, help="read predownloaded inputs with checksum checks")
    parser.add_argument(
        "--prefetch-base", action="store_true", help="try digest-matched Alpine mirrors"
    )
    args = parser.parse_args()
    endpoint = docker("context", "inspect", "--format", "{{.Endpoints.docker.Host}}")
    if (
        os.getenv("DOCKER_HOST")
        or os.getenv("DOCKER_CONTEXT")
        or not endpoint.startswith("unix:///")
    ):
        raise ValueError("select a local Unix socket context without endpoint overrides")
    DOCKER.extend(["--host", endpoint])
    require_native(docker("info", "--format", "{{.OSType}}/{{.Architecture}}"))
    args.output.mkdir(parents=True, exist_ok=False)
    assistant = args.target == "assistant"
    marker = secrets.token_hex(24).encode()
    with tempfile.TemporaryDirectory() as tmp:
        context = Path(tmp)
        base = prefetch() if args.prefetch_base else CATALOG["base"]
        prepare(context, args.target, args.cache, base)
        if args.target == "desktop":
            shutil.copyfile(context / "desktop-notices.md", args.output / "desktop-notices.md")
        binary_hash = None
        if assistant:
            with (context / "claude").open("rb") as binary:
                digest = hashlib.sha256()
                for block in iter(lambda: binary.read(1024 * 1024), b""):
                    digest.update(block)
                binary_hash = digest.hexdigest()
        identity, tag, flags, metadata = build(context, args.output, args.target, marker)
    owner = secrets.token_hex(12)
    print("Test owner", owner, flush=True)
    try:
        versions = smoke(identity, owner, assistant)
        if args.target == "desktop":
            versions.extend(desktop_smoke(identity, owner))
        archive = args.output / "image.tar"
        docker("image", "save", "-o", archive, identity)
        config = check_archive(archive, marker)
        manifest, source = manifest_digest(metadata, archive, config)
    finally:
        selector = f"label=dev.fencel.check={owner}"
        for cid in docker("ps", "-aq", "--no-trunc", "--filter", selector).splitlines():
            docker("rm", "-f", cid)
        if docker("ps", "-aq", "--filter", selector):
            raise RuntimeError("test container cleanup incomplete")
    report = {
        "target": args.target,
        "version": CATALOG["version"],
        "base": base,
        "catalogBase": CATALOG["base"],
        "configDigest": config,
        "manifestDigest": manifest,
        "manifestSource": source,
        "tag": tag,
        "buildArgs": flags,
        "versions": versions,
        "packagesSha256": hashlib.sha256((HERE / "packages.sha256").read_bytes()).hexdigest(),
    }
    if args.target == "desktop":
        report["desktopPackagesSha256"] = hashlib.sha256(
            (HERE / "desktop.sha256").read_bytes()
        ).hexdigest()
        report["desktopNoticesSha256"] = hashlib.sha256(
            (args.output / "desktop-notices.md").read_bytes()
        ).hexdigest()
    if assistant:
        report["binarySha256"] = binary_hash
        report["bashSha256"] = CATALOG["bash"]["sha256"]
    (args.output / "build.json").write_text(json.dumps(report, indent=2) + "\n")
    audit(args.output, report)
    print(identity, versions)


if __name__ == "__main__":
    main()
