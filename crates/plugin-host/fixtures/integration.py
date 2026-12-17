"""Disposable tenant API and local provider for integration plugin parity tests."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import urllib.request

import cutover


ROOT = Path(__file__).resolve().parents[3]
SERVER = ROOT / "target/debug/wormation-server"
WORKER = ROOT / "target/mock-worker/debug/wormation-worker"


@contextmanager
def service(respond):
    class Handler(BaseHTTPRequestHandler):
        def handle_request(self):
            body = self.rfile.read(int(self.headers.get("content-length", 0)))
            try:
                status, payload = respond(self.command, self.path, self.headers, body)
            except Exception as error:
                errors.append(error)
                return
            if status is None:
                return  # Lost acknowledgement.
            if not isinstance(payload, bytes):
                payload = json.dumps(payload).encode()
            self.send_response(status)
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
def tenant(respond):
    """Run only the isolated worker built by mock_worker.py, never the default worker."""
    revision = (WORKER.parents[1] / "revision").read_text().strip()
    print("Mock transport worker built from", revision)
    with tempfile.TemporaryDirectory() as work, cutover.database() as (cid, port), service(respond) as mock:
        tmp = Path(work)
        key = tmp / "key"
        env = dict(PATH=os.environ["PATH"], HOME=work)
        public = cutover.cmd(WORKER, "credentials", "keygen", "--private-key-file", key,
                             env=env, cwd=tmp, text=True).strip()
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            listen = f"127.0.0.1:{sock.getsockname()[1]}"
        url = f"http://{listen}"
        env["DATABASE_URL"] = f"postgres://postgres:{cutover.PASSWORD}@127.0.0.1:{port}/postgres"
        server_env = dict(env, WORMATION_LISTEN=listen, WORMATION_CREDENTIALS_PUBLIC_KEY=public,
                          WORMATION_BOOTSTRAP_ADMIN_EMAIL=cutover.EMAIL,
                          WORMATION_BOOTSTRAP_ADMIN_PASSWORD=cutover.PASSWORD)
        worker_env = dict(env, WORMATION_CREDENTIALS_PRIVATE_KEY_FILE=str(key),
                          FIXTURE_HTTP_PORT=str(mock))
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
            return {} if method.endswith("WatchRun") else json.loads(result.stdout or "{}")

        def sql(statement):
            return cutover.cmd("docker", "exec", cid, "psql", "-U", "postgres",
                               "-v", "ON_ERROR_STOP=1", "-Atc", statement, text=True).strip()

        def wait(child):
            cutover.ready(lambda: urllib.request.urlopen(url + "/healthz", timeout=1).status == 200,
                          child)

        with cutover.process(SERVER, server_env, tmp) as server:
            wait(server)
        sql("SELECT activate_node_behavior_versions()")
        sql("SELECT activate_plugin_protocol_v3()")
        with cutover.process(SERVER, server_env, tmp) as server, cutover.process(WORKER, worker_env, tmp) as worker:
            wait(server)
            cutover.ready(lambda: sql("SELECT EXISTS (SELECT FROM worker_registrations WHERE NOT stopped)") == "t", worker)
            token = call("AuthService/Login", email=cutover.EMAIL, password=cutover.PASSWORD)["token"]
            yield call


def install(call, bundle):
    data = json.loads(bundle.read_bytes())
    plugin = call("PluginService/UploadPlugin", manifestJson=json.dumps(data["manifest"]),
                  component=data["component"])["plugin"]
    assert not plugin.get("enabled")
    return plugin


def run(call, kind, config, items, *, collect=False):
    flow = call("FlowService/CreateFlow", name="Plugin parity")["flow"]
    start, = flow["nodes"]
    step = dict(id="step", type=kind, configJson=json.dumps(config))
    if collect:
        step["settings"] = {"onError": "ON_ERROR_ERROR_OUTPUT"}
    flow.update(nodes=[start, step], edges=[{"from": start["id"], "to": "step"}])
    run_id = call("RunService/StartRun", flowId=flow["id"], draft=flow,
                  inputJson=json.dumps(items))["runId"]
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
