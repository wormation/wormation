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

    admin = call("AuthService/IssueApiToken", name="Upgrade cleanup", scopes=["admin"])["token"]

    def mcp(tool, args, rejected=False, bearer=token):
        body = dict(jsonrpc="2.0", id=1, method="tools/call" if tool else "tools/list",
                    params=dict(name=tool, arguments=args) if tool else {})
        req = urllib.request.Request(call.url + "/mcp", json.dumps(body).encode(), {
            "Authorization": "Bearer " + bearer, "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"})
        with urllib.request.urlopen(req, timeout=15) as response:
            text = response.read().decode()
        if not text.startswith("{"):
            text = next(line[5:] for line in text.splitlines() if line.startswith("data:"))
        result = json.loads(text)
        if rejected:
            assert "error" in result or result["result"].get("isError"), result
            return
        if not tool:
            return {t["name"] for t in result["result"]["tools"]}
        return result["result"]["structuredContent"]

    cleanup = {"inspect_plugin_removal", "remove_unused_plugin"}
    editor_tools = mcp(None, {})
    assert "list_plugin_upgrade_flows" in editor_tools and cleanup.isdisjoint(editor_tools)
    admin_tools = mcp(None, {}, bearer=admin)
    assert cleanup <= admin_tools and "list_plugin_upgrade_flows" not in admin_tools
    source = install("1.0.0")
    pin = dict(package=manifest["id"], version="1.0.0", digest=source.rsplit(":", 1)[1])
    # Finish cold compilation before the separate breakpoint run. A worker
    # reclaim after compilation can skip the initial debug admission.
    assert integration.run(call, source, {}, [{}])["status"] == "succeeded"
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
        usage = call("FlowService/ListPluginUpgradeFlows", **pin, flowId=flow["id"])
        listed = mcp("list_plugin_upgrade_flows", dict(pin=pin, flow_id=flow["id"]))
        mcp("list_plugin_upgrade_flows", dict(pin=pin), rejected=True, bearer=admin)
        assert listed["installation"] == usage["installation"]
        installed = next(p for p in call("PluginService/ListPlugins")["plugins"]
                         if p["installation"] == usage["installation"])
        assert listed["total_nodes"] == int(usage["totalNodes"]) == int(installed["nodeCount"]) == 2
        assert listed["total_flows"] == int(usage["totalFlows"]) == int(installed["flowCount"]) == 1
        assert all(n["draft"] and n["published"] for n in listed["flows"][0]["nodes"])
        assert "config" not in json.dumps(listed)
        mcp("inspect_plugin_removal", pin, rejected=True)
        check = mcp("inspect_plugin_removal", pin, bearer=admin)
        assert check["pending_nodes"] and check["blocked"]
        mcp("remove_unused_plugin", dict(pin=pin, installation=check["installation"],
            confirm=True, acknowledge_history=True), rejected=True, bearer=admin)
        assert read() == original
        selection = [dict(nodeId=i, source=source, target=target) for i in ids]
        review = "FlowService/ReviewPluginUpgrade"
        invalid = [selection[0], dict(selection[1], configJson='{"obsolete":"sentinel"}')]
        blocked = call(review, flow=original, selection=invalid)
        assert not blocked.get("patch") and "sentinel" not in json.dumps(blocked)
        assert blocked["diagnostics"][1]["status"] == "Needs input"
        # A port still used by a local graph is absent from the target.
        orphan = dict(original, edges=[original["edges"][0], dict(original["edges"][1], fromPort="retired")])
        blocked = call(review, flow=orphan, selection=selection)
        assert not blocked.get("patch") and blocked["diagnostics"][0]["status"] == "Blocked"
        assert "Disconnected edge" in str(blocked["diagnostics"][0]["reasons"])
        preview = call(review, flow=original, selection=selection)
        request = dict(flow_id=flow["id"], draft_version=int(version),
                       selection=[dict(node_id=i, source=source, target=target) for i in ids])
        result = mcp("review_plugin_upgrade", request)
        assert result["review"] == preview["review"] and len(result["patch"]) == 2
        assert read() == original
        apply = dict(request=request, review=result["review"])
        mcp("apply_plugin_upgrade", dict(apply, review="stale"), rejected=True)
        # A concurrent editor with unsaved changes blocks even a current review.
        call.sql(f"""INSERT INTO flow_presence (tenant_id,flow_id,stream_id,user_id,expires_at)
            SELECT tenant_id,'{flow['id']}',gen_random_uuid(),id,now()+interval '45 seconds'
            FROM users LIMIT 1""")
        try:
            mcp("apply_plugin_upgrade", apply, rejected=True)
            assert read() == original
        finally:
            call.sql(f"DELETE FROM flow_presence WHERE flow_id='{flow['id']}'")
        call("PluginService/SetPluginActivation", package=manifest["id"],
             version="2.0.0", enabled=False)
        mcp("apply_plugin_upgrade", apply, rejected=True)
        assert read() == original
        call("PluginService/SetPluginActivation", package=manifest["id"],
             version="2.0.0", enabled=True)
        apply["review"] = mcp("review_plugin_upgrade", request)["review"]
        mcp("apply_plugin_upgrade", apply)
        updated = read()
        assert updated["publishedVersion"] == version
        assert [node["type"] for node in updated["nodes"][1:]] == [target, target]
        assert updated["edges"] == original["edges"]
        mcp("apply_plugin_upgrade", apply, rejected=True)
        assert read() == updated
        remaining = mcp("list_plugin_upgrade_flows", dict(pin=pin, filter="published"))
        assert remaining["flows"][0]["draft_nodes"] == 0 and remaining["published_flows"] == 1
        call("VersionService/PublishFlow", flowId=flow["id"],
             expectedDraftVersion=updated["draftVersion"], expectedPublishedVersion=version)
        check = mcp("inspect_plugin_removal", pin, bearer=admin)
        assert check["pending_nodes"] and not check["published_nodes"]
        assert integration.run(call, target, {}, [{}])["status"] == "succeeded"

    assert integration.resume_snapshot(call, source, {}, [{}], upgrade)["status"] == "succeeded"
    check = mcp("inspect_plugin_removal", pin, bearer=admin)
    assert check["historical_nodes"] and not check["blocked"], check
    removal = dict(pin=pin, installation=check["installation"], confirm=True)
    mcp("remove_unused_plugin", removal, rejected=True, bearer=admin)
    removal["acknowledge_history"] = True
    mcp("remove_unused_plugin", dict(removal, confirm=False), rejected=True, bearer=admin)
    mcp("remove_unused_plugin", removal, rejected=True)
    # A new draft reference after inspection invalidates confirmation.
    raced = call("VersionService/RestoreVersion", flowId=flow["id"], version=version,
                 expectedDraftVersion=read()["draftVersion"])["flow"]
    mcp("remove_unused_plugin", removal, rejected=True, bearer=admin)
    call("VersionService/RestoreVersion", flowId=flow["id"], version=raced["publishedVersion"],
         expectedDraftVersion=raced["draftVersion"])
    assert not mcp("inspect_plugin_removal", pin, bearer=admin)["blocked"]
    assert mcp("remove_unused_plugin", removal, bearer=admin)["removed"]
    assert integration.run(call, read()["nodes"][1]["type"], {}, [{}])["status"] == "succeeded"
    install("1.0.0")
    mcp("remove_unused_plugin", removal, rejected=True, bearer=admin)
    print("Atomic two-node upgrade, stale review, publication and paused old pin passed")


if __name__ == "__main__":
    with integration.tenant(lambda *_: None) as api:
        verify(api, Path(sys.argv[1]))
