"""Transfer verified native builds between jobs of the GitHub release workflow."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import tomllib

import images
import local_images as local
import release_cache as cache
import releases
from images import ARCHES, SERVICES, require


def build(root, arch, tag, commit, rehearsal):
    require(local.architectures("native") == [arch], f"Expected a native {arch} Docker engine")
    require(local.release_commit(tag, rehearsal=rehearsal) == commit, "Unexpected checkout")
    root.mkdir(parents=True, exist_ok=False)
    mode = os.environ.get("RELEASE_CACHE", "off")
    key, source = None, None
    enabled = mode in ("read", "write")
    if enabled:
        key, source = cache.optional(cache.restore, cache.ROOT, arch) or (None, None)
        if key and not source:
            cache.optional(cache.seed, cache.ROOT, arch, key)
    local.build(root, tag, commit, [arch], True, rehearsal=rehearsal, cache_from=source,
                cache_arg=cache.SEED_ARG if enabled else None)
    # Each job uploads only its own CPU directory, including the final checksums.
    (root / "verified.json").rename(root / arch / "verified.json")
    if not rehearsal and mode == "write" and key and not source:
        cache.optional(cache.export, cache.ROOT / "output", arch, key, commit)


def collect(root, tag, commit):
    """Validate both artifacts before making even the first registry write."""
    for arch in ARCHES:
        directory = root / arch
        ready = json.loads((directory / "verified.json").read_text())
        require(ready == {arch: local.fingerprint(directory)}, f"Changed {arch} archive")
        shutil.copyfile(directory / f"{arch}.json", root / f"{arch}.json")
    expected = images.records(root, local.PREFIX, tag, commit)
    for arch in ARCHES:
        for service in SERVICES:
            actual = images.archive(root / arch / f"{service}.tar", arch, tag, commit)
            require(actual == expected[service][arch], f"Unexpected {service} archive for {arch}")
    return expected


def publish(root, tag, commit):
    releases.require_tag_workflow(tag, commit)
    expected = collect(root, tag, commit)
    refs = releases.remote()
    require(refs.get(tag) == commit, f"Missing or moved tag {tag}")
    require(tag not in releases.releases(), f"GitHub Release {tag} already exists")
    row = next(r for r in releases.history(refs) if r["tag"] == tag)
    require(row["multi_arch"] and not row["yanked"], f"Ineligible release {tag}")
    releases.pin(row["template"], tag)
    _, review = releases.guidance(row, refs)
    require(not review, f"Review docker/migrations/{tag}.md before publishing")
    for arch in ARCHES:
        images.check_partial(local.PREFIX, tag, arch, {s: expected[s][arch] for s in SERVICES})
    for arch in ARCHES:
        images.process(root / arch, local.PREFIX, tag, commit, arch, True)

    def merge(service):
        index = images.merge(f"{local.PREFIX}-{service}:{tag}", commit, expected[service])
        (root / f"{service}.digest").write_text(index)

    with ThreadPoolExecutor(max_workers=3) as pool:
        list(pool.map(merge, SERVICES))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("build").add_argument("arch", choices=ARCHES)
    commands.add_parser("check")
    commands.add_parser("publish")
    args = parser.parse_args()
    os.environ["IMAGE_SOURCE"] = f"https://github.com/{releases.REPO}"
    commit = os.environ["GITHUB_SHA"]
    rehearsal = os.environ["GITHUB_EVENT_NAME"] == "workflow_dispatch"
    if rehearsal:
        require(os.environ["GITHUB_REF"] == "refs/heads/main", "Rehearse on main")
        version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
        tag = f"v{version}"
    else:
        tag = os.environ["GITHUB_REF_NAME"]
        releases.require_tag_workflow(tag, commit)
    root = local.ROOT / "workflow"
    if args.command == "build":
        build(root, args.arch, tag, commit, rehearsal)
    elif args.command == "check":
        collect(root, tag, commit)
        print("Verified both native builds. No images published.")
    else:
        publish(root, tag, commit)


if __name__ == "__main__":
    main()
