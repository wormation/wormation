"""Compare installed plugin forms through gRPC and MCP using the loopback worker.

Run after mock_worker.py with the standalone Commerce bundle, a baseline
Hello Rust bundle and a newly built Hello Rust bundle, followed by the
GitHub and GitLab bundles used by E2E_PLUGIN_FORMS.
"""
import json
import sys
import tempfile
import urllib.request
from pathlib import Path

import integration

SECRET = "form-fixture-private-marker"


def describe(call, token, kind, **config):
    body = dict(jsonrpc="2.0", id=1, method="tools/call",
                params=dict(name="describe_node_type", arguments=dict(type=kind, config=config)))
    request = urllib.request.Request(call.url + "/mcp", json.dumps(body).encode(), {
        "Authorization": "Bearer " + token, "Content-Type": "application/json",
        "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"})
    with urllib.request.urlopen(request, timeout=15) as response:
        text = response.read().decode()
    if not text.startswith("{"):
        text = next(line[5:] for line in text.splitlines() if line.startswith("data:"))
    return json.loads(text)["result"]["structuredContent"]


def check(call, commerce, previous, candidate):
    service = integration.install(call, commerce)
    types = [r["id"] for r in service["credentialRequests"]]
    assert len(types) == 2
    activation = dict(package=service["package"], version=service["version"],
                      hosts=service["requestedHosts"], approvedTypes=types, enabled=True)
    call("PluginService/SetPluginActivation", **activation)
    kind, = service["kinds"]
    token = call("AuthService/IssueApiToken", name="Form review", scopes=["flows:read", "credentials:read"])["token"]
    listed, = [t for t in call("FlowService/ListNodeTypes")["types"] if t["type"] == kind]
    bearer, = [r["id"] for r in service["credentialRequests"] if r["strategy"] == "Bearer"]
    account = call("CredentialService/CreateCredential", name="Shop", type=bearer,
                   fields=dict(origin="https://shop.example.com", token=SECRET))["credential"]
    job = call("CredentialService/TestCredential", id=account["id"])
    events = call("CredentialService/WatchCredentialJob", jobId=job["jobId"])
    assert events[-1]["job"]["status"] == "succeeded"
    assert SECRET not in json.dumps(events)
    for enabled in (False, True):
        desc = describe(call, token, kind, operation="product.list", returnAll=enabled)
        assert SECRET not in json.dumps([account, listed, desc])
        # gRPC lifts the glyph into NodeType.custom_icon.
        schema = desc["configSchema"].copy()
        assert bool(schema.pop("pluginIcon", None)) == bool(listed.get("customIcon"))
        assert schema == json.loads(listed["configSchemaJson"])
        assert desc["credentials"] == listed["credentials"]
        assert ("limit" in desc["starter"]["operation"]["config"]) == enabled
    print("Both Commerce connections, descriptor parity and conditional starter passed")

    def install(bundle, version):
        data = json.loads(bundle.read_bytes())
        manifest = data["manifest"]
        manifest["version"] = version  # Fixture-only candidate; never retarget the original.
        plugin = call("PluginService/UploadPlugin", manifestJson=json.dumps(manifest),
                      component=data["component"])["plugin"]
        call("PluginService/SetPluginActivation", package=plugin["package"], version=version,
             enabled=True, allowCredential=True, hosts=plugin["requestedHosts"])
        return plugin["kinds"][0]

    old = install(previous, "1.2.0")
    flow = call("FlowService/CreateFlow", name="Form compatibility")["flow"]
    start, = flow["nodes"]
    config = {"mode": "custom", "greeting": "Hi", "uppercase": False, "$expressions": {"repeat": "{{ 1 }}"}}
    step = dict(id="hello", type=old, configJson=json.dumps(config))
    flow.update(nodes=[start, step], edges=[{"from": start["id"], "to": "hello"}])
    saved = call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])["flow"]
    new = install(candidate, "1.2.1")
    reopened = call("FlowService/GetFlow", id=flow["id"])["flow"]
    assert saved["nodes"] == reopened["nodes"] and saved["draftVersion"] == reopened["draftVersion"]
    assert SECRET not in json.dumps(reopened)
    for selected in (old, new):
        result = integration.run(call, selected, config, [{"name": "Ada"}])
        assert json.loads(result["itemsJson"])[0]["message"] == "Hi Ada"
        assert SECRET not in json.dumps(result)
    step["configJson"] = json.dumps(dict(config, credential=account["id"]))
    try:
        call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=saved["draftVersion"])
    except RuntimeError as err:
        assert "credential" in str(err).lower() and SECRET not in str(err)
    else:
        raise AssertionError("Commerce account accepted by a generic HTTP picker")
    print("Reopen, old and new pins, expressions and invalid credential rejection passed")


def issues(call, bundle, requests):
    plugin = integration.install(call, bundle)
    github = plugin["package"] == "github"
    suffix = "github.repository" if github else "gitlab.issues"
    kind, = [k for k in plugin["kinds"] if f".{suffix}@" in k]
    request, = plugin["credentialRequests"]
    host = "api.github.com" if github else "gitlab.com"
    call("PluginService/SetPluginActivation", package=plugin["package"], version=plugin["version"],
         installation=plugin["installation"], acknowledgeUnsigned=True,
         enabled=True, hosts=[host], approvedTypes=[request["id"]])
    fields = {"token": SECRET}
    if not github:
        fields["origin"] = "https://" + host
    credential = call("CredentialService/CreateCredential", name=host, type=request["id"], fields=fields)["credential"]
    target = dict(owner="demo", repository="sample") if github else dict(project="demo/sample")
    path = "/repos/demo/sample/issues" if github else "/api/v4/projects/demo%2Fsample/issues"
    config = dict(target, credential=credential["id"], operation="issues", body='{"title":"Test"}',
                  query=[dict(name="labels", value=v) for v in ("bug", "ui")])
    requests.clear()
    result = integration.run(call, kind, config, [{}])
    assert requests == [("GET", path + "?labels=bug&labels=ui", b"")], requests
    assert result.get("itemsJson") and SECRET not in json.dumps(result)
    print(host, "preserved query order and ignored the hidden write payload")


if __name__ == "__main__":
    requests = []

    def respond(method, path, headers, body):
        assert headers.get("Authorization") == "Bearer " + SECRET
        requests.append((method, path, body))
        return 200, [{"id": 1}]

    commerce, previous, candidate, github, gitlab = map(Path, sys.argv[1:])
    with tempfile.TemporaryFile() as logs:
        with integration.tenant(respond, log=logs) as api:
            check(api, commerce, previous, candidate)
            for bundle in (github, gitlab):
                issues(api, bundle, requests)
        logs.seek(0)
        output = logs.read()
        assert output and SECRET.encode() not in output
