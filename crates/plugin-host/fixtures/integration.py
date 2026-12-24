"""Disposable tenant API and local provider for integration plugin parity tests."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import hashlib
import os
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile
import threading
import urllib.request
import uuid

import cutover


ROOT = Path(__file__).resolve().parents[3]
SERVER = ROOT / "target/debug/wormation-server"
WORKER = ROOT / "target/mock-worker/debug/wormation-worker"


@contextmanager
def service(respond, tls=None):
    class Handler(BaseHTTPRequestHandler):
        def handle_request(self):
            body = self.rfile.read(int(self.headers.get("content-length", 0)))
            try:
                status, payload, *extra = respond(self.command, self.path, self.headers, body)
            except Exception as error:
                errors.append(error)
                return
            if status is None:
                return  # Lost acknowledgement.
            if not isinstance(payload, bytes):
                payload = json.dumps(payload).encode()
            self.send_response(status)
            for headers in extra:
                for name, value in headers.items():
                    self.send_header(name, value)
            if not any(name.lower() == "content-type" for headers in extra for name in headers):
                self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            try:
                self.wfile.write(payload)
            except (BrokenPipeError, ConnectionResetError):
                pass  # A status-only caller may close without reading.

        do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = handle_request

        def log_message(self, *args):
            pass

    errors = []
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        if tls:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(*tls)
            http.socket = context.wrap_socket(http.socket, server_side=True)
        thread = threading.Thread(target=http.serve_forever)
        thread.start()
        try:
            yield http.server_port
        finally:
            http.shutdown()
            thread.join()
            if errors:
                raise errors[0]


@contextmanager
def tenant(respond, *, tls=None, discord_application=None, log=None, trace=False,
           worker_binary=None, server_options=None):
    """Run the isolated worker built by mock_worker.py.

    Only plugins without HTTP access may pass another worker_binary.
    """
    if worker_binary is None:
        revision = (WORKER.parents[1] / "revision").read_text().strip()
        print("Mock transport worker built from", revision)
    worker_binary = worker_binary or WORKER
    with tempfile.TemporaryDirectory() as work, cutover.database() as (cid, port), service(respond, tls) as mock:
        tmp = Path(work)
        key = tmp / "key"
        env = dict(PATH=os.environ["PATH"], HOME=work)
        public = cutover.cmd(worker_binary, "credentials", "keygen", "--private-key-file", key,
                             env=env, cwd=tmp, text=True).strip()
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            listen = f"127.0.0.1:{sock.getsockname()[1]}"
        url = f"http://{listen}"
        env["DATABASE_URL"] = f"postgres://postgres:{cutover.PASSWORD}@127.0.0.1:{port}/postgres"
        server_env = dict(env, WORMATION_LISTEN=listen, WORMATION_CREDENTIALS_PUBLIC_KEY=public,
                          WORMATION_EDITOR_TRACE_DETAIL=str(trace).lower(),
                          WORMATION_PUBLIC_BASE_URL=url,
                          WORMATION_BOOTSTRAP_ADMIN_EMAIL=cutover.EMAIL,
                          WORMATION_BOOTSTRAP_ADMIN_PASSWORD=cutover.PASSWORD,
                          **(server_options or {}))
        worker_env = dict(env, WORMATION_CREDENTIALS_PRIVATE_KEY_FILE=str(key),
                          FIXTURE_HTTP_PORT=str(mock))
        if discord_application:
            from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
            from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
            signing_key = Ed25519PrivateKey.generate()
            server_env["WORMATION_DISCORD_INTERACTION_PUBLIC_KEY"] = signing_key.public_key().public_bytes(
                Encoding.Raw, PublicFormat.Raw).hex()
            worker_env["WORMATION_DISCORD_APPLICATION_ID"] = discord_application
            server_env["WORMATION_DISCORD_APPLICATION_ID"] = discord_application

            def interact(payload):
                import time
                timestamp = str(int(time.time()))
                body = json.dumps(payload).encode()
                signature = signing_key.sign(timestamp.encode() + body)
                request = urllib.request.Request(url + "/discord/interactions", body, {
                    "X-Signature-Ed25519": signature.hex(), "X-Signature-Timestamp": timestamp,
                    "Content-Type": "application/json"})
                with urllib.request.urlopen(request, timeout=5) as response:
                    return json.load(response)
        if tls:
            worker_env["FIXTURE_TLS_CERT"] = str(tls[0].resolve())
        token = ""

        def call(method, **request):
            args = [ROOT / "admin-ui/node_modules/.bin/buf", "curl", "--protocol", "grpcweb",
                    "--schema", ROOT / "proto"]
            body = json.dumps(request)
            if token:
                args.extend(["-H", "@-"])
                body = f"Authorization: Bearer {token}\nx-wormation-node-versions: 1\n\n{body}"
            result = subprocess.run([*args, "-d", "@-", f"{url}/wormation.v1.{method}"],
                                    text=True, input=body, capture_output=True, timeout=90)
            if result.returncode:
                raise RuntimeError(f"{method}: {result.stderr[:400]}")
            if method.endswith("WatchCredentialJob"):
                events = []
                rest = result.stdout.strip()
                while rest:
                    event, end = json.JSONDecoder().raw_decode(rest)
                    events.append(event)
                    rest = rest[end:].lstrip()
                return events
            return {} if method.endswith("WatchRun") else json.loads(result.stdout or "{}")

        def sql(statement):
            return cutover.cmd("docker", "exec", cid, "psql", "-U", "postgres",
                               "-v", "ON_ERROR_STOP=1", "-Atc", statement, text=True).strip()

        def wait(child):
            cutover.ready(lambda: urllib.request.urlopen(url + "/healthz", timeout=1).status == 200,
                          child)

        # Released Telegram and Discord fixtures wrap process() to capture
        # diagnostics themselves and accept only its three positional arguments.
        options = {} if log is None else {"log": log}
        with cutover.process(SERVER, server_env, tmp, **options) as server:
            wait(server)
        assert sql("SELECT EXISTS (SELECT FROM plugin_protocol_epoch)") == "t"
        with cutover.process(SERVER, server_env, tmp, **options) as server, cutover.process(worker_binary, worker_env, tmp, **options) as worker:
            wait(server)
            cutover.ready(lambda: sql("SELECT EXISTS (SELECT FROM worker_registrations WHERE NOT stopped)") == "t", worker)
            token = call("AuthService/Login", email=cutover.EMAIL, password=cutover.PASSWORD)["token"]
            call.url = url
            call.database = env["DATABASE_URL"]
            call.sql = sql
            if discord_application:
                call.interact = interact
            yield call


def install(call, bundle, repository=None):
    data = json.loads(bundle.read_bytes())
    if repository:
        def fetch(**target):
            job = call("PluginService/FetchPlugin", **target)["id"]
            def done():
                nonlocal result
                result = call("PluginService/GetPluginFetch", id=job)
                return result.get("ready") or result.get("error")
            result = {}
            cutover.ready(done)
            assert not result.get("error"), result.get("error")
            return job, result
        repo = json.loads(cutover.cmd("gh", "api", f"repos/{repository}"))
        assert repo["full_name"] == repository and "wormation-plugin" in repo["topics"]
        listing, results = fetch(github=dict(id=str(repo["id"]), name=repository))
        tag = "v" + data["manifest"]["version"]
        index = next(i for i, release in enumerate(results["releases"]) if release["tag"] == tag)
        job, result = fetch(preview=dict(listingId=listing, index=index))
        origin = result["preview"]["origin"]
        assert origin["repository"] == repository and origin["tag"] == tag
        assert origin["bundleDigest"] == hashlib.sha256(bundle.read_bytes()).hexdigest()
        assert bool(origin.get("signed")) == bool(data["manifest"].get("signature"))
        plugin = call("PluginService/InstallPlugin", previewId=job)["plugin"]
        assert plugin["origin"]["bundleDigest"] == origin["bundleDigest"]
    else:
        plugin = call("PluginService/UploadPlugin", manifestJson=json.dumps(data["manifest"]),
                      component=data.get("component", ""))["plugin"]
    assert not plugin.get("enabled")
    print(call.sql("SELECT package || '@' || version || ' manifest sha256:' || encode(manifest_hash, 'hex') FROM plugin_versions"))
    return plugin


def check_second_version(call, bundle, activation, flow_id):
    """Install a fixture-only next version; existing nodes must retain the first pin."""
    data = json.loads(bundle.read_bytes())
    manifest = data["manifest"]
    assert manifest["version"] == activation["version"]
    prefix, patch = manifest["version"].rsplit(".", 1)
    manifest["version"] = f"{prefix}.{int(patch) + 1}"
    manifest.pop("signature", None)
    before = call("FlowService/GetFlow", id=flow_id)["flow"]
    second = call("PluginService/UploadPlugin", manifestJson=json.dumps(manifest),
                  component=data["component"])["plugin"]
    types = [r["id"] for r in second.get("credentialRequests", [])]
    assert types or second["requestsCredential"] and activation["allowCredential"]
    assert not set(types).intersection(activation.get("approvedTypes", []))
    # Operation grants include the qualified kind. Never reuse an earlier
    # version's grant when enabling a second fixture installation.
    enabled = call("PluginService/SetPluginActivation", **dict(activation, version=second["version"],
                   installation=second["installation"], approvedTypes=types, operations=[]))["plugin"]
    assert not any(op.get("approved") for op in enabled.get("operations", []))
    after = call("FlowService/GetFlow", id=flow_id)["flow"]
    assert before["nodes"] == after["nodes"] and before["draftVersion"] == after["draftVersion"]
    assert all(n["type"] not in second["kinds"] for n in after["nodes"])


def native_resume(call, kind, config, items):
    """Resume a suspended native snapshot in a tenant without installed packages."""
    assert not call("PluginService/ListPlugins").get("plugins")
    result = resume_snapshot(call, kind, config, items)
    assert result["status"] == "succeeded"
    return json.loads(result["itemsJson"])


def resume_snapshot(call, kind, config, items, before_resume=None):
    """Run a pinned draft with an optional grant change after admission."""
    flow = call("FlowService/CreateFlow", name="Snapshot resumption")["flow"]
    start, = flow["nodes"]
    flow.update(nodes=[start, dict(id="step", type=kind, configJson=json.dumps(config))],
                edges=[{"from": start["id"], "to": "step"}])
    run_id = call("RunService/StartRun", flowId=flow["id"], draft=flow,
                  inputJson=json.dumps(items), breakpointNodeIds=["step"])["runId"]
    def paused():
        nonlocal state
        state = call("RunService/GetRun", runId=run_id)["state"]["run"]
        return "breakpoint" in state
    state = {}
    cutover.ready(paused)
    if before_resume:
        before_resume()
    call("RunService/ContinueRun", runId=run_id, pauseId=state["breakpoint"]["id"])
    call("RunService/WatchRun", runId=run_id)
    # A revoked grant can invalidate the snapshot before the step starts.
    run = call("RunService/GetRun", runId=run_id)["state"]["run"]
    if run["status"] != "succeeded":
        return run
    return call("RunService/GetNodeData", runId=run_id, nodeId="step", side="DATA_SIDE_OUTPUT")


def migration(call, accounts, config, activation, *, expected_note=None):
    """Exercise the same saved draft through editor RPCs and a scoped MCP token."""
    (native, old), (target, new) = accounts
    token = call("AuthService/IssueApiToken", name="Migration fixture",
                 scopes=["flows:read", "flows:write", "credentials:read", "runs:read"])["token"]

    def tool(name, args):
        body = dict(jsonrpc="2.0", id=1, method="tools/call",
                    params=dict(name=name, arguments=args))
        req = urllib.request.Request(call.url + "/mcp", json.dumps(body).encode(), {
            "Authorization": "Bearer " + token, "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"})
        with urllib.request.urlopen(req, timeout=15) as response:
            data = response.read().decode()
        if not data.startswith("{"):
            data = next(line[5:] for line in data.splitlines() if line.startswith("data:") and "result" in line)
        result = json.loads(data)
        assert "result" in result, result.get("error")
        return result["result"]["structuredContent"]

    def mcp(version, **options):
        return tool("review_plugin_replacement", dict(
            flow_id=flow_id, node_id="step", credential_id=new,
            draft_version=int(version), **options))

    def inventory(channel, draft_kind):
        cursor = ""
        found = {}
        while True:
            if channel == "editor":
                page = call("FlowService/ListNativeReferences", cursor=cursor)
                cursor = page.get("nextCursor", "")
            else:
                page = tool("list_native_references", {"cursor": cursor})
                cursor = page["next_cursor"]
            for row in page.get("references", []):
                if (row.get("objectId", row.get("object_id")) == flow_id
                        and row.get("nodeId", row.get("node_id")) == "step"
                        and row["source"] in ("draft", "published")):
                    found[row["source"]] = (row["kind"], row["status"], row.get("editable", False))
            if not cursor or len(found) == 2:
                break
        assert found["draft"] == (draft_kind, "blocked" if draft_kind == native else "artifact",
                                  draft_kind == native)
        assert found["published"] == (native, "blocked", False)

    flow = call("FlowService/CreateFlow", name="Replacement fixture")["flow"]
    flow_id = flow["id"]
    start, = flow["nodes"]
    flow.update(nodes=[start, dict(id="step", type=native, name="Keep this",
                                   configJson=json.dumps(dict(config, credential=old)))],
                edges=[{"from": start["id"], "to": "step"}])
    saved = call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])["flow"]
    original = saved["draftVersion"]

    def publish(version, previous):
        return call("VersionService/PublishFlow", flowId=flow_id, expectedDraftVersion=version,
                    expectedPublishedVersion=previous)["flow"]

    def read():
        return call("FlowService/GetFlow", id=flow_id)["flow"]

    def editor(version, credential=new, **options):
        return call("FlowService/ReviewPluginReplacement", flowId=flow_id, nodeId="step",
                    draftVersion=version, credentialId=credential, **options)

    publish(original, saved.get("publishedVersion", "0"))
    alternative = native in ("integration.sheets", "integration.gmail")
    assert editor(original, old if old != new and not alternative else "unexpected")["blockers"]
    preview = editor(original)
    remote = mcp(original)
    assert preview["target"] == target and preview["review"] == remote["review"]
    if expected_note:
        assert preview["notes"] == remote["notes"] and expected_note in preview["notes"][0]
    assert read()["draftVersion"] == original
    if activation.get("operations") and not (alternative and old != new):
        call("PluginService/SetPluginActivation", **dict(activation, operations=[]))
        assert editor(original)["blockers"] and mcp(original)["blockers"]
        assert read()["draftVersion"] == original
        call("PluginService/SetPluginActivation", **activation)
    withdrawn = dict(approvedTypes=[]) if new else dict(hosts=["other.example.org"])
    if activation.get("allowCredential"):
        withdrawn = dict(allowCredential=False)
    if alternative and old == new:
        withdrawn = dict(operations=[])
    call("PluginService/SetPluginActivation", **dict(activation, **withdrawn))
    try:
        editor(original, review=preview["review"])
    except RuntimeError as err:
        assert "blocked" in str(err), err
    else:
        raise AssertionError("accepted revoked credential grant")
    assert read()["draftVersion"] == original
    call("PluginService/SetPluginActivation", **activation)
    saved = call("FlowService/SaveFlow", flow=read(), expectedDraftVersion=original)["flow"]
    try:
        editor(original, review=preview["review"])
    except RuntimeError as err:
        assert "reload" in str(err), err
    else:
        raise AssertionError("accepted stale review")
    for apply in ("editor", "mcp"):
        version = read()["draftVersion"]
        inventory(apply, native)
        if apply == "editor":
            editor(version, review=editor(version)["review"])
        else:
            mcp(version, review=mcp(version)["review"])
        updated = read()
        inventory(apply, target)
        assert updated["publishedVersion"] == original and updated["edges"] == saved["edges"]
        step = next(n for n in updated["nodes"] if n["id"] == "step")
        assert step["type"] == target and step["name"] == "Keep this"
        assert json.loads(step["configJson"]) == dict(config, credential=new)
        publish(updated["draftVersion"], original)
        exported = call("VersionService/ExportBundle", flowIds=[flow_id])["bundleJson"]
        assert target in exported and (not new or new not in exported)
        portable = json.loads(exported)
        copy, = portable["flows"]
        copy["key"] = str(uuid.uuid4())
        imported, = call("VersionService/ImportBundle", bundleJson=json.dumps(portable))["flowIds"]
        rebound = call("FlowService/GetFlow", id=imported)["flow"]
        rebound_step = next(n for n in rebound["nodes"] if n["id"] == "step")
        assert rebound_step["type"] == target and json.loads(rebound_step["configJson"]).get("credential","") == new
        restored = call("VersionService/RestoreVersion", flowId=flow_id, version=original,
                        expectedDraftVersion=updated["draftVersion"])["flow"]
        assert restored["nodes"] == saved["nodes"]
        rollback = publish(restored["draftVersion"], updated["draftVersion"])
        original = rollback["publishedVersion"]
        print(apply, "replacement, publication, export and native rollback passed")


def run(call, kind, config, items, *, collect=False, approval=None):
    flow = call("FlowService/CreateFlow", name="Plugin parity")["flow"]
    start, = flow["nodes"]
    step = dict(id="step", type=kind, configJson=json.dumps(config))
    if collect:
        step["settings"] = {"onError": "ON_ERROR_ERROR_OUTPUT"}
    flow.update(nodes=[start, step], edges=[{"from": start["id"], "to": "step"}])
    if approval is not None:
        flow["nodes"].insert(1, dict(id="approval", type="core.approval",
            configJson=json.dumps(dict(approverEmail=cutover.EMAIL, prompt="Allow this write?", timeoutSeconds=60))))
        flow["edges"] = [{"from": start["id"], "to": "approval"},
                         {"from": "approval", "fromPort": "approved", "to": "step"}]
    run_id = call("RunService/StartRun", flowId=flow["id"], draft=flow,
                  inputJson=json.dumps(items))["runId"]
    if approval is not None:
        def pending():
            return call("RunService/ListApprovals", runId=run_id).get("approvals")
        cutover.ready(pending)
        review, = pending()
        call("RunService/DecideApproval", approvalId=review["id"],
             decision="APPROVAL_DECISION_APPROVE" if approval else "APPROVAL_DECISION_REJECT")
    call("RunService/WatchRun", runId=run_id)
    def data(port):
        result = call("RunService/GetNodeData", runId=run_id, nodeId="step",
                      side="DATA_SIDE_OUTPUT", sourceNodeId="step", sourcePort=port)
        if port:
            assert result["selected"]["port"] == port
        return result
    result = data("main" if collect else "")
    if collect:
        result["failures"] = json.loads(data("error")["itemsJson"])
    return result
