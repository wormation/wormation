"""Optional BuildKit dependency cache. Only the release publisher writes GHCR."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import time
import tomllib

import images
import releases
from images import ARCHES, require


PACKAGE = "ghcr.io/wormation/wormation-buildcache"
ROOT = Path(".wormation/images/cache")
DOCKERFILE = Path("docker/Dockerfile")
# Allow one reviewed transition from v0.84.1–v0.86.0 to the mount-enabled
# Dockerfile. Any subsequent Dockerfile change requires a fresh cache.
PRE_SEED_DOCKERFILE = "6704d68a72b703a45ca7e1e56cb7fda2237c8c1625429493d72b526f96434191"
FIRST_SEED_DOCKERFILE = "3537bbbe5181ed4e59110666d09154b88757d6c26327221cd8ad424bef4f97fd"
SEED_ARG = "RELEASE_CARGO_SEED=1"


def reference(arch, key):
    require(arch in ARCHES and re.fullmatch("[a-f0-9]{64}", key), "Invalid cache identity")
    return f"{PACKAGE}:rust-{arch}-{key}"


def check_layout(layout):
    """Verify the complete OCI closure before importing or promoting a cache."""
    def blob(desc):
        digest = images.checked_digest(desc["digest"])
        path = layout / "blobs" / "sha256" / digest.split(":")[1]
        require(not desc.get("urls") and not path.is_symlink() and path.stat().st_size == desc["size"],
                f"Invalid cache descriptor: {digest}")
        with path.open("rb") as stream:
            require("sha256:" + hashlib.file_digest(stream, "sha256").hexdigest() == digest,
                    f"Corrupt cache blob: {digest}")
        return path

    [entry] = json.loads((layout / "index.json").read_text())["manifests"]
    require(entry["mediaType"] == "application/vnd.oci.image.manifest.v1+json", "Expected one OCI manifest")
    manifest = json.loads(blob(entry).read_bytes())
    config = manifest["config"]
    require(config["mediaType"] == "application/vnd.buildkit.cacheconfig.v0", "Expected a BuildKit cache")
    require(json.loads(blob(config).read_bytes())["records"] and manifest["layers"], "Empty BuildKit cache")
    for layer in manifest["layers"]:
        blob(layer)
    print(f"Checked {sum(layer['size'] for layer in manifest['layers'])} cache bytes", flush=True)
    return entry["digest"]


def copy(source, destination):
    subprocess.run(["regctl", "image", "copy", source, destination], check=True, timeout=180)


def build_target(arch, target, *options):
    subprocess.run(["docker", "buildx", "build", "--platform", f"linux/{arch}", "-f", str(DOCKERFILE),
                    "--target", target, *options, "."], check=True, timeout=180)


def previous_tag():
    # A rehearsal may be on a new commit after the last tag. On a tag build
    # exclude HEAD itself. Only consider tags reachable from this history.
    tags = subprocess.check_output(
        ["git", "tag", "--merged", "HEAD^", "--sort=-version:refname", "--list", "v*"],
        text=True, timeout=10)
    return next((tag for tag in tags.splitlines() if re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag)), None)


def external_packages(lock):
    # Bound growth of stale artifacts between releases. Cargo still checks
    # features and the actual dependency graph on every seeded cook.
    return [p for p in tomllib.loads(lock)["package"] if "source" in p]


def discard_seed_layers():
    # Free the superseded snapshots before the real build. Keep the Cargo
    # mount. Never prune the default builder or a local developer's builder.
    builder = os.environ.get("RELEASE_BUILDER", "")
    if (os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and re.fullmatch(r"builder-[a-f0-9-]{36}", builder)):
        subprocess.run(["docker", "buildx", "prune", "--builder", builder, "--force",
                        "--filter", "type=regular"], check=True, timeout=60)


def seed(root, arch, key):
    """Prime the job's disposable builder on an exact miss, never the release tree."""
    tag = previous_tag()
    if not tag:
        return
    ref = f"refs/tags/{tag}^{{commit}}"
    previous = subprocess.check_output(["git", "show", f"{ref}:docker/Dockerfile"], timeout=10)
    current = DOCKERFILE.read_bytes()
    legacy = (hashlib.sha256(previous).hexdigest() == PRE_SEED_DOCKERFILE
              and hashlib.sha256(current).hexdigest() == FIRST_SEED_DOCKERFILE)
    if not legacy and previous != current:
        print(f"Skipping {tag}: Dockerfile changed")
        return
    lock = subprocess.check_output(["git", "show", f"{ref}:Cargo.lock"], text=True, timeout=10)
    if external_packages(lock) != external_packages(Path("Cargo.lock").read_text()):
        print(f"Skipping {tag}: external packages changed")
        return

    # Reconstruct the prior recipe from tracked inputs without checking out
    # another revision or trusting a recipe supplied by the registry.
    recipe = root / "previous"
    archive = subprocess.check_output(["git", "archive", ref, "docker/Dockerfile", ".dockerignore",
                                       "Cargo.toml", "Cargo.lock", "crates", "proto", "examples/plugins/code",
                                       "examples/plugins/hello", "examples/node-smoke-tests/*.json",
                                       "docs/modules/development/pages", "docs/modules/setup/pages",
                                       "docs/modules/ai/pages"], timeout=30)
    build = ["docker", "buildx", "build", "--platform", f"linux/{arch}"]
    subprocess.run([*build, "-f", "docker/Dockerfile", "--target", "release-recipe",
                    "--output", f"type=local,dest={recipe}/src", "-"],
                   input=archive, check=True, timeout=60)
    old_key = hashlib.sha256(previous + (recipe / "src/recipe.json").read_bytes()).hexdigest()
    if old_key == key:
        return
    layout = root / "previous-cache"
    try:
        source = reference(arch, old_key)
        print(f"Seeding Cargo from {tag}: {source}", flush=True)
        copy(source, f"ocidir://{layout}:latest")
        digest = check_layout(layout)
        # Only the seed step may see the old planner. It copies target/
        # from both cached cooks into a cache mount, then marks it ready.
        dockerfile = previous + b"\n" + Path("docker/seed-cargo.Dockerfile").read_bytes()
        try:
            subprocess.run([*build, "-f", "-", "--build-context", f"planner={recipe}",
                            "--cache-from", f"type=local,src={layout},digest={digest}",
                            *([] if legacy else ["--build-arg", SEED_ARG]),
                            "--target", "seed-cargo", "--no-cache-filter", "seed-cargo",
                            "--output", "type=cacheonly", "."],
                           input=dockerfile, check=True, timeout=90)
        finally:
            discard_seed_layers()
    finally:
        shutil.rmtree(layout, ignore_errors=True)


