"""Exercise the same rejected forms through the packer and upload API.

Run after building the server and mock_worker.py. The fixture guest returns
the form verbatim so these cases reach the host without an SDK pre-check.
"""
import argparse
import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile

import integration as api


def invalid_forms(cases):
    fields = cases["fields"]
    yield dict(fields=fields, lookups={"id": cases["publicMap"]})
    for change in cases["invalidPublicOverrides"]:
        yield dict(fields=fields, httpBodyMiB=10, lookups={"id": {**cases["publicMap"], **change}})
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
    # Use a valid parentless route so only the number of lookups is invalid.
    yield dict(fields=extra, lookups={f["name"]: cases["valid"][4] for f in extra})
    yield dict(fields=extra, lookups={"f5": dict(route, path="/{f0}/{f1}/{f2}/{f3}/{f4}", query={})})


def check(work, call, calls, *, validation_only=False):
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

    fields = [*cases["fields"], dict(name="optional", type="string", label="Optional"),
              dict(name="legacy", type="string", label="Legacy")]
    route = cases["valid"][-2]
    legacy = dict(route, path="/repos/{scope}/{project}/pulls/{pull}/reviews")
    optional = dict(legacy, query={"review": {"field": "review", "optional": True}})
    wasm.write_bytes(component(dict(fields=fields, lookups=dict(id=route, optional=optional, legacy=legacy))))
    manifest.write_text(manifest.read_text().replace('"choices:id"', '"choices:id", "choices:optional", "choices:legacy"'))
    if old := os.environ.get("WORMATION_PREVIOUS_SERVER"):
        previous = subprocess.run([old, *pack[1:]], capture_output=True, text=True)
        assert previous.returncode and "lookups" in previous.stderr, previous.stderr
        print("Previous packer rejected the fourth parent")
    subprocess.run(pack, check=True)
    plugin = api.install(call, bundle)
    kind = plugin["kinds"][1]
    assert json.loads(plugin["lookupsJson"])[kind]["routes"]["id"]["path"] == route["path"]
    def activate(enabled):
        grants = [dict(o, approved=True) for o in plugin["operations"] if enabled]
        call("PluginService/SetPluginActivation", package=plugin["package"], version=plugin["version"],
             installation=plugin["installation"], enabled=True, hosts=plugin["requestedHosts"],
             operations=grants, allowCredential=True)
    activate(True)
    descriptor = next(d for d in call("FlowService/ListNodeTypes")["types"] if d["type"] == kind)
    field = next(f for f in json.loads(descriptor["configSchemaJson"])["fields"] if f["name"] == "id")
    assert {p["name"] for p in field["lookupParents"]} == {"scope", "project", "pull", "review"}
    credential = call("CredentialService/CreateCredential", name="Projects", type="httpBearer",
                      fields=dict(origin="https://projects.example", token="fixture"))["credential"]["id"]
    flow = call("FlowService/CreateFlow", name="Nested choices")["flow"]
    base = dict(kind=kind, flowId=flow["id"], credentialId=credential)
    parents = dict(scope="team", project="tools", pull="3")
    full = dict(parents, review="42")
    try:
        call("PluginService/LookupPluginChoices", kind=kind, flowId=flow["id"], field="id", parents=full)
    except RuntimeError as err:
        assert "approval" in str(err) and not calls, err
    else:
        raise AssertionError("an omitted credential enabled an authenticated lookup")
    if validation_only:
        print("Authenticated lookup rejected the omitted credential")
        return
    def lookup(field, values):
        return call("PluginService/LookupPluginChoices", **base, field=field, parents=values)
    def denied(field, values, message=""):
        before = len(calls)
        try:
            lookup(field, values)
        except RuntimeError as err:
            assert message in str(err) and len(calls) == before, err
        else:
            raise AssertionError("lookup was not blocked")
    capability = "host:plugin-four-parent-choices-v1"
    epoch = "SET wormation.behavior_epoch='1'; SET wormation.plugin_protocol='0.3.0'; "
    call.sql(epoch + f"""INSERT INTO worker_registrations
             (instance_id,worker_id,version,build_commit,last_seen_at,credential_key_id,
              queue_backend,execution_store,pause_supported,outstanding_claims,node_capabilities)
             SELECT gen_random_uuid(),'fixture-older','0.67.1',build_commit,now(),credential_key_id,
                    queue_backend,execution_store,pause_supported,0,array_remove(node_capabilities,'{capability}')
             FROM worker_registrations WHERE NOT stopped LIMIT 1""")
    denied("id", full, "Upgrade")
    denied("optional", parents, "Upgrade")
    assert lookup("legacy", parents)["choices"][0]["value"] == "42"
    call.sql(epoch + "DELETE FROM worker_registrations WHERE worker_id='fixture-older'")
    for bad in (parents, dict(full, group="all"), dict(full, review="{{ $json.id }}"),
                dict(full, review="x"*513), dict(parents, other="42")):
        denied("id", bad)
    assert lookup("optional", parents)["choices"][0]["value"] == "42"
    assert lookup("id", full)["choices"] == [dict(label="src/guide.md", value="73")]
    assert calls == ["/repos/team/tools/pulls/3/reviews"]*2 + ["/repos/team/tools/pulls/3/reviews/42/comments"], calls
    activate(False)
    denied("id", full)
    print("Four-parent discovery, mixed fleet, omitted optional value, exact GET and revocation passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--validation-only", action="store_true",
                        help="Check pack, upload and mandatory credentials with a stock worker")
    args = parser.parse_args()
    calls = []
    def respond(method, path, headers, raw):
        assert method == "GET" and not raw and headers["x-fixture-origin"] == "https://projects.example"
        calls.append(path)
        return 200, [dict(path="src/guide.md", id=73 if path.endswith("/comments") else 42)]
    tenant = (api.tenant(None, worker_binary=api.ROOT / "target/debug/wormation-worker")
              if args.validation_only else api.tenant(respond))
    with tempfile.TemporaryDirectory() as tmp, tenant as client:
        check(Path(tmp), client, calls, validation_only=args.validation_only)
