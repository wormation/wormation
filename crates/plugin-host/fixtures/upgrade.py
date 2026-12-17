"""Exercise review and explicit MCP apply against two installed clock releases."""
import json
import sys
import urllib.request
from pathlib import Path

import integration


def verify(call, bundle):
    data = json.loads(bundle.read_bytes())
    manifest = data["manifest"]

    def install(version):
        manifest["version"] = version
        plugin = call("PluginService/UploadPlugin", manifestJson=json.dumps(manifest),
                      component=data["component"])["plugin"]
        call("PluginService/SetPluginActivation", package=manifest["id"],
             version=version, enabled=True)
        return plugin["kinds"][0]

    token = call("AuthService/IssueApiToken", name="Upgrade review",
                 scopes=["flows:read", "flows:write", "credentials:read"])["token"]

    def mcp(tool, args, rejected=False):
        body = dict(jsonrpc="2.0", id=1, method="tools/call",
                    params=dict(name=tool, arguments=args))
        req = urllib.request.Request(call.url + "/mcp", json.dumps(body).encode(), {
            "Authorization": "Bearer " + token, "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"})
        with urllib.request.urlopen(req, timeout=15) as response:
            text = response.read().decode()
        if not text.startswith("{"):
            text = next(line[5:] for line in text.splitlines() if line.startswith("data:"))
        result = json.loads(text)
        if rejected:
            assert "error" in result or result["result"].get("isError"), result
            return
        return result["result"]["structuredContent"]

    source = install("1.0.0")
    flow = call("FlowService/CreateFlow", name="Upgrade")["flow"]
    start, = flow["nodes"]
    ids = ["first", "second"]
    flow["nodes"].extend(dict(id=i, type=source, configJson="{}") for i in ids)
    flow["edges"] = [{"from": start["id"], "to": "first"}, {"from": "first", "to": "second"}]
    saved = call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])["flow"]
    version = saved["draftVersion"]
    call("VersionService/PublishFlow", flowId=flow["id"], expectedDraftVersion=version,
         expectedPublishedVersion=saved.get("publishedVersion"))

    def read():
        return call("FlowService/GetFlow", id=flow["id"])["flow"]

    def upgrade():
        original = read()
        target = install("2.0.0")
        assert read() == original
        selection = [dict(nodeId=i, source=source, target=target) for i in ids]
        review = "FlowService/ReviewPluginUpgrade"
        invalid = [selection[0], dict(selection[1], configJson='{"obsolete":"sentinel"}')]
        blocked = call(review, flow=original, selection=invalid)
        assert not blocked.get("patch") and "sentinel" not in json.dumps(blocked)
        assert blocked["diagnostics"][1]["status"] == "Needs input"
        preview = call(review, flow=original, selection=selection)
        request = dict(flow_id=flow["id"], draft_version=int(version),
                       selection=[dict(node_id=i, source=source, target=target) for i in ids])
        result = mcp("review_plugin_upgrade", request)
        assert result["review"] == preview["review"] and len(result["patch"]) == 2
        assert read() == original
        apply = dict(request=request, review=result["review"])
        mcp("apply_plugin_upgrade", dict(apply, review="stale"), rejected=True)
        assert read() == original
        mcp("apply_plugin_upgrade", apply)
        updated = read()
        assert updated["publishedVersion"] == version
        assert [node["type"] for node in updated["nodes"][1:]] == [target, target]
        assert updated["edges"] == original["edges"]
        mcp("apply_plugin_upgrade", apply, rejected=True)
        assert read() == updated
        assert integration.resume_snapshot(call, target, {}, [{}])["status"] == "succeeded"

    assert integration.resume_snapshot(call, source, {}, [{}], upgrade)["status"] == "succeeded"
    print("Atomic two-node upgrade, stale review, publication and paused old pin passed")


if __name__ == "__main__":
    with integration.tenant(lambda *_: None) as api:
        verify(api, Path(sys.argv[1]))
