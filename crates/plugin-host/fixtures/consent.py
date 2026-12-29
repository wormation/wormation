"""Exercise the OAuth callback and token exchange against the disposable worker."""
import base64
import hashlib
import json
import urllib.request
from urllib.parse import parse_qsl, urlencode, urlsplit

import integration


class OAuth:
    def __init__(self, token_origin):
        root = integration.WORKER.parents[1]
        assert (root / "oauth-revision").read_bytes() == (root / "revision").read_bytes()
        self.origin = token_origin
        self.codes = {}
        self.refreshes = []
        self.revoked = set()

    def exchange(self, method, path, headers, raw):
        assert headers["x-fixture-origin"] == self.origin and method == "POST"
        fields = dict(parse_qsl(raw.decode()))
        if fields["grant_type"] == "authorization_code":
            account = fields["code"]
            query, scope, expires = self.codes.pop(account)
            digest = hashlib.sha256(fields["code_verifier"].encode()).digest()
            assert base64.urlsafe_b64encode(digest).decode().rstrip("=") == query["code_challenge"]
            assert fields["redirect_uri"] == query["redirect_uri"]
            return 200, dict(access_token="access-" + account, refresh_token="refresh-" + account,
                             token_type="Bearer", expires_in=expires, scope=scope)
        assert fields["grant_type"] == "refresh_token"
        token = fields["refresh_token"]
        self.refreshes.append(token)
        if token in self.revoked:
            return 400, {"error": "invalid_grant"}
        return 200, dict(access_token="renewed-" + token, refresh_token="rotated-" + token,
                         token_type="Bearer", expires_in=3600)

    def authorize(self, call, credential, account, endpoint, scope, *, granted=None, expires=3600):
        start = call("CredentialService/BeginOAuth", id=credential)
        url = urlsplit(start["authorizationUrl"])
        assert url._replace(query="").geturl() == endpoint
        query = dict(parse_qsl(url.query))
        assert query["scope"] == scope and query["code_challenge_method"] == "S256"
        assert query["access_type"] == "offline" and query["prompt"] == "consent"
        assert query["redirect_uri"] == call.url + "/oauth/callback"
        self.codes[account] = (query, granted or scope, expires)
        callback = query["redirect_uri"] + "?" + urlencode(dict(state=query["state"], code=account))
        with urllib.request.urlopen(callback, timeout=5) as response:
            assert response.status == 202
        jobs = call("CredentialService/WatchCredentialJob", jobId=start["jobId"])
        last = jobs[-1] if isinstance(jobs, list) else jobs
        mismatch = granted and sorted(granted.split(" ")) != sorted(scope.split(" "))
        assert last["job"]["status"] == ("failed" if mismatch else "succeeded"), last
        assert "refresh-" not in json.dumps(jobs)


def activate(call, plugin, types, *, enabled=False, changes=(), hosts=None):
    return call("PluginService/SetPluginActivation", package=plugin["package"], version=plugin["version"],
                installation=plugin["installation"], enabled=enabled, approvedTypes=types,
                hosts=plugin["requestedHosts"] if hosts is None else hosts,
                acknowledgeUnsigned=True, changes=list(changes))["plugin"]


def link(call, plugin, credential, *, hosts=None):
    candidates = call("PluginService/ListPluginCredentials", package=plugin["package"],
                      version=plugin["version"])["candidates"]
    row, = [c for c in candidates if c["id"] == credential]
    assert not row.get("reason") and not row.get("linked")
    return activate(call, plugin, [row["targetType"]], enabled=True, hosts=hosts, changes=[
        dict(id=credential, targetType=row["targetType"], revision=row["revision"], grant=True)])
