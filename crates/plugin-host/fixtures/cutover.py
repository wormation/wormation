"""Rehearse plugin cutover and backup restoration in a disposable Postgres 18."""
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from contextlib import contextmanager


ROOT = Path.cwd()
SERVER = ROOT / "target/debug/wormation-server"
WORKER = ROOT / "target/debug/wormation-worker"
BUF = ROOT / "admin-ui/node_modules/.bin/buf"
EMAIL = "fixture@example.test"
PASSWORD = secrets.token_urlsafe(32)


def cmd(*args, **kwargs):
    return subprocess.check_output(args, timeout=120, **kwargs)


def ready(check, process=None):
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        if process and process.poll() is not None:
            raise RuntimeError("fixture process exited")
        try:
            if check():
                return
        except (OSError, subprocess.CalledProcessError):
            pass
        time.sleep(0.25)
    raise TimeoutError("fixture did not become ready")


@contextmanager
def process(binary, env, cwd, *, log=None):
    with subprocess.Popen([binary], env=env, cwd=cwd, stdout=log or subprocess.DEVNULL, stderr=log) as child:
        try:
            yield child
        finally:
            child.terminate()
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                child.kill()


@contextmanager
def database():
    env = dict(os.environ, POSTGRES_PASSWORD=PASSWORD)
    cid = cmd("docker", "run", "--rm", "-d", "-p", "127.0.0.1::5432",
              "-e", "POSTGRES_PASSWORD", "postgres:18", env=env, text=True).strip()
    try:
        port = cmd("docker", "port", cid, "5432/tcp", text=True).strip().split(":")[-1]
        ready(lambda: cmd("docker", "exec", cid, "pg_isready", "-h", "127.0.0.1", "-U", "postgres"))
        yield cid, port
    finally:
        cmd("docker", "rm", "-f", cid)