def restore(root, arch):
    # BuildKit still checks its own keys. The reference avoids downloading
    # unrelated graphs, and simultaneous releases can seed different recipes.
    recipe = root / "recipe"
    build_target(arch, "release-recipe", "--output", f"type=local,dest={recipe}")
    key = hashlib.sha256(DOCKERFILE.read_bytes() + (recipe / "recipe.json").read_bytes()).hexdigest()
    ref = reference(arch, key)
    layout = root / "input"
    print(f"Looking up {ref}", flush=True)
    try:
        copy(ref, f"ocidir://{layout}:latest")
        digest = check_layout(layout)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        # A partial download can leave gigabytes on a hosted runner.
        shutil.rmtree(layout, ignore_errors=True)
        print(f"::warning::Exact cache unavailable: {error}", flush=True)
        return key, None
    return key, f"type=local,src={layout},digest={digest}"


def export(root, arch, key, commit):
    # Use the builder that just passed verification. Export only the two cook
    # stages, never the final server, worker or UI targets.
    layout = root / "layout"
    build_target(arch, "release-deps", "--build-arg", SEED_ARG, "--output", "type=cacheonly", "--cache-to",
                 f"type=local,dest={layout},mode=max,oci-mediatypes=true,image-manifest=true,"
                 "compression=zstd,compression-level=1")
    record = dict(arch=arch, key=key, commit=commit, digest=check_layout(layout))
    (root / "cache.json").write_text(json.dumps(record))


def promote(root, arch, commit):
    record = json.loads((root / "cache.json").read_text())
    require(record["arch"] == arch and record["commit"] == commit, "Wrong cache architecture or revision")
    ref = reference(arch, record["key"])
    layout = root / "layout"
    digest = check_layout(layout)
    require(record["digest"] == digest, "Changed cache manifest")
    copy(f"ocidir://{layout}@{digest}", ref)


def optional(operation, *args):
    started = time.monotonic()
    try:
        return operation(*args)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"::warning::Skipping cache {operation.__name__}: {error}", flush=True)
    finally:
        print(f"Cache {operation.__name__}: {time.monotonic() - started:.1f}s", flush=True)


if __name__ == "__main__":
    tag, commit = os.environ["GITHUB_REF_NAME"], os.environ["GITHUB_SHA"]
    releases.require_tag_workflow(tag, commit)
    images.assert_tag(tag, commit)
    for cpu in ARCHES:
        directory = ROOT / f"rust-{cpu}-cache"
        if directory.is_dir():
            optional(promote, directory, cpu, commit)
