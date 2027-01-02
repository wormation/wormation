"""Build and test images without publishing them."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
from uuid import uuid4

import images
import releases
from images import ARCHES, SERVICES, require, run

ROOT = Path(".wormation/images")
PREFIX = releases.PREFIX.removesuffix("-")


def command(*args, env=None):
    subprocess.run(args, env=env, check=True)


def architectures(choice):
    machine = run("docker", "info", "--format", "{{.Architecture}}").strip()
    native = {"aarch64": "arm64", "x86_64": "amd64"}.get(machine, machine)
    if choice == "native":
        require(native in ARCHES, f"Unsupported Docker CPU: {machine}")
        return [native]
    return sorted(ARCHES, key=lambda a: a != native) if choice == "all" else [choice]


def check_tools(release):
    tools = ["docker", "bash", "node", "jq", "curl", "openssl"]
    if release:
        tools.extend(["cargo", "cargo-deny", "pnpm"])
    missing = [tool for tool in tools if not shutil.which(tool)]
    require(not missing, "Missing local build tools: " + ", ".join(missing))
    require(os.access("admin-ui/node_modules/.bin/buf", os.X_OK),
            "Run pnpm install --frozen-lockfile before building images")
    run("docker", "compose", "version")
    run("docker", "buildx", "version")


def upgrade_from(tag, arches):
    previous = os.environ.get("CHECK_UPGRADE_FROM")
    if not previous:
        return
    require(arches == ["amd64"], "Use CHECK_UPGRADE_FROM with just images amd64")
    require(re.fullmatch(r"v\d+\.\d+\.\d+", previous) and releases.version(previous) < releases.version(tag),
            f"Expected an earlier stable release than {tag}")
    for service in SERVICES:
        image = f"ghcr.io/wormation/wormation-{service}:{previous}"
        command("docker", "pull", "--platform=linux/amd64", image)


def release_commit(tag, *, rehearsal=False):
    require(re.fullmatch(r"v\d+\.\d+\.\d+", tag), "Expected vMAJOR.MINOR.PATCH")
    ref = "HEAD" if rehearsal else f"refs/tags/{tag}^{{commit}}"
    commit = run("git", "rev-parse", "--verify", ref).strip()
    require(commit == run("git", "rev-parse", "HEAD").strip(), "Check out the requested tag first")
    require(not run("git", "status", "--porcelain", "--untracked-files=all"),
            "Release images require a clean checkout, including untracked files")
    run("git", "cat-file", "-e", f"{commit}:docker/local_images.py")
    command(sys.executable, "docker/check-release.py", "--tag", tag)
    return commit


def fingerprint(directory):
    checksums = {}
    for service in SERVICES:
        with (directory / f"{service}.tar").open("rb") as stream:
            checksums[service] = hashlib.file_digest(stream, "sha256").hexdigest()
    return checksums


def verify_arch(directory, tag, commit, arch, env):
    images.process(directory, PREFIX, tag, commit, arch, False, env["IMAGE_PREFIX"])
    server = f"{env['IMAGE_PREFIX']}-server:{tag}"
    command(sys.executable, "docker/check-release.py", "--image", server, env=env)
    for service in ("server", "worker"):
        ref = f"{env['IMAGE_PREFIX']}-{service}:{tag}"
        version = run("docker", "run", "--rm", ref, "--version", env=env).strip()
        require(version == f"wormation-{service} {tag[1:]}", f"Wrong binary: {version}")
        command("docker", "run", "--rm", "--entrypoint", "sh", ref, "-ec",
                'test "$(id -u)" = 10001 && test -s "$WORMATION_CODE_COMPONENT"', env=env)
    command("docker", "run", "--rm", "-e", "WORMATION_API_UPSTREAM=127.0.0.1:8080",
            f"{env['IMAGE_PREFIX']}-admin-ui:{tag}", "nginx", "-t", env=env)
    command("bash", "docker/check-notices.sh", env=env)
    command("bash", "docker/check-stack.sh", env=env)


def build(root, tag, commit, arches, release, *, rehearsal=False, cache_from=None, cache_arg=None):
    started = time.monotonic()
    check_tools(release)
    if release:
        command("cargo", "fetch", "--locked")
        command("just", "licenses", str(root / "notices"))
    else:
        upgrade_from(tag, arches)
    for arch in arches:
        directory = root / arch
        directory.mkdir(exist_ok=True)
        # Local test tags never shadow an installed GHCR image or the other CPU.
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(("WORMATION_", "POSTGRES_", "COMPOSE_", "BUILDX_BAKE_"))}
        prefix = f"wormation-prepare-{uuid4().hex}" if release else "wormation-local"
        env.update(IMAGE_PREFIX=f"{prefix}-{arch}", IMAGE_TAG=tag,
                   IMAGE_EXPORT=str(directory), WORMATION_BUILD_COMMIT=commit,
                   DOCKER_DEFAULT_PLATFORM=f"linux/{arch}")
        env.pop("FRESH_NOTICES", None)
        if release:
            env.pop("CHECK_UPGRADE_FROM", None)
            env["FRESH_NOTICES"] = str(root / "notices" / arch)
        print(f"Building {tag} for linux/{arch}", flush=True)
        cache_options = []
        for service in ("server", "worker"):
            if cache_arg:
                cache_options.extend(["--set", f"{service}.args.{cache_arg}"])
            if cache_from:
                cache_options.extend(["--set", f"{service}.cache-from={cache_from}"])
        command("docker", "buildx", "bake", "-f", "docker-bake.hcl", "--provenance=false",
                "--set", f"*.platform=linux/{arch}", *cache_options,
                *(["--pull"] if release else []), env=env)
        try:
            verify_arch(directory, tag, commit, arch, env)
        finally:
            if release:
                # The archives are retained for publication. Only remove the
                # temporary tags belonging to this specific preparation.
                refs = [f"{env['IMAGE_PREFIX']}-{s}:{tag}" for s in SERVICES]
                subprocess.run(["docker", "image", "rm", *refs], stdout=subprocess.DEVNULL)
        if release:
            shutil.copyfile(directory / f"{arch}.json", root / f"{arch}.json")
    if release:
        shutil.rmtree(root / "notices")
        require(release_commit(tag, rehearsal=rehearsal) == commit, "Source changed during build")
        ready = {arch: fingerprint(root / arch) for arch in arches}
        (root / "verified.json").write_text(json.dumps(ready))
    print(f"Verified {len(arches) * len(SERVICES)} local images in {time.monotonic() - started:.1f}s")


def prepared(root, tag, commit):
    ready = root / "verified.json"
    require(ready.is_file(), f"No verified release. Run just images-prepare {tag} first")
    expected = images.records(root, PREFIX, tag, commit)
    require(json.loads(ready.read_text()) == {arch: fingerprint(root / arch) for arch in ARCHES},
            "Prepared archive changed. Do not publish this set.")
    for arch in ARCHES:
        require((root / arch / f"{arch}.json").read_bytes() == (root / f"{arch}.json").read_bytes(),
                f"Changed verification record for {arch}")
    return expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("build").add_argument("arch", choices=["native", "all", *ARCHES])
    commands.add_parser("prepare").add_argument("tag")
    args = parser.parse_args()
    os.environ["IMAGE_SOURCE"] = f"https://github.com/{releases.REPO}"
    ROOT.mkdir(parents=True, exist_ok=True)
    with (ROOT / "lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            sys.exit("Another local image build is using this checkout")
        if args.command == "build":
            version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
            commit = run("git", "rev-parse", "HEAD").strip()
            with tempfile.TemporaryDirectory(dir=ROOT) as temp:
                build(Path(temp), f"v{version}", commit, architectures(args.arch), False)
            return
        commit = release_commit(args.tag)
        root = ROOT / f"{args.tag}-{commit}"
        if root.exists():
            prepared(root, args.tag, commit)
            print(f"Reusing previously verified archives in {root}")
        else:
            with tempfile.TemporaryDirectory(dir=ROOT) as temp:
                build(Path(temp), args.tag, commit, architectures("all"), True)
                Path(temp).rename(root)
            print(f"Prepared {root}. No images published.")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, RuntimeError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Local Docker images: {error}")
