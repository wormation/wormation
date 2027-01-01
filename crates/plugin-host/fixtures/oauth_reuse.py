"""Reuse Calendar 0.2.0 accounts on 0.3.0 with simulated Google consent (plan 507).

    python3 -B crates/plugin-host/fixtures/oauth_reuse.py OLD_BUNDLE NEW_BUNDLE

Build wormation-server and mock_worker.py first.
"""
import argparse
import json
from pathlib import Path
import tempfile
from urllib.parse import urlsplit
import urllib.request

import consent
import integration as api

AUTH = "https://accounts.google.com/o/oauth2/v2/auth"
TOKEN = "https://oauth2.googleapis.com"
SCOPE = "https://www.googleapis.com/auth/calendar."
LIST = SCOPE + "calendarlist.readonly"
SCOPES = dict(read=SCOPE + "events.readonly", edit=SCOPE + "events")
ROUTE = [dict(method="DELETE", path="/calendar/v3/calendars")]
DAY = dict(timeMin="2026-03-29T00:00:00Z", timeMax="2026-03-30T00:00:00Z")
CREATE = dict(operation="create", calendarId="primary", summary="{{ $json.title }}",
              start="{{ $json.start }}", end="{{ $json.end }}")
ITEM = dict(title="Meeting", start="2026-03-29T09:00:00Z", end="2026-03-29T10:00:00Z", event="abc_123")
UPDATE = dict(operation="update", calendarId="primary", eventId="{{ $json.event }}", summary="Moved")
DELETE = dict(operation="delete", calendarId="primary", eventId="{{ $json.event }}", confirmDelete=True)
READ = dict(DAY, operation="list", calendarId="primary")


def refused(action, text):
    try:
        action()
    except RuntimeError as error:
        assert text in str(error), error
        assert "sentinel" not in str(error) and "access-" not in str(error)
    else:
        raise AssertionError("accepted: " + text)


def mcp(call, scopes):
    token = call("AuthService/IssueApiToken", name="Reuse", scopes=scopes)["token"]

    def tool(name, **arguments):
        body = dict(jsonrpc="2.0", id=1, method="tools/call", params=dict(name=name, arguments=arguments))
        request = urllib.request.Request(call.url + "/mcp", json.dumps(body).encode(), {
            "Authorization": "Bearer " + token, "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"})
        with urllib.request.urlopen(request, timeout=15) as response:
            data = response.read().decode()
        if not data.startswith("{"):
            data = next(line[5:] for line in data.splitlines() if line.startswith("data:") and "result" in line)
        result = json.loads(data)
        if "result" not in result or result["result"].get("isError"):
            raise RuntimeError(json.dumps(result))
        return result["result"]["structuredContent"]
    return tool


