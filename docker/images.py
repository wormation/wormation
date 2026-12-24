"""Validate local OCI archives, registry manifests and anonymous pulls."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import tarfile
import tempfile

from releases import SERVICES, digest, remote, run

ARCHES = ("amd64", "arm64")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(value):
    return "sha256:" + hashlib.sha256(value).hexdigest()


def checked_digest(value):
    require(re.fullmatch(r"sha256:[0-9a-f]{64}", value), f"Invalid digest: {value}")
    return value


def check_config(config, arch, tag, commit):
    labels = config["config"]["Labels"]
    require(config["os"] == "linux" and config["architecture"] == arch, f"Expected linux/{arch}")
    for key, value in (("revision", commit), ("version", tag), ("licenses", "MIT"),
                       ("source", os.environ.get("IMAGE_SOURCE"))):
        if value:
            require(labels.get("org.opencontainers.image." + key) == value, f"Wrong {key}: expected {value}")


def archive(path, arch, tag, commit):
    # BuildKit's docker exporter includes an OCI layout plus legacy docker-load metadata.
    with tarfile.open(path, "r:") as tar:
        def blob(descriptor):
            expected = checked_digest(descriptor["digest"])
            data = tar.extractfile("blobs/" + expected.replace(":", "/")).read()
            require(sha(data) == expected, f"Corrupt blob {expected} in {path}")
            return json.loads(data)

        [descriptor] = json.load(tar.extractfile("index.json"))["manifests"]
        manifest = blob(descriptor)
        config = blob(manifest["config"])
        check_config(config, arch, tag, commit)
        return {"manifest": descriptor["digest"], "config": manifest["config"]["digest"]}


def indexes(data):
    require(data.get("mediaType") == "application/vnd.oci.image.index.v1+json", "Expected an OCI index")
    result = {}
    for entry in data["manifests"]:
        if entry.get("annotations", {}).get("vnd.docker.reference.type") == "attestation-manifest":
            continue
        platform = entry["platform"]
        arch = platform["architecture"]
        require(platform["os"] == "linux" and arch in ARCHES and arch not in result,
                f"Unexpected or duplicate platform: {platform}")
        result[arch] = checked_digest(entry["digest"])
    require(set(result) == set(ARCHES) and len(set(result.values())) == 2, f"Incomplete index: {result}")
    return result


def inspect(ref, *args):
    return json.loads(run("docker", "buildx", "imagetools", "inspect", ref, *(args or ["--raw"])))


def verify(image, commit, expected=None, pull=False):
    repo, tag = image.rsplit(":", 1)
    index = digest(image)
    require(index, f"Missing index: {image}")
    children = indexes(inspect(f"{repo}@{index}"))
    for arch, child in children.items():
        ref = f"{repo}@{child}"
        config = inspect(ref)["config"]["digest"]
        if expected:
            require(expected[arch] == dict(manifest=child, config=config),
                    f"{image} {arch}: expected {expected[arch]}, found {child} / {config}")
        check_config(inspect(ref, "--format", "{{json .Image}}"), arch, tag, commit)
        if pull:
            run("docker", "pull", "--platform", f"linux/{arch}", ref)
            actual = run("docker", "image", "inspect", "--format", "{{.Id}}", ref).strip()
            # Classic Docker reports the config ID, containerd can report the manifest ID.
            require(actual in (config, child), f"{ref}: pulled unexpected image {actual}")
    require(digest(image) == index, f"Index changed during verification: {image}")
    print(f"Verified {image} @ {index}: {children}", flush=True)
    return index


def assert_tag(tag, commit):
    require(remote().get(tag) == commit, f"Missing or moved tag {tag}")


def check_partial(prefix, tag, arch, images):
    # Check all uploads before assigning any version tag.
    # Avoid filling the remaining tags from a different build on a partial retry.
    for service, proof in images.items():
        repo = f"{prefix}-{service}"
        existing = digest(f"{repo}:{tag}")
        if existing:
            found = indexes(inspect(f"{repo}@{existing}"))[arch]
            require(proof["manifest"] == found,
                    f"Conflicting {repo}:{tag} linux/{arch}: {found}, expected {proof['manifest']}")


def merge(image, commit, expected):
    repo, tag = image.rsplit(":", 1)
    assert_tag(tag, commit)
    if not digest(image):
        sources = [repo + "@" + expected[a]["manifest"] for a in ARCHES]
        for arch, ref in zip(ARCHES, sources):
            require(inspect(ref)["config"]["digest"] == expected[arch]["config"], f"Wrong config: {ref}")
            check_config(inspect(ref, "--format", "{{json .Image}}"), arch, tag, commit)
        assert_tag(tag, commit)
        if not digest(image):
            run("docker", "buildx", "imagetools", "create", "-t", image, *sources)
    # An existing tag is immutable. A retry may only reuse a matching pair.
    return verify(image, commit, expected)


def records(directory, prefix, tag, commit):
    result = {}
    for arch in ARCHES:
        record = json.loads((directory / f"{arch}.json").read_text())
        require((record["prefix"], record["tag"], record["commit"], record["arch"]) ==
                (prefix, tag, commit, arch), f"Wrong release identity for {arch}")
        require(set(record["images"]) == set(SERVICES), f"Incomplete component set for {arch}")
        for item in record["images"].values():
            checked_digest(item["manifest"])
            checked_digest(item["config"])
        result[arch] = record["images"]
    return {s: {a: result[a][s] for a in ARCHES} for s in SERVICES}


def process(directory, prefix, tag, commit, arch, push, local_prefix=None):
    record = directory / f"{arch}.json"
    prior = json.loads(record.read_text()) if record.exists() else None
    require(prior or not push, "Missing verification record")
    # Validate the complete set before starting even one transfer.
    images = {s: archive(directory / f"{s}.tar", arch, tag, commit) for s in SERVICES}
    data = dict(prefix=prefix, tag=tag, commit=commit, arch=arch, images=images)
    if prior:
        require(prior == data, f"Changed archive identity: {arch}")

    def component(service):
        repo = f"{prefix}-{service}"
        path = directory / f"{service}.tar"
        item = images[service]
        if push:
            ref = f"{repo}@{item['manifest']}"
            run("regctl", "image", "import", ref, str(path))
            require(digest(ref) == item["manifest"], f"Upload mismatch for {ref}")
            status = f"Uploaded {ref}"
        else:
            run("docker", "load", "-i", str(path))
            local = f"{local_prefix or prefix}-{service}:{tag}"
            actual = run("docker", "image", "inspect", "--format", "{{.Id}}", local).strip()
            require(actual in (item["config"], item["manifest"]), f"{repo}: unexpected loaded image {actual}")
            status = f"Loaded {local}"
        print(f"{status} linux/{arch}: {item}", flush=True)

    if push:
        assert_tag(tag, commit)
    with ThreadPoolExecutor(max_workers=3) as pool:
        list(pool.map(component, SERVICES))
    if push:
        check_partial(prefix, tag, arch, images)
    if not prior:
        record.write_text(json.dumps(data))


def anonymous(directory):
    # Docker Desktop and OrbStack can install Buildx under the user's Docker
    # config and use a non-default socket. Carry over only the plugin and host.
    host = run("docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}").strip()
    plugin = run("docker", "info", "--format",
                 '{{range .ClientInfo.Plugins}}{{if eq .Name "buildx"}}{{.Path}}{{end}}{{end}}').strip()
    require(plugin and host, "Could not locate Docker endpoint and Buildx")
    (directory / "config.json").write_text(json.dumps({
        "cliPluginsExtraDirs": [str(Path(plugin).parent)],
        # A nonempty auth map disables automatic discovery of OS credential helpers.
        "auths": {"ghcr.io": {}},
    }))
    os.environ.pop("DOCKER_CONTEXT", None)
    os.environ.pop("DOCKER_AUTH_CONFIG", None)
    os.environ.update(DOCKER_HOST=host, DOCKER_CONFIG=str(directory))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["public"])
    parser.parse_args()
    prefix, tag, commit = (os.environ[key] for key in ("IMAGE_PREFIX", "IMAGE_TAG", "WORMATION_BUILD_COMMIT"))
    directory = Path(os.environ["IMAGE_EXPORT"])
    expected = records(directory, prefix, tag, commit) if os.environ["IMAGE_EXPORT"] else {}

    def public(service):
        image = f"{prefix}-{service}:{tag}"
        index = verify(image, commit, expected.get(service), pull=True)
        if expected:
            require(index == (directory / f"{service}.digest").read_text(), f"Changed index: {image}")
        if "IMAGE_INDEXES" in os.environ:
            require(index == json.loads(os.environ["IMAGE_INDEXES"])[service], f"Moved image: {image}")

    with tempfile.TemporaryDirectory() as config:
        anonymous(Path(config))
        with ThreadPoolExecutor(max_workers=3) as pool:
            list(pool.map(public, SERVICES))


if __name__ == "__main__":
    main()
