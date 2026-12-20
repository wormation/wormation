"""316 installed protected HTTP tests. Run --build first, then use mock_worker.py."""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import tempfile
import threading
import urllib.request
import uuid

import choices
import integration as api


ROOT = "https://git.example/sub"
SECRET = "canary-payload-316"
PASSWORD = "canary-auth-316"
ISSUED = "canary-issued-316"
OTHER = "canary-other-316"
RUNNER = str(uuid.uuid4())
MANAGER = "canary-manager-316"
ROTATED = "canary-rotated-316"


def clean(data):
    for canary in (SECRET, PASSWORD, ISSUED, OTHER, RUNNER, MANAGER, ROTATED):
        assert canary not in str(data), "secret escaped protected boundary"


def describe(call, kind, credentials):
    scopes = ["flows:read"] + (["credentials:read"] if credentials else [])
    token = call("AuthService/IssueApiToken", name="Protected review " + str(credentials), scopes=scopes)["token"]
    body = dict(jsonrpc="2.0", id=1, method="tools/call",
                params=dict(name="describe_node_type", arguments=dict(type=kind)))
    req = urllib.request.Request(call.url + "/mcp", json.dumps(body).encode(), {
        "Authorization": "Bearer " + token, "Content-Type": "application/json",
        "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"})
    with urllib.request.urlopen(req, timeout=15) as response:
        data = response.read().decode()
    clean(data)
    if not data.startswith("{"):
        data = next(line[5:] for line in data.splitlines() if line.startswith("data:") and "result" in line)
    return json.loads(data)["result"]["structuredContent"]


