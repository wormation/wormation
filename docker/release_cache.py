"""Optional BuildKit dependency cache. Only the release publisher writes GHCR."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import time

import images
import releases
from images import ARCHES, require


PACKAGE = "ghcr.io/wormation/wormation-buildcache"
ROOT = Path(".wormation/images/cache")
DOCKERFILE = Path("docker/Dockerfile")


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
        print(f"::warning::Cache unavailable; building from source: {error}", flush=True)
        return key, None
    return key, f"type=local,src={layout},digest={digest}"


def export(root, arch, key, commit):
    # Use the builder that just passed verification. Export only the two cook
    # stages, never the final server, worker or UI targets.
    layout = root / "layout"
    build_target(arch, "release-deps", "--output", "type=cacheonly", "--cache-to",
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
