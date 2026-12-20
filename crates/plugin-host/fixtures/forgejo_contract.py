"""316: probe public shapes on a fresh local Forgejo. Never use a real account."""
import base64
import json
import secrets
import subprocess
import urllib.error
import urllib.request

from cutover import cmd, ready


IMAGE = "codeberg.org/forgejo/forgejo@sha256:c983feb402213102f5e07dc75df515722ec6f43dc4bef2416cee34d49a699cf7"


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def probe(container):
    address = cmd("docker", "port", container, "3000/tcp", text=True).strip()
    assert address.startswith("127.0.0.1:") and address[10:].isdigit()
    root = f"http://{address}/api/v1"
    client = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    ready(lambda: client.open(root + "/version", timeout=2).status == 200)
    with client.open(root + "/version", timeout=2) as response:
        version = json.load(response)["version"]
        assert version.startswith("17.0.4"), version
        print("Forgejo", version)
    password = secrets.token_urlsafe(32)
    cmd("docker", "exec", container, "forgejo", "admin", "user", "create",
        "--username", "fixture", "--email", "fixture@example.test",
        "--password", password, "--must-change-password=false", "--admin")
    basic = "Basic " + base64.b64encode(f"fixture:{password}".encode()).decode()

    def call(method, path, body, expected, auth=basic):
        req = urllib.request.Request(root + path, method=method,
                                     headers={"Authorization": auth, "Content-Type": "application/json"},
                                     data=json.dumps(body).encode() if body is not None else None)
        try:
            with client.open(req, timeout=10) as response:
                status = response.status
                assert status in expected, status
                raw = response.read(65537)
                assert len(raw) <= 65536
                data = json.loads(raw) if raw else {}
                print(method, path, status, sorted(data) if path.endswith(("/tokens", "/runners")) else "")
                return data, response.headers
        except urllib.error.HTTPError as error:
            if error.code in expected:
                print(method, path, error.code, "denied")
                return {}, {}
            raise RuntimeError(f"{method} {path}: HTTP {error.code}") from None

    call("POST", "/user/repos", {"name": "tools", "private": True}, {201})
    route = "/repos/fixture/tools/actions"
    for _ in range(2):
        data, _ = call("PUT", route + "/secrets/CI_KEY", {"data": secrets.token_hex()}, {201, 204})
        assert not data
    data, headers = call("POST", "/users/fixture/tokens",
                         {"name": "probe", "scopes": ["read:user"]}, {201})
    assert "sha1" not in headers and type(data.get("id")) is int
    token = data["sha1"]
    assert isinstance(token, str) and token
    user, _ = call("GET", "/user", None, {200}, "token " + token)
    assert user["login"] == "fixture"
    call("POST", "/users/fixture/tokens", {"name": "nested", "scopes": ["read:user"]},
         {401, 403}, "token " + token)
    runner, headers = call("POST", route + "/runners", {"name": "probe"}, {201})
    assert "token" not in headers and type(runner.get("id")) is int
    assert isinstance(runner["token"], str) and runner["token"] and token != runner["token"]
    # Declare a newly created runner without claiming a task or installing it.
    declare = urllib.request.Request(
        root.removesuffix("/v1") + "/actions/runner.v1.RunnerService/Declare",
        headers={"X-Runner-UUID": runner["uuid"], "X-Runner-Token": runner["token"],
                 "Content-Type": "application/json", "Connect-Protocol-Version": "1"},
        data=b'{"version":"wormation","labels":[]}')
    with client.open(declare, timeout=10) as response:
        assert response.status == 200
        declared = json.load(response)["runner"]
        assert declared["id"] == str(runner["id"]) and declared["uuid"] == runner["uuid"]
    print("JSON-only token locations, scoped token consumption and runner declaration verified")


if __name__ == "__main__":
    cid = cmd("docker", "run", "--rm", "-d", "-p", "127.0.0.1::3000",
              "-e", "FORGEJO__security__INSTALL_LOCK=true",
              "-e", "FORGEJO__actions__ENABLED=true",
              "-e", "FORGEJO__database__DB_TYPE=sqlite3", IMAGE, text=True).strip()
    try:
        probe(cid)
    finally:
        subprocess.run(["docker", "rm", "-fv", cid], check=True, stdout=subprocess.DEVNULL)
