"""Build against the packaged candidate SDK, then exercise a saved draft."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

import integration as api


def build(fixture="choices", required="dependent-choices"):
    ref = Path(__file__).with_name(fixture)
    dest = Path("target", fixture).resolve()
    dest.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=dest) as work:
        root = Path(work)
        name = "wormation-plugin-sdk-0.4.0"
        with tarfile.open(f"../plugin-sdk/dist/{name}.crate") as package:
            package.extractall(root, filter="data")
        shutil.copyfile(ref / "guest.rs", root / "guest.rs")
        (root / "Cargo.toml").write_text(f"""
[package]
name = "{fixture}"
version = "1.0.0"
edition = "2024"
[lib]
path = "guest.rs"
crate-type = ["cdylib"]
[dependencies]
serde_json = "1"
wormation-plugin-sdk = {{ path = "{name}", features = ["guest-v3", "forms"] }}
[workspace]
""")
        subprocess.run(["cargo", "build", "--release", "--target", "wasm32-unknown-unknown",
                        "--target-dir", dest], cwd=root, check=True)
        component = root / "plugin.wasm"
        subprocess.run(["wasm-tools", "component", "new", dest / f"wasm32-unknown-unknown/release/{fixture}.wasm",
                        "-o", component], check=True)
        print(fixture, "component", hashlib.sha256(component.read_bytes()).hexdigest())
        bundle = root / f"{fixture}.wormation-plugin"
        args = ["plugin", "pack", "--component", component, "--output", bundle, "--manifest"]
        manifest = ref / "manifest.toml"
        mismatch = root / "missing.toml"
        mismatch.write_text(manifest.read_text().replace(f', "{required}"', ''))
        rejected = subprocess.run([api.SERVER, *args, mismatch], capture_output=True, text=True)
        assert rejected.returncode and "execution policies" in rejected.stderr, rejected
        subprocess.run([api.SERVER, *args, manifest], check=True)
        bundle.replace(dest / bundle.name)
        component.replace(dest / component.name)


def run():
    calls = []
    rows = [{"id": 7}, {"id": 42}]

    def respond(method, path, headers, raw):
        assert headers["x-fixture-origin"] == "https://choices.example"
        calls.append((method, path))
        return 200, rows

    with api.tenant(respond) as call:
        plugin = api.install(call, Path("target/choices/choices.wormation-plugin"))
        kind, = plugin["kinds"]
        call("PluginService/SetPluginActivation", package=plugin["package"], version=plugin["version"],
             installation=plugin["installation"], enabled=True, hosts=["choices.example"])
        config = dict(resource="pulls", operation="listPulls", branch="feature/a")
        assert not calls
        result = api.run(call, kind, config, [{}])
        assert json.loads(result["itemsJson"]) == rows, result
        assert calls == [("GET", "/listPulls?branch=feature%2Fa")], calls
        print("Selected URL and two output items verified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="store_true")
    build() if parser.parse_args().build else run()