def run(sdk=None):
    sent = []
    current = SECRET
    reads = []
    revoke = False
    waiting = threading.Event()
    release = threading.Event()

    def respond(method, path, headers, raw):
        if path == "/v1/kv/data/build":
            assert method == "GET" and headers["x-vault-token"] == MANAGER
            reads.append(path)
            if revoke:
                activate("protected-input")
            return 200, {"data": {"data": {"key": current}}}
        sent.append((method, path))
        if path.endswith("/runner.v1.RunnerService/Declare"):
            assert method == "POST" and headers["x-runner-token"] == OTHER
            assert headers["x-runner-uuid"] == RUNNER and "authorization" not in headers
            assert json.loads(raw) == {"version": "wormation", "labels": []}
            return 200, {"runner": {"id": "31", "uuid": RUNNER, "token": OTHER}}
        auth = headers["authorization"]
        if path.endswith("/CI_KEY"):
            assert method == "PUT" and auth == "token " + PASSWORD
            assert json.loads(raw) == {"data": current}
            return 204, b""
        if path == "/sub/api/v1/user":
            assert method == "GET" and auth == "token " + ISSUED
            return 200, {"id": 77, "email": OTHER}
        if path.endswith("/runners"):
            assert method == "POST" and auth == "token " + PASSWORD
            return 201, {"id": 31, "token": OTHER, "uuid": RUNNER}
        assert auth == "Basic " + base64.b64encode(("fixture:" + PASSWORD).encode()).decode()
        if path == "/exchange":
            assert json.loads(raw) == {"data": SECRET}
            return 201, {"id": 17, "token": ISSUED, "echo": SECRET}
        assert path == "/sub/api/v1/users/fixture/tokens" and method == "POST"
        request = json.loads(raw)
        assert request["scopes"] == ["read:user"]
        if request["name"] == "lost":
            return None, None
        if request["name"] == "malformed":
            return 201, b'{"id":1,"sha1":"a","sha1":"b"}'
        if request["name"] == "concurrent":
            waiting.set()
            assert release.wait(4)
        if request["name"] == "competing":
            return 201, {"id": 42, "sha1": ISSUED}, {"sha1": OTHER}
        if request["name"] == "revoked":
            activate("protected-capture")
        if request["name"] == "cancel":
            run_id = call.sql("SELECT run_id FROM plugin_http_dispatches ORDER BY dispatched_at DESC LIMIT 1")
            call("RunService/CancelRun", runId=run_id)
        return 201, {"id": 42, "sha1": ISSUED, "token_last_eight": OTHER}, {"X-Extra": OTHER}

    with tempfile.TemporaryFile() as logs:
        with api.tenant(respond, log=logs, trace=True) as call:
            plugin = api.install(call, sdk or Path("target/protected/protected.wormation-plugin"))
            installation = plugin["installation"]
            kinds = {key: next(k for k in plugin["kinds"] if "test." + key + "@" in k)
                     for key in (["secret"] if sdk else ["secret", "issue", "verify", "exchange", "runner", "declare"])}

            def activate(exclude=""):
                call("PluginService/SetPluginActivation", installation=installation, enabled=True,
                     package=plugin["package"], version=plugin["version"], allowCredential=True,
                     hosts=plugin["requestedHosts"], operations=[dict(o, approved=True) for o in
                     plugin["operations"] if o["operation"] != exclude])

            def account(kind, **fields):
                return call("CredentialService/CreateCredential", name="Fixture " + kind,
                            type=kind, fields=fields)["credential"]["id"]

            def bind(key, action, auth, source="", base=ROOT, **target):
                response = call("PluginService/ApproveProtectedBinding", installation=installation,
                                kind=kinds[key], credential=auth, action=action, source=source,
                                target=dict(baseUrl=base, **target))
                return dict(credential=auth, binding=response["id"], confirm=response["id"])

            def review(config):
                data = call("PluginService/ListProtectedBindings", installation=installation)
                clean(data)
                return next(b for b in data["bindings"] if b["id"] == config["binding"])

            def denied(method, **request):
                before = len(sent)
                try:
                    call(method, **request)
                except RuntimeError as error:
                    clean(error)
                    assert len(sent) == before
                    return
                raise AssertionError(f"{method} should have failed")

            def invoke(key, config, expected=None, inputs=None, count=1):
                before = len(sent)
                try:
                    result = api.run(call, kinds[key], config, inputs or [{}])
                except RuntimeError as error:
                    clean(error)
                    if expected is not None or count:
                        raise
                    assert "invalid" in str(error).lower() or "protected" in str(error).lower()
                else:
                    clean(result)
                    if expected is not None:
                        assert result["status"] == "succeeded", result
                        assert json.loads(result["itemsJson"]) == [expected], result
                    else:
                        assert result["status"] == "failed", result
                assert len(sent) - before == count, sent

            legacy = str(uuid.uuid4())
            call.sql(f"""SET wormation.behavior_epoch='1'; SET wormation.plugin_protocol='0.3.0';
                         SET wormation.plugin_dev_builds='1';
                         INSERT INTO worker_registrations SELECT (jsonb_populate_record(w,
                         jsonb_build_object('instance_id','{legacy}','worker_id','old-worker',
                         'node_capabilities',array_remove(node_capabilities,'host:protected-http-v1')))).*
                         FROM worker_registrations w WHERE NOT stopped LIMIT 1""")
            try:
                activate()
            except RuntimeError as error:
                assert "upgrade all live workers" in str(error)
            else:
                raise AssertionError("Protected grant accepted with incompatible worker")
            call.sql(f"DELETE FROM worker_registrations WHERE instance_id='{legacy}'")
            activate()
            forge = account("forgejoApi", baseUrl=ROOT, token=PASSWORD)
            basic = account("httpBasic", origin="https://git.example", username="fixture", password=PASSWORD)
            source = account("protectedValue", value=SECRET)
            repo = dict(owner="team", repo="tools")
            update = bind("secret", "updateRepoSecret", forge, source, name="CI_KEY", **repo)
            invoke("secret", update, {"status": 204, "target": "CI_KEY"})
            if sdk:
                print(sdk.name, "installed, secret injected, receipt verified")
                return
            for allowed in (False, True):
                result = describe(call, kinds["secret"], allowed)
                assert "starter" not in result
                assert (update["binding"] in str(result)) == allowed
                assert (forge in str(result)) == allowed
            flow = call("FlowService/CreateFlow", name="Protected transfer")["flow"]
            start, = flow["nodes"]
            step = dict(id="step", type=kinds["secret"], configJson=json.dumps(update))
            flow.update(nodes=[start, step], edges=[{"from": start["id"], "to": "step"}])
            saved = call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])["flow"]
            clean(saved)
            clean(call("VersionService/PublishFlow", flowId=flow["id"], expectedDraftVersion=saved["draftVersion"],
                       expectedPublishedVersion=saved.get("publishedVersion", "0")))
            bundle = call("VersionService/ExportBundle", flowIds=[flow["id"]])["bundleJson"]
            clean(bundle)
            assert update["binding"] in bundle and forge not in bundle
            foreign = json.loads(bundle.replace(update["binding"], str(uuid.uuid4())))
            foreign["flows"][0]["key"] = str(uuid.uuid4())
            denied("VersionService/ImportBundle", bundleJson=json.dumps(foreign))
            assert len(sent) == 1
            binding = update["binding"]
            call.sql(f"UPDATE plugin_http_bindings SET digest=decode(repeat('00',32),'hex') WHERE id='{binding}'")
            invoke("secret", update, count=0)
            call.sql(f"""UPDATE plugin_http_bindings b SET digest=v.digest FROM plugin_versions v
                         WHERE b.id='{binding}' AND b.tenant_id=v.tenant_id AND b.installation=v.installation""")
            foreign_target = bind("secret", "updateRepoSecret", forge, source, name="CI_KEY", **repo)
            binding = foreign_target["binding"]
            other_tenant = str(uuid.uuid4())
            call.sql(f"INSERT INTO tenants(id,slug,name) VALUES('{other_tenant}','unrelated','Unrelated')")
            call.sql(f"UPDATE plugin_http_bindings SET tenant_id='{other_tenant}' WHERE id='{binding}'")
            invoke("secret", foreign_target, count=0)
            for id_ in (forge, source):
                denied("CredentialService/DeleteCredential", id=id_, force=True)
            denied("PluginService/ApproveProtectedBinding", installation=str(uuid.uuid4()),
                   kind=kinds["secret"], credential=forge, action="updateRepoSecret", source=source,
                   target=dict(baseUrl=ROOT, name="CI_KEY", **repo))
            current = ROTATED
            call("CredentialService/UpdateCredential", id=source, fields={"value": current})
            invoke("secret", update, {"status": 204, "target": "CI_KEY"})
            current = SECRET
            call("CredentialService/UpdateCredential", id=source, fields={"value": current})
            for attempt in ("route", "inject", "header"):
                invoke("secret", update, inputs=[{"try": attempt}], count=0)
            for extra in (dict(data="forbidden"), dict(raw=True), dict(credential=basic),
                          dict(confirm=""), {"$expressions": {"binding": "{{ $json.id }}"}}):
                invoke("secret", dict(update, **extra), count=0)
            activate("protected-input")
            invoke("secret", update, count=0)
            activate()
            print("Input, grant and route denials verified")

            manager = call("CredentialService/SaveSecretManager", secret=MANAGER, manager={
                "provider": "openbao", "name": "Fixture", "origin": "https://vault.example", "mount": "kv",
            })["manager"]
            managed = call("CredentialService/CreateCredential", name="Managed input", type="protectedValue",
                           managedFields={"value": dict(managerId=manager["id"], path="build", key="key",
                                                        label="Protected input")})["credential"]["id"]
            bound = bind("secret", "updateRepoSecret", forge, managed, name="CI_KEY", **repo)
            for current in (SECRET, ROTATED):
                invoke("secret", bound, {"status": 204, "target": "CI_KEY"})
            revoke = True
            invoke("secret", bound, count=0)
            assert len(reads) == 3 and review(bound)["state"] == "ready"
            revoke = False
            current = SECRET
            activate()
            print("Managed field rotation and revocation during resolution verified")

            def issue(name):
                return bind("issue", "userCreateToken", basic, name=name, account="fixture", scopes=["read:user"])

            token = issue("read")
            invoke("issue", token, inputs=[{}, {}], count=0)
            invoke("issue", token, {"id": 42, "captured": True})
            saved = review(token)
            assert saved["state"] == "filled"
            invoke("issue", token, count=0)
            verify = bind("verify", "verifyToken", saved["destination"])
            invoke("verify", verify, {"id": 77})
            runner = bind("runner", "registerRepoRunner", forge, name="build", **repo)
            invoke("runner", runner, {"id": 31, "captured": True})
            runner_id = review(runner)["destination"]
            declare = bind("declare", "declareRepoRunner", runner_id, name="build", **repo)
            invoke("declare", declare, {"id": 31, "declared": True})
            denied("PluginService/ApproveProtectedBinding", installation=installation, kind=kinds["declare"],
                   credential=runner_id, action="declareRepoRunner",
                   target=dict(baseUrl=ROOT, name="build", owner="team", repo="other"))
            other = account("httpBasic", origin="https://exchange.example", username="fixture", password=PASSWORD)
            combined = bind("exchange", "exchange", other, source, base="https://exchange.example")
            invoke("exchange", combined, {"id": 17, "captured": True})
            print("Sealed token, authorized consumption, runner and combined exchange verified")
            concurrent = issue("concurrent")
            with ThreadPoolExecutor(max_workers=1) as executor:
                job = executor.submit(invoke, "issue", concurrent, {"id": 42, "captured": True})
                try:
                    assert waiting.wait(10)
                    invoke("issue", concurrent, count=0)
                    denied("PluginService/RetireProtectedBinding", id=concurrent["binding"], reconciled=True)
                finally:
                    release.set()
                job.result()
            for name in ("lost", "malformed", "competing", "revoked", "cancel"):
                bad = issue(name)
                invoke("issue", bad)
                if name == "revoked":
                    activate()
                assert review(bad)["state"] == "uncertain"
                invoke("issue", bad, count=0)
                denied("PluginService/RetireProtectedBinding", id=bad["binding"])
                call("PluginService/RetireProtectedBinding", id=bad["binding"], reconciled=True)
            assert int(call.sql("SELECT count(*) FROM run_trace_segments")) > 0
            for table in ("flows", "runs", "node_runs", "node_run_outputs", "credentials", "run_trace_segments",
                          "plugin_http_dispatches", "plugin_http_audit", "plugin_http_bindings"):
                clean(call.sql(f"SELECT to_jsonb(t) FROM {table} t"))
        logs.seek(0)
        clean(logs.read())
        print("Lost and ambiguous replies blocked replay; persisted rows and logs clean")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="store_true")
    parser.add_argument("--sdk", type=Path, help="directory with the three candidate SDK bundles")
    args = parser.parse_args()
    if args.build:
        choices.build("protected", "protected-input")
    elif args.sdk:
        for language in ("rust", "javascript", "python"):
            run(args.sdk / f"{language}.wormation-plugin")
    else:
        run()