def check(old_bundle, new_bundle):
    oauth = consent.OAuth(TOKEN)
    calls = []

    def respond(method, path, headers, raw):
        if path == "/token":
            return oauth.exchange(method, path, headers, raw)
        calls.append((method, urlsplit(path).path, headers["Authorization"]))
        if method == "DELETE":
            return 204, b""
        return 200, {} if method == "GET" else dict(json.loads(raw), id="abc_123")

    with tempfile.TemporaryFile() as logs, api.tenant(respond, log=logs, trace=True) as call:
        def install(bundle):
            plugin = api.install(call, bundle)
            target, = [r["id"] for r in plugin["credentialRequests"]]
            consent.activate(call, plugin, [target], enabled=True)
            return plugin, target, plugin["kinds"][0]

        def candidates(plugin):
            page = call("PluginService/ListPluginCredentials", package=plugin["package"], version=plugin["version"])
            return {c["id"]: c for c in page["candidates"]}

        def change(plugin, row, grant=True, trust=True, **extra):
            call("PluginService/ReviewPluginCredentials", installation=plugin["installation"],
                 acknowledgeUnsigned=trust, changes=[dict(id=row["id"], targetType=row["targetType"],
                                                          revision=row["revision"], grant=grant, **extra)])

        def run(kind, config, account):
            calls.clear()
            return api.run(call, kind, dict(config, credential=account), [ITEM])

        def denied(kind, config, account):
            try:
                result = run(kind, config, account)
            except RuntimeError as error:
                assert "credential" in str(error).lower(), error
            else:
                assert result["status"] == "failed", result
            assert not calls, calls

        old, old_type, old_kind = install(old_bundle)
        assert old["version"] == "0.2.0"
        accounts = {}
        for access, scope in SCOPES.items():
            accounts[access] = call("CredentialService/CreateCredential", type=old_type, name="Calendar " + access,
                fields=dict(client_id="fixture", client_secret="sentinel", access=access))["credential"]["id"]
            oauth.authorize(call, accounts[access], access, AUTH, scope + " " + LIST)
        read, edit = accounts["read"], accounts["edit"]

        # A published flow with List and Create on the same account.
        flow = call("FlowService/CreateFlow", name="Calendar")["flow"]
        start, = flow["nodes"]
        flow.update(nodes=[start, dict(id="list", type=old_kind, configJson=json.dumps(dict(READ, credential=edit))),
                           dict(id="create", type=old_kind, configJson=json.dumps(dict(CREATE, credential=edit)))],
                    edges=[{"from": start["id"], "to": "list"}, {"from": start["id"], "to": "create"}])
        saved = call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])["flow"]
        call("VersionService/PublishFlow", flowId=saved["id"], expectedDraftVersion=saved["draftVersion"],
             expectedPublishedVersion=saved.get("publishedVersion", "0"))
        pinned = call("FlowService/GetFlow", id=saved["id"])["flow"]

        new, _, new_kind = install(new_bundle)
        assert new["version"] == "0.3.0"
        selection = [dict(nodeId=n, source=old_kind, target=new_kind) for n in ("list", "create")]

        def review():
            return call("FlowService/ReviewPluginUpgrade", flow=pinned, selection=selection)

        rows = candidates(new)
        assert not rows[read]["routes"].get("added") and not rows[read].get("reason")
        assert rows[edit]["routes"]["added"] == ROUTE and rows[edit]["targetVersion"] == "0.3.0"
        assert rows[edit]["routes"]["accessLabel"] == "Read and write"
        tool = mcp(call, ["admin", "credentials:read"])
        remote = {c["id"]: c for c in tool("list_plugin_credentials", package=new["package"], version="0.3.0")["candidates"]}
        for account in accounts.values():
            assert remote[account]["routes"]["id"] == rows[account]["routes"]["id"]
            assert remote[account]["routes"]["added"] == rows[account]["routes"].get("added", [])
        print("gRPC and MCP show the same review: read adds nothing, edit adds DELETE", flush=True)

        # Without acknowledgement nothing changes, on either adapter.
        review_id = rows[edit]["routes"]["id"]
        refused(lambda: change(new, rows[edit]), "additional HTTP access")
        refused(lambda: change(new, rows[edit], routeReview=rows[read]["routes"]["id"]), "out of date")
        refused(lambda: change(new, rows[edit], trust=False, routeReview=review_id), "unsigned")
        entry = dict(id=edit, target_type=rows[edit]["targetType"], revision=rows[edit]["revision"], grant=True)
        refused(lambda: tool("review_plugin_credentials", installation=new["installation"],
                             acknowledge_unsigned=True, changes=[entry]), "additional HTTP access")
        denied(new_kind, DELETE, edit)
        assert all(d["status"] == "Blocked" for d in review()["diagnostics"])
        assert run(old_kind, READ, edit)["itemsJson"] == "[]" and calls

        change(new, rows[read])
        tool("review_plugin_credentials", installation=new["installation"], acknowledge_unsigned=True,
             changes=[dict(entry, route_review=review_id)])
        assert all(c["linked"] for c in candidates(new).values())
        inventory = call("CredentialService/ListCredentials")["credentials"]
        assert {c["id"] for c in inventory} == {read, edit} and not oauth.refreshes
        print("Linked both accounts with the same IDs and no new consent", flush=True)

        # Both nodes are ready at once and keep their expressions.
        ready = review()
        assert [d["status"] for d in ready["diagnostics"]] == ["Ready", "Ready"], ready["diagnostics"]
        patch = {p["nodeId"]: p for p in ready["patch"]}
        assert json.loads(patch["create"]["configJson"]) == dict(CREATE, credential=edit)
        upgraded = json.loads(json.dumps(pinned))
        for node in upgraded["nodes"]:
            if node["id"] in patch:
                node.update(type=patch[node["id"]]["target"], configJson=patch[node["id"]]["configJson"])
        draft = call("FlowService/SaveFlow", flow=upgraded, expectedDraftVersion=pinned["draftVersion"])["flow"]
        assert draft["publishedVersion"] == pinned["publishedVersion"]
        restored = call("VersionService/RestoreVersion", flowId=draft["id"], version=pinned["publishedVersion"],
                        expectedDraftVersion=draft["draftVersion"])["flow"]
        assert restored["nodes"] == pinned["nodes"]
        print("Upgrade review ready for List and Create; publication and rollback unchanged", flush=True)

        for account, token in [(read, "read"), (edit, "edit")]:
            run(new_kind, READ, account)
            assert calls == [("GET", "/calendar/v3/calendars/primary/events", "Bearer access-" + token)]
        for config, method in [(CREATE, "POST"), (UPDATE, "PATCH")]:
            denied(new_kind, config, read)
            run(new_kind, config, edit)
            assert [c[0] for c in calls] == [method], calls
        denied(new_kind, DELETE, read)
        denied(new_kind, {k: v for k, v in DELETE.items() if k != "confirmDelete"}, edit)
        assert json.loads(run(new_kind, DELETE, edit)["itemsJson"]) == [dict(id="abc_123", deleted=True)]
        assert calls == [("DELETE", "/calendar/v3/calendars/primary/events/abc_123", "Bearer access-edit")]

        # The picker needs its own approval and serves both accounts.
        base = dict(kind=new_kind, field="calendarId", flowId=draft["id"])
        refused(lambda: call("PluginService/LookupPluginChoices", credentialId=read, **base), "")
        call("PluginService/SetPluginActivation", package=new["package"], version="0.3.0", enabled=True,
             installation=new["installation"], hosts=new["requestedHosts"], approvedTypes=[rows[read]["targetType"]],
             operations=[dict(o, approved=True) for o in new["operations"] if o["operation"] == "choices:calendarId"])
        for account in accounts.values():
            calls.clear()
            call("PluginService/LookupPluginChoices", credentialId=account, **base)
            assert [c[:2] for c in calls] == [("GET", "/calendar/v3/users/me/calendarList")]
        print("List, picker, Create, Update and one confirmed Delete enforced per account", flush=True)

        # Refresh happens once for the shared account. Releases keep one token.
        oauth.authorize(call, edit, "short", AUTH, SCOPES["edit"] + " " + LIST, expires=1)
        run(new_kind, READ, edit)
        run(old_kind, READ, edit)
        assert oauth.refreshes == ["refresh-short"] and calls[0][2] == "Bearer renewed-refresh-short"

        # A link revoked while a run is paused stops the DELETE. Others keep working.
        calls.clear()
        result = api.resume_snapshot(call, new_kind, dict(DELETE, credential=edit), [ITEM],
                                     before_resume=lambda: change(new, candidates(new)[edit], grant=False))
        assert result["status"] == "failed" and not calls, (result, calls)
        denied(new_kind, READ, edit)
        for kind, account in [(new_kind, read), (old_kind, edit)]:
            run(kind, READ, account)
            assert [c[0] for c in calls] == ["GET"]
        refused(lambda: change(new, rows[edit], routeReview=review_id), "changed")
        print("Refresh, revocation while paused and the pinned 0.2.0 node passed", flush=True)

        # Plan 514: both accounts move to 0.3.0. Nothing contacts Google.
        refreshes = list(oauth.refreshes)
        calls.clear()
        row = candidates(new)[edit]
        change(new, row, routeReview=row["routes"]["id"])
        for account in (read, edit):
            row = candidates(new)[account]
            tool("review_plugin_credentials", installation=new["installation"], acknowledge_unsigned=False, changes=[
                dict(id=account, target_type=row["targetType"], revision=row["revision"], grant=True, move_here=True)])
            refused(lambda: change(new, row, moveHere=True), "")
        inventory = {c["id"]: c for c in call("CredentialService/ListCredentials")["credentials"]}
        assert set(inventory) == {read, edit} and not calls and oauth.refreshes == refreshes
        assert {c["type"] for c in inventory.values()} == {rows[edit]["targetType"]}
        for kind in (old_kind, new_kind):
            for account in accounts.values():
                run(kind, READ, account)
                assert [c[0] for c in calls] == ["GET"]
        denied(new_kind, DELETE, read)
        run(new_kind, DELETE, edit)
        assert [c[0] for c in calls] == ["DELETE"]
        oauth.authorize(call, edit, "moved", AUTH, SCOPES["edit"] + " " + LIST, expires=1)
        run(old_kind, READ, edit)
        assert oauth.refreshes[-1] == "refresh-moved" and calls[0][2] == "Bearer renewed-refresh-moved"
        # Back to 0.2.0, which may be reviewed and revoked like any other link.
        back = candidates(old)[edit]
        assert back["linked"] and back["sourceVersion"] == "0.3.0"
        change(old, back, moveHere=True)
        run(new_kind, READ, edit)
        row = candidates(new)[edit]
        assert row["sourceVersion"] == "0.2.0" and row["routes"]["added"] == ROUTE
        change(new, row, grant=False)
        print("Moved both accounts, refreshed one and moved it back", flush=True)

        removal = call("PluginService/ListPluginRemovalCredentials", package=old["package"], version="0.2.0",
                       digest=old["digest"], installation=old["installation"])
        row, = removal["credentials"]
        target, = row["targets"]
        assert row["id"] == edit and target["routeReview"] and target["version"] == "0.3.0"
        row = candidates(new)[edit]
        change(new, row, routeReview=row["routes"]["id"])
        audit = call.sql("SELECT coalesce(string_agg(details::text,''),'') FROM audit_events "
                         "WHERE action LIKE 'plugin.credential.%'")
        assert "DELETE" in audit and "sentinel" not in audit and "access-" not in audit
        logs.seek(0)
        text = logs.read().decode()
        assert "server listening" in text
        for secret in ("sentinel", "access-read", "access-edit", "refresh-"):
            assert secret not in text, secret
        second = call("TeamService/CreateTenant", name="Second", slug="second")["tenantId"]
        call("TeamService/SwitchTenant", tenantId=second)
        refused(lambda: change(new, row, routeReview=row["routes"]["id"]), "not installed")
        print("Removal guidance, audit, logs and tenant isolation passed", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    args = parser.parse_args()
    check(args.old, args.new)
