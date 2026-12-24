"""Build against the packaged candidate SDK, then exercise a saved draft."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request
import uuid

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
        requirements = [required]
        if fixture == "choices":
            requirements.append("choices:entry")
        for operation in requirements:
            mismatch.write_text(manifest.read_text().replace(f', "{operation}"', ''))
            rejected = subprocess.run([api.SERVER, *args, mismatch], capture_output=True, text=True)
            assert rejected.returncode and "execution policies" in rejected.stderr, rejected
        subprocess.run([api.SERVER, *args, manifest], check=True)
        bundle.replace(dest / bundle.name)
        component.replace(dest / component.name)


def run():
    calls = []
    rows = [{"id": 7}, {"id": 42}]
    canary = "choice-canary-317"
    prefix = "/sub/api/v1/"
    repo = prefix + "repos/team/tools/"
    action = prefix + "listPulls?branch=feature%2Fa"
    mode = ""

    def respond(method, path, headers, raw):
        assert method == "GET" and not raw
        calls.append((method, path))
        if headers["x-fixture-origin"] in ("https://projects.example", "https://192.168.10.20"):
            assert headers["authorization"] == "Bearer " + canary
            if path.startswith("/projects/"):
                assert path.startswith("/projects/a%2Fb/entries?group=alpha%26beta")
                if "&after=" in path:
                    assert path.endswith("&after=private%26cursor")
                    return 200, {"rows": []}
                if mode == "rotate":
                    call.sql("UPDATE credentials SET updated_at=clock_timestamp() WHERE type='httpBearer'")
                if mode == "revoke":
                    activate(False)
                if mode == "oversized":
                    return 200, b"[" + b" " * (2 * 1024 * 1024) + b"]"
                if isinstance(mode, int):
                    return mode, {"message": canary}, {"Location": "https://other.example"}
                return 200, {"rows": [{"title": "", "slug": "Notes", "id": 42, "locale": "en"},
                                      {"title": canary, "id": 5}, {"title": "Bad", "id": "{{bad}}"}],
                             "next": "private&cursor"}
            assert path == "/api/projects?page=1&limit=25"
            return 200, {"values": [{"id": "123", "name": "Build", "secret": canary}]}
        assert headers["x-fixture-origin"] == "https://choices.example"
        assert headers["authorization"] == "token " + canary
        if path == action:
            return 200, rows
        if mode == "hostile":
            return 200, [{"name": "<script>alert(1)</script>"}]
        if mode == "oversized":
            return 200, b"[" + b" " * (2 * 1024 * 1024) + b"]"
        if mode == "throttle":
            return 429, {"message": canary}
        if mode == "revoke":
            activate(False)
        if path.startswith(prefix + "repos/search?"):
            assert path == prefix + "repos/search?q=team%2Ftools+%26&page=1&limit=25", path
            return 200, {"data": [{"full_name": "team/tools", "private": canary}]}
        if path == repo + "labels?page=1&limit=25":
            return 200, [{"name": "Bug", "id": 42}]
        assert path.startswith(repo + "branches?page="), path
        if "page=1&" in path:
            return 200, [{"name": f"b-{i}"} for i in range(25)]
        return 200, [{"name": "feature/a", "owner": canary}]

    with api.tenant(respond) as call:
        bundle = Path("target/choices/choices.wormation-plugin")
        incomplete = json.loads(bundle.read_bytes())
        incomplete["manifest"]["execution"]["fixture.projects"]["requires"].remove("choices:entry")
        try:
            call("PluginService/UploadPlugin", manifestJson=json.dumps(incomplete["manifest"]),
                 component=incomplete["component"])
        except RuntimeError as error:
            assert "execution policies" in str(error), error
        else:
            raise AssertionError("installed a lookup without its requirement")
        plugin = api.install(call, bundle)
        kind, project = plugin["kinds"]

        def activate(lookups):
            ops = [dict(o, approved=True) for o in plugin["operations"]
                   if o["operation"] != "choices:projects" and
                   (lookups or not o["operation"].startswith(("lookup:", "choices:")))]
            call("PluginService/SetPluginActivation", package=plugin["package"], version=plugin["version"],
                 installation=plugin["installation"], enabled=True, hosts=plugin["requestedHosts"],
                 operations=ops, allowCredential=True)

        activate(False)
        auth = call("CredentialService/CreateCredential", name="Forge", type="forgejoApi",
                    fields=dict(baseUrl="https://choices.example/sub", token=canary))["credential"]["id"]
        second = call("CredentialService/CreateCredential", name="Projects", type="httpBearer",
                      fields=dict(origin="https://projects.example", token=canary))["credential"]["id"]
        flow = call("FlowService/CreateFlow", name="Choices")["flow"]
        lookup = "PluginService/LookupPluginChoices"
        base = dict(kind=kind, flowId=flow["id"], credentialId=auth)
        branch = dict(base, field="branch", parents={"repo": "team/tools"})

        def denied(args, sends=0, message=""):
            before = len(calls)
            try:
                call(lookup, **args)
            except RuntimeError as error:
                assert canary not in str(error) and message in str(error), error
                assert len(calls) == before + sends, calls
                return
            raise AssertionError("lookup should have been denied")

        denied(branch, message="approval")
        entry = dict(base, kind=project, credentialId=second, field="entry",
                     parents={"project": "a/b", "group": "alpha&beta"})
        denied(entry, message="approval")
        assert json.loads(plugin["lookupsJson"])[project]["routes"]["entry"]["path"] == "/projects/{project}/entries"
        config = dict(resource="pulls", operation="listPulls", repo="team/tools", branch="feature/a", credential=auth)
        result = api.run(call, kind, config, [{}])
        assert json.loads(result["itemsJson"]) == rows and calls == [("GET", action)], result
        activate(True)
        calls.clear()
        call("FlowService/ListNodeTypes")
        for bad in (dict(parents={}), dict(parents={"repo": "team/.."}), dict(field="unknown"),
                    dict(flowId=str(uuid.uuid4())), dict(credentialId=second), dict(search="é"*129),
                    dict(kind=kind[:-1] + "z")):
            denied(dict(branch, **bad))
        assert not calls
        value = call(lookup, **base, field="repo", search="team/tools &")
        assert value == {"choices": [dict(value="team/tools", label="team/tools")]}, value
        page = call(lookup, **branch)
        assert len(page["choices"]) == 25
        next_page = dict(branch, continuation=page["continuation"])
        denied(dict(next_page, search="other"))
        denied(dict(next_page, parents={"repo": "other/repo"}))
        value = call(lookup, **next_page)
        assert value == {"choices": [dict(value="feature/a", label="feature/a")]}, value
        cursor = uuid.UUID(page["continuation"])
        call.sql(f"UPDATE credential_jobs SET expires_at=now() WHERE choice_next='{cursor}'")
        denied(next_page)
        foreign = uuid.uuid4()
        call.sql(f"INSERT INTO tenants(id,slug,name) VALUES('{foreign}','foreign','Foreign')")
        foreign_flow = uuid.uuid4()
        call.sql(f"""SET wormation.behavior_epoch='1'; SET wormation.plugin_protocol='0.3.0';
            INSERT INTO flows(id,tenant_id,name,definition)
            VALUES('{foreign_flow}','{foreign}','Other draft','{{}}');
            INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
            SELECT tenant_id,id,1,name,definition,settings FROM flows WHERE tenant_id='{foreign}'""")
        denied(dict(branch, flowId=str(foreign_flow)), message="approval")
        for field, stored in (("label", "Bug"), ("labelId", "42")):
            assert call(lookup, **dict(branch, field=field))["choices"] == [dict(label="Bug", value=stored)]
        # A field named after a profile must never borrow the profile's approval.
        denied(dict(base, kind=project, credentialId=second, field="projects"))
        assert call(lookup, **dict(base, kind=project, credentialId=second, field="project"))["choices"] == [
            dict(label="Build", value="123")]
        # A mixed fleet blocks only the new operation, without dispatch.
        epoch = "SET wormation.behavior_epoch='1'; SET wormation.plugin_protocol='0.3.0'; "
        call.sql(epoch + "UPDATE worker_registrations SET node_capabilities=array_remove(node_capabilities,'host:plugin-declared-choices-v1')")
        denied(entry, message="Upgrade")
        before = len(calls)
        api.run(call, project, {"project": "manual", "entry": "42", "credential": second}, [{}])
        assert len(calls) == before
        call.sql(epoch + "UPDATE worker_registrations SET node_capabilities=array_append(node_capabilities,'host:plugin-declared-choices-v1')")
        denied(dict(entry, flowId=str(foreign_flow)))
        denied(dict(entry, credentialId=auth))
        denied(dict(entry, parents={"project": ".."}))
        data = call(lookup, **entry)
        expected = [dict(value="42", label="Notes", detail="en")]
        assert data["choices"] == expected and data["skipped"] == 2, data
        assert "private&cursor" not in str(data)
        assert not call(lookup, **entry, continuation=data["continuation"])
        private_id = call("CredentialService/CreateCredential", name="Private", type="httpBearer",
                          fields=dict(origin="https://192.168.10.20", token=canary))["credential"]["id"]
        private = dict(entry, credentialId=private_id)
        denied(private)
        call.sql(f"""INSERT INTO tenant_network_allowlist(tenant_id,cidr,description,enabled)
                     SELECT tenant_id,'192.168.10.20/32','fixture',true FROM credentials WHERE id='{private_id}'""")
        assert call(lookup, **private)["choices"] == expected
        call.sql("UPDATE tenant_network_allowlist SET enabled=false")
        denied(private)
        mode = "rotate"
        denied(entry, 1)
        for mode, message in [(401, "expired"), (403, "permission"), (404, "not found"),
                              (429, "Retry"), (307, "Unexpected"), ("oversized", "Unexpected")]:
            denied(entry, 1, message)
        mode = "revoke"
        denied(entry, 1)
        denied(entry)
        activate(True)
        mode = ""
        token = call("AuthService/IssueApiToken", name="Lookup", scopes=["flows:write", "credentials:read"])["token"]
        args = dict(kind=project, flow_id=flow["id"], credential_id=second, field="entry", parents=entry["parents"])
        body = dict(jsonrpc="2.0", id=1, method="tools/call",
                    params=dict(name="lookup_plugin_choices", arguments=args))
        req = urllib.request.Request(call.url + "/mcp", json.dumps(body).encode(), {
            "Authorization": "Bearer " + token, "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"})
        with urllib.request.urlopen(req, timeout=15) as response:
            data = response.read().decode()
        if not data.startswith("{"):
            data = next(line[5:] for line in data.splitlines() if line.startswith("data:") and "result" in line)
        result = json.loads(data)["result"]["structuredContent"]
        assert result["choices"] == expected and result["skipped"] == 2
        assert canary not in data and canary not in call.sql("SELECT choice_result FROM credential_jobs")
        for mode in ("hostile", "oversized", "throttle", "revoke"):
            denied(branch, 1, "Retry" if mode == "throttle" else "")
        mode = ""
        denied(branch)
        activate(True)
        assert call.sql("SELECT count(*) FROM runs") == "2"
        assert call.sql("SELECT max(attempts) FROM credential_jobs WHERE kind='plugin_choices'") == "1"
        assert call.sql("""SELECT bool_and(expires_at <= created_at + interval '2 minutes')
                           FROM credential_jobs WHERE kind='plugin_choices'""") == "t"
        config["branch"] = value["choices"][0]["value"]
        start, = flow["nodes"]
        step = dict(id="step", type=kind, configJson=json.dumps(config))
        flow.update(nodes=[start, step], edges=[{"from": start["id"], "to": "step"}])
        before = len(calls)
        call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])
        run = call("RunService/StartRun", flowId=flow["id"], inputJson="[{}]")["runId"]
        call("RunService/WatchRun", runId=run)
        result = call("RunService/GetNodeData", runId=run, nodeId="step", side="DATA_SIDE_OUTPUT", sourceNodeId="step")
        assert json.loads(result["itemsJson"]) == rows, result
        assert calls[before:] == [("GET", action)], calls
        print("Worker lookups, MCP, paging, revocation, manual fallback, saved draft URL and two output items verified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="store_true")
    build() if parser.parse_args().build else run()
