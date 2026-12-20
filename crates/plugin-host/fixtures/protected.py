"""316 installed protected HTTP tests. Run --build first, then use mock_worker.py."""
import argparse
import base64
import json
from pathlib import Path
import tempfile

import choices
import integration as api


ROOT = "https://git.example/sub"
SECRET = "canary-payload-316"
PASSWORD = "canary-auth-316"
ISSUED = "canary-issued-316"
OTHER = "canary-other-316"


def clean(data):
    for canary in (SECRET, PASSWORD, ISSUED, OTHER):
        assert canary not in str(data), "secret escaped protected boundary"


def run():
    sent = []

    def respond(method, path, headers, raw):
        sent.append((method, path))
        auth = headers["authorization"]
        if path.endswith("/CI_KEY"):
            assert method == "PUT" and auth == "token " + PASSWORD
            assert json.loads(raw) == {"data": SECRET}
            return 204, b""
        if path == "/sub/api/v1/user":
            assert method == "GET" and auth == "token " + ISSUED
            return 200, {"id": 77, "email": OTHER}
        if path.endswith("/runners"):
            assert method == "POST" and auth == "token " + PASSWORD
            return 201, {"id": 31, "token": OTHER, "uuid": "fixture"}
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
        return 201, {"id": 42, "sha1": ISSUED, "token_last_eight": OTHER}, {"X-Extra": OTHER}

    with tempfile.TemporaryFile() as logs:
        with api.tenant(respond, log=logs) as call:
            plugin = api.install(call, Path("target/protected/protected.wormation-plugin"))
            installation = plugin["installation"]
            kinds = {key: next(k for k in plugin["kinds"] if "test." + key + "@" in k)
                     for key in ["secret", "issue", "verify", "exchange", "runner"]}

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

            activate()
            forge = account("forgejoApi", baseUrl=ROOT, token=PASSWORD)
            basic = account("httpBasic", origin="https://git.example", username="fixture", password=PASSWORD)
            source = account("protectedValue", value=SECRET)
            repo = dict(owner="team", repo="tools")
            update = bind("secret", "updateRepoSecret", forge, source, name="CI_KEY", **repo)
            invoke("secret", update, {"status": 204, "target": "CI_KEY"})
            for attempt in ("route", "inject", "header"):
                invoke("secret", update, inputs=[{"try": attempt}], count=0)
            for extra in (dict(data="forbidden"), dict(raw=True), dict(credential=basic),
                          dict(confirm=""), {"$expressions": {"binding": "{{ $json.id }}"}}):
                invoke("secret", dict(update, **extra), count=0)
            activate("protected-input")
            invoke("secret", update, count=0)
            activate()
            print("Input, grant and route denials verified")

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
            other = account("httpBasic", origin="https://exchange.example", username="fixture", password=PASSWORD)
            combined = bind("exchange", "exchange", other, source, base="https://exchange.example")
            invoke("exchange", combined, {"id": 17, "captured": True})
            print("Sealed token, authorized consumption, runner and combined exchange verified")
            for name in ("lost", "malformed"):
                bad = issue(name)
                invoke("issue", bad)
                assert review(bad)["state"] == "uncertain"
                invoke("issue", bad, count=0)
                call("PluginService/RetireProtectedBinding", id=bad["binding"], reconciled=True)
            for table in ("flows", "runs", "node_runs", "node_run_outputs", "credentials",
                          "plugin_http_dispatches", "plugin_http_audit", "plugin_http_bindings"):
                clean(call.sql(f"SELECT to_jsonb(t) FROM {table} t"))
        logs.seek(0)
        clean(logs.read())
        print("Lost and ambiguous replies blocked replay; persisted rows and logs clean")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="store_true")
    choices.build("protected", "protected-input") if parser.parse_args().build else run()
