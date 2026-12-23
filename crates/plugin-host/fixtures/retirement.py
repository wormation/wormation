"""Rehearse plan 360 with a local server binary and disposable Postgres 18.

Run from the core root: python3 -B crates/plugin-host/fixtures/retirement.py
No production connection, stored credentials or external services are used.
"""
import argparse
import json
import os
import subprocess
import tempfile
import urllib.request
import uuid
from pathlib import Path

import cutover


def rehearse(cid, port, work):
    env = dict(PATH=os.environ["PATH"], HOME=work,
               DATABASE_URL=f"postgres://postgres:{cutover.PASSWORD}@127.0.0.1:{port}/postgres")

    def sql(statement):
        return cutover.cmd("docker", "exec", cid, "psql", "-U", "postgres",
                           "-v", "ON_ERROR_STOP=1", "-Atc", statement, text=True).strip()

    def check(candidate, expected, *scope):
        command = [cutover.SERVER, "node-versions", "--retirement", "--json",
                   *(scope or ["--all-tenants"]), "--check", candidate]
        result = subprocess.run(command, env=env, cwd=work, text=True,
                                capture_output=True, timeout=60)
        assert result.returncode == expected, (result.returncode, result.stderr)
        assert "PRIVATE" not in result.stdout + result.stderr
        records = [json.loads(line) for line in result.stdout.splitlines()]
        final = records[-1]
        assert final["event"] == "result"
        assert final["status"] == {0: "clear", 2: "blocked", 3: "incomplete"}[expected]
        if expected == 2:
            tenant, = (r for r in records if r["event"] == "tenant" and r["tenant"] == "unused")
            slack = {(r["source"], r["behavior"], r["implicit"], r["uses"])
                     for r in tenant["counts"] if r.get("kind") == "integration.slack"}
            assert slack == {(source, 1, implicit, 1) for source in ("draft", "history")
                             for implicit in (True, False)}
        return final

    bot = "integration.discord@2"
    check(bot, 3)
    assert not sql("SELECT to_regclass('tenants')")
    cutover.cmd(cutover.SERVER, "migrate", env=env, cwd=work)
    check(bot, 0)
    sql("INSERT INTO tenants(slug,name) VALUES ('unused','Unused')")
    setup = """SET wormation.behavior_epoch='1';
               SET wormation.plugin_protocol='0.3.0';
               SET wormation.plugin_dev_builds='1';"""
    sql(setup + """
        WITH f AS (INSERT INTO flows(tenant_id,name,definition,enabled)
          SELECT id,'Unused','{"nodes":[
            {"id":"bot","type":"integration.discord","behaviorVersion":2,"config":{"secret":"PRIVATE"}},
            {"id":"old","type":"integration.slack"},
            {"id":"new","type":"integration.slack","behaviorVersion":1}]}',false
          FROM tenants WHERE slug='unused' RETURNING *)
        INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
        SELECT tenant_id,id,1,name,definition,'{}' FROM f""")
    snapshot = """SELECT definition, draft_version, updated_at FROM flows
                  WHERE tenant_id=(SELECT id FROM tenants WHERE slug='unused')"""
    before = sql(snapshot)
    assert check(bot, 2)["blockers"] == 2
    assert check(bot + ",integration.slack@1", 2)["blockers"] == 6
    assert check("integration.discord@1", 0)["tenants"] == 2
    check(bot, 0, "--tenant", "default")
    check("integration.discord@3", 3)
    check(bot, 3, "--tenant", "missing")
    assert sql(snapshot) == before
    # A missing partition must not be interpreted as an empty tenant.
    sql("ALTER TABLE flow_package_releases DETACH PARTITION tenant_default.flow_package_releases")
    check("integration.discord@1", 3)
    check(bot, 2, "--tenant", "unused")
    assert sql(snapshot) == before
    sql(setup + """UPDATE flows SET definition='{"nodes":[{"id":"future",
        "type":"integration.slack","behaviorVersion":999}]}'
        WHERE tenant_id=(SELECT id FROM tenants WHERE slug='unused')""")
    check(bot, 3, "--tenant", "unused")
    print("Preflight passed: no bootstrap, exact candidates, tenant isolation, redaction and no writes.")


