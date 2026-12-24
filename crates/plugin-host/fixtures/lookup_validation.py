"""Exercise the same rejected forms through the packer and upload API.

Run after choices.py --build and mock_worker.py. The fixture guest returns
the form verbatim so these cases reach the host without an SDK pre-check.
"""
import base64
import json
from pathlib import Path
import subprocess
import tempfile

import integration as api


def invalid_forms(cases):
    fields = cases["fields"]
    route = cases["valid"][0]
    for change in cases["invalidOverrides"]:
        yield dict(fields=fields, lookups={"id": {**route, **change}})
    for target in ["missing", "group", "scope"]:
        yield dict(fields=fields, lookups={target: route})
    for changes in [dict(type="number"), dict(lookup="projects")]:
        yield dict(fields=[*fields[:-1], {**fields[-1], **changes}], lookups={"id": route})
    yield dict(fields=fields[::-1], lookups={"id": route})
    yield dict(fields=[dict(fields[0], type="number"), *fields[1:]], lookups={"id": route})
    yield dict(fields=fields, lookups={"id": route}, protectedHttp={})
    yield dict(fields=fields, lookups={"id": dict(route, path="/" + "a" * 256)})
    yield dict(fields=fields, lookups={"id": dict(route, value="/" + "é" * 128)})
    extra = [dict(name=f"f{i}", type="string", label="Item") for i in range(17)]
    yield dict(fields=extra, lookups={f["name"]: cases["valid"][2] for f in extra})
    yield dict(fields=extra, lookups={"f4": dict(cases["valid"][2], path="/{f0}/{f1}/{f2}/{f3}")})


def check(work, call):
    fixtures = Path(__file__).parent
    cases = json.loads((fixtures / "declared-lookups.json").read_text())
    guest = (fixtures / "choices/guest.rs").read_text()
    start = guest.index("config_schema:", guest.index('kind: "fixture.projects"'))
    end = guest.index("\n        }]", start)
    (work / "guest.rs").write_text(guest[:start] + 'config_schema: include_str!("form.json").into(),' + guest[end:])
    sdk = Path("../plugin-sdk").resolve()
    (work / "Cargo.toml").write_text(f"""
[package]
name = "lookup_validation"
version = "1.0.0"
edition = "2024"
[lib]
path = "guest.rs"
crate-type = ["cdylib"]
[dependencies]
serde_json = "1"
wormation-plugin-sdk = {{ path = "{sdk}", features = ["guest-v3", "forms"] }}
[workspace]
""")
    # Keep one fixed-size data segment so each case needs just one substitution.
    placeholder = b"lookup-form-" + b"_" * 4096
    (work / "form.json").write_bytes(placeholder)
    target = Path("target/choices").resolve()
    subprocess.run(["cargo", "build", "--release", "--target", "wasm32-unknown-unknown",
                    "--target-dir", target], cwd=work, check=True)
    wasm = work / "plugin.wasm"
    subprocess.run(["wasm-tools", "component", "new", target / "wasm32-unknown-unknown/release/lookup_validation.wasm",
                    "-o", wasm], check=True)
    template = wasm.read_bytes()
    assert template.count(placeholder) == 1
    manifest = work / "manifest.toml"
    manifest.write_text((fixtures / "choices/manifest.toml").read_text().replace(
        '"lookup:projects:project", "choices:entry", "choices:projects"', '"choices:id"'))
    bundle = work / "test.wormation-plugin"
    pack = [api.SERVER, "plugin", "pack", "--manifest", manifest, "--component", wasm, "--output", bundle]

    def component(form):
        data = json.dumps(form, ensure_ascii=False).encode()
        assert len(data) <= len(placeholder)
        return template.replace(placeholder, data.ljust(len(placeholder)))

    wasm.write_bytes(component(dict(fields=cases["fields"], lookups={"id": cases["valid"][0]})))
    subprocess.run(pack, check=True)
    policy = json.loads(bundle.read_bytes())["manifest"]
    bundle.unlink()
    for count, form in enumerate(invalid_forms(cases), 1):
        wasm.write_bytes(component(form))
        rejected = subprocess.run(pack, capture_output=True, text=True)
        assert rejected.returncode and "lookups" in rejected.stderr, (form, rejected.stderr)
        try:
            call("PluginService/UploadPlugin", manifestJson=json.dumps(policy),
                 component=base64.b64encode(wasm.read_bytes()).decode())
        except RuntimeError as error:
            assert "lookups" in str(error), (form, error)
        else:
            raise AssertionError(form)
    assert not call("PluginService/ListPlugins").get("plugins")
    print(f"Rejected {count} invalid forms in both plugin pack and upload")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, api.tenant(None) as client:
        check(Path(tmp), client)
