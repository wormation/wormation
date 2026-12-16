"""Verify WIT, SDK, manifest and fixture parity across the three Hello World plugin templates."""

import hashlib
import json
import subprocess
import sys
import tomllib
from pathlib import Path

parent = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("..")


def sdk(root):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1"], cwd=root
    ))
    package, = [p for p in metadata["packages"] if p["name"] == "wormation-plugin-sdk"]
    wit = Path(package["manifest_path"]).parent / "wit/node.wit"
    return package["version"], hashlib.sha256(wit.read_bytes()).hexdigest()


version, digest = sdk(".")

repos = [
    ("plugin-hello-rust", "hello-rust", "example.hello-rust"),
    ("plugin-hello-javascript", "hello-javascript", "example.hello-javascript"),
    ("plugin-hello-python", "hello-python", "example.hello-python"),
]

shared_files = ("items.json", "config.json", "expected.json", "check.py", "LICENSE")
reference = {}

for repo_name, pkg_id, kind in repos:
    root = parent / repo_name
    assert root.is_dir(), f"Missing sibling repository: {root}"

    manifest = tomllib.loads((root / "manifest.toml").read_text())
    assert manifest["id"] == pkg_id, (repo_name, manifest)
    assert manifest["kinds"] == [kind], (repo_name, manifest)
    assert manifest["hosts"] == ["postman-echo.com"], (repo_name, manifest)
    assert manifest["http_credential"] is True, (repo_name, manifest)

    if repo_name == "plugin-hello-rust":
        cargo = tomllib.loads((root / "Cargo.toml").read_text())
        assert cargo["package"]["name"] == pkg_id
        assert cargo["package"]["version"] == manifest["version"]
        assert (root / "Cargo.lock").is_file(), "plugin-hello-rust must commit Cargo.lock"
        assert sdk(root) == (version, digest), "Rust SDK drift"
    else:
        assert not (root / "wit/node.wit").exists(), "Use the packaged WIT"
        assert (root / "sdk-wit.sha256").read_text().strip() == digest, repo_name
        if repo_name == "plugin-hello-javascript":
            lock = json.loads((root / "package-lock.json").read_text())
            actual = lock["packages"]["node_modules/@wormation/plugin-sdk"]["version"]
        else:
            packages = tomllib.loads((root / "uv.lock").read_text())["package"]
            actual, = [p["version"] for p in packages if p["name"] == "wormation-plugin-sdk"]
        assert actual == version, f"SDK drift in {repo_name}"

    for rel in shared_files:
        text = (root / rel).read_text()
        if rel not in reference:
            reference[rel] = text
        else:
            assert text == reference[rel], f"Shared file {rel} differs in {repo_name}"

    # Ensure JSON fixtures parse cleanly.
    json.loads((root / "items.json").read_text())
    json.loads((root / "config.json").read_text())
    json.loads((root / "expected.json").read_text())

print("All three Hello World plugin template repositories match WIT, manifest and fixture parity.")