def offline_bundle(wordpress):
    """Optional compatible-release check. Requires the isolated mock_worker.py build."""
    import integration

    def unexpected_request(*_):
        raise AssertionError("export, import and inventory must not contact the service")

    with integration.tenant(unexpected_request) as call:
        flow = call("FlowService/CreateFlow", name="Offline bundle")["flow"]
        start, = flow["nodes"]
        native = "integration.wordpress"
        flow["nodes"].append(dict(id="legacy", type=native, behaviorVersion=1,
                                  configJson=json.dumps(dict(siteOrigin="https://example.org",
                                                             operation="find"))))
        flow["edges"] = [{"from": start["id"], "to": "legacy"}]
        call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])
        archive = call("VersionService/ExportBundle", flowIds=[flow["id"]])["bundleJson"]
        portable = json.loads(archive)
        member, = portable["flows"]
        member["key"] = str(uuid.uuid4())
        restored, = call("VersionService/ImportBundle", bundleJson=json.dumps(portable))["flowIds"]
        assert restored != flow["id"]
        page = call("FlowService/ListNativeReferences")
        drafts = {r["objectId"] for r in page["references"]
                  if r["source"] == "draft" and r["kind"] == native and r["behavior"] == 1
                  and r["status"] == "blocked" and r["editable"] and not r.get("implicit")}
        assert drafts == {flow["id"], restored}
        required = ["flows:read", "flows:write", "runs:read"]
        for missing in [*required, None]:
            token = call("AuthService/IssueApiToken", name="Inventory permissions",
                         scopes=[s for s in required if s != missing])["token"]
            body = dict(jsonrpc="2.0", id=1, method="tools/call",
                        params=dict(name="list_native_references", arguments={}))
            request = urllib.request.Request(call.url + "/mcp", json.dumps(body).encode(), {
                "Authorization": "Bearer " + token, "Content-Type": "application/json",
                "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"})
            with urllib.request.urlopen(request, timeout=15) as response:
                data = response.read().decode()
            assert (restored in data) == (missing is None)
            assert "example.org" not in data
        if wordpress:
            package_member(call, integration.install(call, wordpress))
    print("Compatible offline import, explicit v1, MCP scopes and redaction passed.")


def package_member(call, plugin):
    """Releasing a migrated draft must leave the previous library artifact intact."""
    call("PluginService/SetPluginActivation", package="wordpress", version=plugin["version"],
         enabled=True, hosts=["example.org"], installation=plugin["installation"],
         acknowledgeUnsigned=True)

    def library(method, **params):
        return call("FlowPackageService/" + method, packageName="acme/posts", **params)

    draft = library("SavePackageDraft", manifest=dict(title="Posts"))["draft"]
    draft = library("AddPackageMembers", expectedRevision=draft["revision"], memberTitle="Read")["draft"]
    member, = draft["members"]
    flow = call("FlowService/GetFlow", id=member["id"])["flow"]
    start, = flow["nodes"]
    flow["nodes"].append(dict(id="read", type="integration.wordpress",
                              configJson=json.dumps(dict(siteOrigin="https://example.org"))))
    flow["edges"] = [{"from": start["id"], "to": "read"}]
    saved = call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])["flow"]
    entry = dict(title="Read", memberKey=member["key"], triggerNode=start["id"], resultNode="read",
                 resultPort="main", outputSchemaJson='{"type":"object","properties":{},"required":[]}')
    library("SavePackageDraft", expectedRevision=library("GetPackageDraft")["draft"]["revision"],
            manifest=dict(title="Posts", entries=dict(read=entry)))

    def publish(version):
        review = library("ReviewPackage", version=version)
        library("PublishPackage", version=version, revision=review["revision"],
                bindings=dict(environment="default"))

    publish("1.0.0")
    original = library("ExportPackage", version="1.0.0")
    selection = dict(flowId=flow["id"], nodeId="read", draftVersion=saved["draftVersion"])
    preview = call("FlowService/ReviewPluginReplacement", **selection)
    call("FlowService/ReviewPluginReplacement", **selection, review=preview["review"])
    publish("2.0.0")
    assert library("ExportPackage", version="1.0.0") == original
    page = call("FlowService/ListNativeReferences")
    releases = {r["revision"]: r["status"] for r in page["references"] if r["source"] == "package"}
    assert releases == {"1.0.0": "blocked", "2.0.0": "artifact"}, releases
    print("Package member replacement, separate release and preserved native artifact passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="also check a portable native workflow")
    parser.add_argument("--wordpress", type=Path, help="also check a library draft with the 0.1.0 bundle")
    args = parser.parse_args()
    with cutover.database() as database, tempfile.TemporaryDirectory() as work:
        rehearse(*database, work)
    if args.offline or args.wordpress:
        offline_bundle(args.wordpress)
