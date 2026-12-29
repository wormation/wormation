"""Verify isolation and refresh for two synthetic packages on loopback."""
import json
from pathlib import Path
import tempfile
from urllib.parse import parse_qs

import consent
import integration as api


def check():
    oauth = consent.OAuth("https://auth.example")
    requests = []

    def respond(method, path, headers, raw):
        if path == "/token":
            params = parse_qs(raw.decode())
            assert params["client_id"] == ["fixture-client"]
            assert params["client_secret"] == ["fixture-secret"]
            return oauth.exchange(method, path, headers, raw)
        assert headers["x-fixture-origin"] == "https://scoped.example"
        assert (method, path) == ("GET", "/records")
        requests.append(headers["Authorization"])
        return 200, {"id": 42}

    # Both packages use identical local types, endpoints, client and component.
    # The package identity must still prevent use of the other package's grant.
    source = json.loads((api.ROOT / "target/scoped/oauth.wormation-plugin").read_bytes())
    with tempfile.TemporaryDirectory() as work, api.tenant(respond) as call:
        accounts = {}
        kinds = {}
        for package, access in [("first", "read"), ("second", "edit")]:
            source["manifest"]["id"] = package
            bundle = Path(work) / f"{package}.wormation-plugin"
            bundle.write_text(json.dumps(source))
            plugin = api.install(call, bundle)
            recipe, = plugin["credentialRequests"]
            kinds[package], = [k for k in plugin["kinds"] if ".test.private@" in k]
            consent.activate(call, plugin, [recipe["id"]], enabled=True)
            fields = dict(client_id="fixture-client", client_secret="fixture-secret", access=access)
            saved = call("CredentialService/CreateCredential", name=package, type=recipe["id"],
                         fields=fields)["credential"]
            assert "fixture-secret" not in json.dumps(saved)
            accounts[package] = saved["id"]
            oauth.authorize(call, saved["id"], package, "https://auth.example/authorize",
                            "records." + access, expires=1 if package == "second" else 3600)
        for package, other in [("first", "second"), ("second", "first")]:
            try:
                result = api.run(call, kinds[package], dict(credential=accounts[other]), [{}])
            except RuntimeError as err:
                assert "credential" in str(err).lower(), err
            else:
                assert result["status"] == "failed", result
        assert not requests and not oauth.refreshes
        for package, account in accounts.items():
            result = api.run(call, kinds[package], dict(credential=account), [{}])
            assert result["status"] == "succeeded", result.get("error")
            assert json.loads(result["itemsJson"]) == [{"id": 42}]
        assert requests == ["Bearer access-first", "Bearer renewed-refresh-second"]
        assert oauth.refreshes == ["refresh-second"]
        print("Independent grants, cross-package denial and isolated refresh passed")


if __name__ == "__main__":
    check()