def rehearse(tmp, cid, port, template):
    def sql(statement, db="postgres"):
        return cmd("docker", "exec", cid, "psql", "-U", "postgres", "-d", db,
                   "-v", "ON_ERROR_STOP=1", "-Atc", statement, text=True).strip()

    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        listen = f"127.0.0.1:{sock.getsockname()[1]}"
    url = f"http://{listen}"
    env = dict(PATH=os.environ["PATH"], HOME=str(tmp), WORMATION_LISTEN=listen,
               WORMATION_BOOTSTRAP_ADMIN_EMAIL=EMAIL, WORMATION_BOOTSTRAP_ADMIN_PASSWORD=PASSWORD,
               DATABASE_URL=f"postgres://postgres:{PASSWORD}@127.0.0.1:{port}/postgres")
    token = ""

    def call(method, expect_error=False, **request):
        body = json.dumps(request)
        args = [BUF, "curl", "--protocol", "grpcweb", "--schema", ROOT / "proto"]
        if token:
            args.extend(["-H", "@-"])
            body = f"Authorization: Bearer {token}\nx-wormation-node-versions: 1\n\n{body}"
        result = subprocess.run([*args, "-d", "@-", f"{url}/wormation.v1.{method}"],
                                input=body, text=True, capture_output=True, timeout=90)
        if expect_error:
            assert result.returncode and "protocol" in result.stderr.lower(), result.stderr
            return
        if result.returncode:
            raise RuntimeError(f"{method}: {result.stderr[:400]}")
        return {} if method.endswith("WatchRun") else json.loads(result.stdout or "{}")

    @contextmanager
    def worker(db):
        with process(WORKER, env, tmp) as child:
            ready(lambda: sql("SELECT EXISTS (SELECT FROM worker_registrations "
                              "WHERE NOT stopped AND last_seen_at > now() - interval '30 seconds')",
                              db) == "t", child)
            yield

    def login(server):
        nonlocal token
        token = ""
        ready(lambda: urllib.request.urlopen(url + "/healthz", timeout=1).status == 200, server)
        token = call("AuthService/Login", email=EMAIL, password=PASSWORD)["token"]

    def install(bundle, blocked=False):
        data = json.loads(bundle.read_bytes())
        result = call("PluginService/UploadPlugin", expect_error=blocked,
                      manifestJson=json.dumps(data["manifest"]), component=data["component"])
        if blocked:
            return
        plugin = result["plugin"]
        assert not plugin.get("enabled")
        call("PluginService/SetPluginActivation", package=data["manifest"]["id"],
             version=data["manifest"]["version"], enabled=True)
        return plugin["kinds"][0]

    def execute(kind, clock=False):
        flow = call("FlowService/CreateFlow", name="cutover")["flow"]
        start, = flow["nodes"]
        flow.update(nodes=[start,
                           dict(id="step", type=kind, configJson="{}")],
                    edges=[{"from": start["id"], "to": "step"}])
        run = call("RunService/StartRun", flowId=flow["id"], draft=flow,
                   inputJson='{"name":"Ada"}')["runId"]
        call("RunService/WatchRun", runId=run)
        result = call("RunService/GetNodeData", runId=run, nodeId="step", side="DATA_SIDE_OUTPUT")
        assert result["status"] == "succeeded", result["status"]
        item, = json.loads(result["itemsJson"])
        assert isinstance(item.get("ms"), int) if clock else item["message"] == "Hello Ada"
        print("Executed", kind, flush=True)

    legacy = tmp / "hello.wormation-plugin"
    # Keep the local build distinct from the immutable released Hello bundle.
    manifest = tmp / "legacy.toml"
    manifest.write_text('id="legacy"\nversion="1.0.0"\nkinds=["example.hello-rust"]\n'
                        '[icons]\nhello="hello.svg"\n')
    (tmp / "hello.svg").write_bytes((template / "assets/hello.svg").read_bytes())
    cmd(SERVER, "plugin", "pack", "--manifest", manifest, "--component",
        template / "plugin.wasm", "--output", legacy, cwd=tmp)
    clock = template / "clock.wormation-plugin"
    cmd(SERVER, "migrate", "--schema-only", env=env, cwd=tmp)
    with process(SERVER, env, tmp) as server:
        login(server)
        install(clock, blocked=True)
        old = install(legacy)
    backup = cmd("docker", "exec", cid, "pg_dump", "-U", "postgres", "-Fc", "postgres")
    cmd(SERVER, "migrate", "--activate-plugin-protocol", env=env, cwd=tmp)
    with process(SERVER, env, tmp) as server:
        login(server)
        with worker("postgres"):
            new = install(clock)
            execute(old)
            execute(new, clock=True)
            for release in sys.argv[2:]:
                repo, tag = release.split("@")
                if repo not in ("plugin-hello-rust", "plugin-hello-javascript", "plugin-hello-python"):
                    raise ValueError("Expected a Hello template repository")
                subprocess.run([sys.executable, ROOT.parent / "plugin-release-action/check_release.py",
                                "wormation/" + repo, tag, "--wormation", ROOT, "--url", url],
                               env={**os.environ, "TEST_WORMATION_TOKEN": token}, check=True, timeout=360)
            other = call("TeamService/CreateTenant", name="Second", slug="second")["tenantId"]
            user = call("TeamService/SwitchTenant", tenantId=other)["user"]
            assert user["tenantId"] == other
            assert not call("PluginService/ListPlugins").get("plugins")
            assert install(clock) == new
            execute(new, clock=True)
            installed, = call("PluginService/ListPlugins")["plugins"]
            assert installed["kinds"] == [new]
            print("Second tenant required its own installation of the same pin")
    sql("CREATE DATABASE restored")
    cmd("docker", "exec", "-i", cid, "pg_restore", "-U", "postgres",
        "--exit-on-error", "-d", "restored", input=backup)
    assert sql("SELECT count(*) FROM plugin_protocol_epoch", "restored") == "0"
    env["DATABASE_URL"] = env["DATABASE_URL"].rsplit("/", 1)[0] + "/restored"
    with process(SERVER, env, tmp) as server:
        login(server)
        install(clock, blocked=True)
        with worker("restored"):
            execute(old)
    print("Pre-activation backup restored; legacy pin executable, 0.3 admission closed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work, database() as (container, pg_port):
        rehearse(Path(work), container, pg_port, Path(sys.argv[1]).resolve())
