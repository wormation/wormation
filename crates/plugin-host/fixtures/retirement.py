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
    """Rehearse a database upgrade without sending requests to a service."""
    import integration

    requests = []

    def respond(method, path, headers, _body):
        requests.append((method, path))
        assert headers["x-fixture-origin"] == "https://example.org"
        assert method == "GET" and path.startswith("/wp-json/wp/v2/posts?")
        return 200, [], {"X-WP-TotalPages": "1"}

    with integration.tenant(respond) as call:
        flow = call("FlowService/CreateFlow", name="Offline bundle")["flow"]
        start, = flow["nodes"]
        native = "integration.wordpress"
        catalog = call("FlowService/ListNodeTypes", includeBehaviorVersions=True)
        retired = set(catalog["retiredIntegrations"])
        guided = set(catalog["guidedReplacements"])
        assert len(retired) == 22 and native in guided and guided < retired
        assert "integration.discord" in retired - guided
        assert retired.isdisjoint(node["type"] for node in catalog["types"])
        graph = dict(nodes=[dict(id=start["id"], type=start["type"]),
                            dict(id="legacy", type=native, behaviorVersion=1,
                                 config=dict(siteOrigin="https://example.org", operation="find"))],
                     edges=[{"from": start["id"], "to": "legacy"}])
        # Seed the pre-upgrade definition directly: new saves must reject it.
        call.sql(f"""SET wormation.behavior_epoch='1'; SET wormation.plugin_protocol='0.3.0';
                     SET wormation.plugin_dev_builds='1';
                     UPDATE flows SET definition='{json.dumps(graph)}' WHERE id='{flow["id"]}'""")
        saved = call("FlowService/GetFlow", id=flow["id"])["flow"]
        try:
            call("FlowService/SaveFlow", flow=saved, expectedDraftVersion=saved["draftVersion"])
        except RuntimeError as err:
            assert "was removed" in str(err) and "wordpress" in str(err), err
        else:
            raise AssertionError("retired native action accepted")
        portable = dict(format=3, variables={}, flows=[dict(key=flow["id"], name="Offline",
                                                           credentials=[], settings={}, definition=graph)])
        try:
            call("VersionService/ImportBundle", bundleJson=json.dumps(portable))
        except RuntimeError as err:
            assert "wordpress" in str(err), err
        else:
            raise AssertionError("retired native action imported")
        page = call("FlowService/ListNativeReferences")
        drafts = {r["objectId"] for r in page["references"]
                  if r["source"] == "draft" and r["kind"] == native and r["behavior"] == 1
                  and r["status"] == "blocked" and r["editable"] and not r.get("implicit")}
        assert drafts == {flow["id"]}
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
            assert (flow["id"] in data) == (missing is None)
            assert "example.org" not in data
        if wordpress:
            migrate(call, saved, integration.install(call, wordpress))
            assert not requests
            run = call("RunService/StartRun", flowId=flow["id"], inputJson="[{}]")["runId"]
            call("RunService/WatchRun", runId=run)
            result = call("RunService/GetRun", runId=run)["state"]["run"]
            assert result["status"] == "succeeded" and len(requests) == 1, result
            print("Migrated WordPress draft executed one loopback GET.")
            multiple = call("FlowService/CreateFlow", name="Several removed actions")["flow"]
            graph["nodes"].append(dict(id="another", type="integration.slack", config={}))
            graph["edges"].append({"from": "legacy", "to": "another"})
            call.sql(f"""SET wormation.behavior_epoch='1'; SET wormation.plugin_protocol='0.3.0';
                         SET wormation.plugin_dev_builds='1';
                         UPDATE flows SET definition='{json.dumps(graph)}' WHERE id='{multiple["id"]}'""")
            preview = call("FlowService/ReviewPluginReplacement", flowId=multiple["id"],
                           nodeId="legacy", draftVersion=multiple["draftVersion"])
            assert not preview.get("review") and any("multiple removed" in b for b in preview["blockers"])
            assert len(requests) == 1
    print("Removed action rejected on save and import; inventory, MCP scopes and redaction passed.")


def migrate(call, flow, plugin):
    call("PluginService/SetPluginActivation", package="wordpress", version=plugin["version"],
         enabled=True, hosts=["example.org"], installation=plugin["installation"],
         acknowledgeUnsigned=True)

    selection = dict(flowId=flow["id"], nodeId="legacy", draftVersion=flow["draftVersion"])
    preview = call("FlowService/ReviewPluginReplacement", **selection)
    call("FlowService/ReviewPluginReplacement", **selection, review=preview["review"])
    page = call("FlowService/ListNativeReferences")
    draft, = [r for r in page["references"] if r["source"] == "draft"]
    assert draft["status"] == "artifact" and draft["kind"] == plugin["kinds"][0]
    print("Reviewed replacement of a removed WordPress action passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="also check a portable native workflow")
    parser.add_argument("--wordpress", type=Path, help="also check draft migration with the 0.1.0 bundle")
    args = parser.parse_args()
    with cutover.database() as database, tempfile.TemporaryDirectory() as work:
        rehearse(*database, work)
    if args.offline or args.wordpress:
        offline_bundle(args.wordpress)
