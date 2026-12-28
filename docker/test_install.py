"""Fixture tests for scripts/install.sh with a fake Docker, curl and uname."""
import hashlib
import os
from pathlib import Path
import pty
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import unittest

import releases

SCRIPT = Path(__file__).resolve().parent.parent / "scripts/install.sh"
TAG = "v9.8.7"
SHELLS = [s for s in ("/bin/sh", shutil.which("dash")) if s]
SHELLS = list({os.path.realpath(s): s for s in SHELLS}.values())
PRIVATE, PUBLIC = "a1" * 32, "b2" * 32

# Every fake reads its behaviour from files in $FAKE and logs its arguments.
FAKE = r'''#!%s -I
import json, os, shutil, sys, time
from pathlib import Path
root = Path(os.environ["FAKE"])
args = sys.argv[1:]
name = Path(sys.argv[0]).name
with open(root / "calls", "a") as log:
    log.write(json.dumps([name, *args]) + "\n")
def flag(key, default=""):
    path = root / key
    return path.read_text() if path.exists() else default
if sys.stdin.read():
    sys.exit("the installer script leaked into a child process")

if name == "uname":
    print(flag("uname" + args[0], {"-s": "Linux", "-m": "x86_64", "-r": "6.8.0"}[args[0]]))
elif name == "sleep":
    pass
elif name == "curl":
    url = args[-1]
    if url.startswith("http://127.0.0.1:"):
        port = url.split(":")[2].strip("/")
        up = flag("up") == port
        sys.exit(0 if up or port in flag("busy").split() else 7)
    if url.endswith("/releases/latest"):
        print("https://github.com/wormation/wormation/releases/tag/" + flag("latest", "%s"), end="")
        sys.exit()
    asset = root / "assets" / url.rsplit("/", 1)[1]
    if flag("hang"):
        (root / "hanging").touch()
        time.sleep(3)
    if flag("offline"):
        sys.exit(6)
    if not asset.exists():
        sys.exit(22)
    shutil.copyfile(asset, args[args.index("-o") + 1])
elif args[:2] == ["context", "inspect"]:
    print(flag("endpoint", "unix:///var/run/docker.sock"))
elif args[0] == "version":
    if flag("daemon"):
        sys.exit(flag("daemon"))
    print(flag("server", "linux/amd64"))
elif args[0] == "ps":
    if "Names" in args[-1]:
        print(flag("foreign"), end="")
    elif flag("owner"):
        print(flag("owner"))
elif args[:2] == ["volume", "inspect"]:
    sys.exit(not flag("volume"))
elif args[:2] == ["network", "inspect"]:
    sys.exit(not flag("network"))
elif args[:2] == ["image", "inspect"]:
    sys.exit(0)
elif args[0] == "inspect":
    count = int(flag("inspected", "0")) + 1
    (root / "inspected").write_text(str(count))
    print("running", count if flag("crashloop") else 1)
elif args[0] == "run":
    print("%s\n%s")
elif args[0] == "compose":
    if "--help" in args:
        print("--wait" if flag("oldcompose") else "--wait-timeout")
    elif "config" in args:
        compose = Path(args[args.index("-f") + 1]).read_text().splitlines()
        print("\n".join(line.split("image:")[1].strip() for line in compose if "image:" in line))
    elif "pull" in args:
        if flag("nopull"):
            sys.exit("manifest unknown")
    elif "up" in args:
        env = dict(line.split("=", 1) for line in Path(args[args.index("--env-file") + 1]).read_text().splitlines()
                   if "=" in line and not line.startswith("#"))
        (root / "volume").write_text("yes")
        (root / "owner").write_text(args[args.index("--project-directory") + 1])
        if env["WORMATION_HTTP_PORT"] in flag("bindfail").split():
            sys.exit("Bind for 127.0.0.1 failed: port is already allocated")
        if flag("unhealthy"):
            sys.exit("server is unhealthy\nleak " + env["POSTGRES_PASSWORD"] + env["WORMATION_CREDENTIALS_PRIVATE_KEY"])
        (root / "up").write_text(env["WORMATION_HTTP_PORT"])
    elif "port" in args:
        print(flag("published", "127.0.0.1:" + flag("up")))
    elif "ps" in args and (flag("up") or "worker" in args):
        print("0123abc")
''' % (sys.executable, TAG, PUBLIC, PRIVATE)


class InstallTests(unittest.TestCase):
    shell = SHELLS[0]

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.work = Path(work.name).resolve()
        self.home = self.work / "home with spaces"
        self.fake = self.work / "fake"
        self.dir = self.home / ".wormation/quickstart"
        for path in (self.home, self.fake / "assets", self.work / "bin"):
            path.mkdir(parents=True)
        for name in ("docker", "curl", "uname", "sleep"):
            tool = self.work / "bin" / name
            tool.write_text(FAKE)
            tool.chmod(0o755)
        self.assets()
        self.env = {"PATH": f"{self.work}/bin:{os.environ['PATH']}", "HOME": str(self.home),
                    "FAKE": str(self.fake), "TERM": "xterm", "LANG": "en_US.UTF-8"}

    def assets(self, tag=TAG):
        source = (SCRIPT.parent.parent / releases.COMPOSE).read_text()
        text = releases.re.sub(r"(wormation-(?:server|worker|admin-ui)):v\S+", rf"\1:{tag}", source)
        releases.write_assets(self.fake / "assets", text)

    def set(self, **flags):
        for key, value in flags.items():
            if value is None:
                (self.fake / key).unlink(missing_ok=True)
            else:
                (self.fake / key).write_text(value)

    def install(self, *args, code=0, saved=False, **env):
        command = [self.shell, str(SCRIPT), *args] if saved else [self.shell, "-s", "--", *args]
        result = subprocess.run(command, input="" if saved else SCRIPT.read_text(), text=True,
                                capture_output=True, env={**self.env, **env}, timeout=60)
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, code, output)
        self.assertEqual("Ready" in result.stdout, code == 0, output)
        if code:
            self.assertEqual(result.stdout, "")
        # No secret in the output or in any command line.
        calls = self.calls()
        secrets = [PRIVATE]
        if (self.dir / ".env").exists():
            secrets.append(self.settings()["POSTGRES_PASSWORD"])
        for secret in secrets:
            self.assertNotIn(secret, output)
            self.assertNotIn(secret, calls)
        # Never leave a lock, staging files or a destructive command behind.
        if self.dir.parent.exists():
            self.assertEqual([p.name for p in self.dir.parent.iterdir()], ["quickstart"] if self.dir.exists() else [])
        for word in ('"down"', '"rm"', '"-v"', '"kill"', '"--volumes"', '"prune"'):
            self.assertNotIn(word, calls)
        return result

    def calls(self):
        path = self.fake / "calls"
        return path.read_text() if path.exists() else ""

    def settings(self):
        lines = (self.dir / ".env").read_text().splitlines()
        return dict(line.split("=", 1) for line in lines if not line.startswith("#"))

    def snapshot(self):
        return {p.name: p.read_bytes() for p in self.dir.iterdir() if p.is_file()}

    def test_first_run_and_repeat(self):
        result = self.install()
        self.assertIn(f"Verified Compose file for {TAG}", result.stderr)
        self.assertIn("http://127.0.0.1:8000\nOpen the link now and select Create administrator.", result.stdout)
        settings = self.settings()
        self.assertRegex(settings["POSTGRES_PASSWORD"], "^[0-9a-f]{64}$")
        for key, value in dict(COMPOSE_PROJECT_NAME="wormation-quickstart", WORMATION_HTTP_BIND="127.0.0.1",
                               WORMATION_HTTP_PORT="8000", WORMATION_ALLOW_FIRST_ADMIN_SETUP="true",
                               WORMATION_PUBLIC_BASE_URL="http://127.0.0.1:8000",
                               WORMATION_BOOTSTRAP_ADMIN_EMAIL="", WORMATION_BOOTSTRAP_ADMIN_PASSWORD="",
                               WORMATION_CREDENTIALS_PUBLIC_KEY=PUBLIC, WORMATION_CREDENTIALS_PRIVATE_KEY=PRIVATE,
                               WORMATION_OIDC_KEY_DIRECTORY="./oidc").items():
            self.assertEqual(settings[key], value)
        for name in (".env", "install.state", "compose.yaml"):
            self.assertEqual(stat.S_IMODE((self.dir / name).stat().st_mode), 0o600)
        self.assertEqual(stat.S_IMODE(self.dir.stat().st_mode), 0o700)
        self.assertEqual(list((self.dir / "oidc").iterdir()), [])
        before = self.snapshot()
        # A newer release must not change anything, nor may a rerun need GitHub.
        self.set(latest="v9.9.9", offline="yes")
        result = self.install("--version", TAG, "--port", "8000")
        self.assertIn("select Create administrator or sign in", result.stdout)
        self.assertEqual(self.snapshot(), before)
        # `docker compose down` removes containers but keeps the volume.
        self.set(up=None, owner=None)
        self.install()
        self.assertEqual(self.snapshot(), before)

    def test_saved_script_other_shells_and_help(self):
        for shell in SHELLS:
            subprocess.run([shell, "-n", str(SCRIPT)], check=True)
            result = subprocess.run([shell, str(SCRIPT), "--help"], env={"PATH": self.env["PATH"], "FAKE": str(self.fake)},
                                    text=True, capture_output=True, check=True)
            self.assertIn("--version vX.Y.Z", result.stdout)
        self.assertEqual(self.calls(), "")
        self.install("--port", "8123", saved=True)
        self.assertEqual(self.settings()["WORMATION_HTTP_PORT"], "8123")
        self.assertEqual(self.settings()["WORMATION_PUBLIC_BASE_URL"], "http://127.0.0.1:8123")

    def test_truncated_script_does_nothing(self):
        script = SCRIPT.read_text().rstrip("\n")
        for size in [*range(0, len(script), 997), *range(len(script) - 40, len(script))]:
            subprocess.run([self.shell], input=script[:size], text=True, capture_output=True, env=self.env)
            self.assertEqual(self.calls(), "", f"after {size} bytes")
            self.assertEqual(list(self.home.iterdir()), [])

    def test_invalid_options_write_nothing(self):
        for args in (["--port"], ["--port", "80"], ["--port", "65536"], ["--port", "08000"], ["--port", "8000x"],
                     ["--port", "8001", "--port", "8002"], ["--version", "latest"], ["--version", "1.2.3"],
                     ["--version", "v1.2.3-rc1"], ["--version", "v1.2.3\nv1.2.3"], ["--version", "v1.2.3/.."],
                     ["--version", TAG, "--version", TAG], ["--version", "v0.63.0"], ["--force"], ["extra"]):
            with self.subTest(args=args):
                self.install(*args, code=1)
        self.assertEqual(self.calls(), "")
        self.assertEqual(list(self.home.iterdir()), [])

    def test_unsupported_hosts(self):
        wsl = "5.15.167.4-microsoft-standard-WSL2"
        cases = [({"uname-s": "MINGW64_NT-10.0"}, "wsl --install"), ({"uname-r": "4.4.0-22621-Microsoft"}, "--set-version"),
                 ({"uname-s": "FreeBSD"}, "not supported"), ({"uname-m": "riscv64"}, "not supported"),
                 ({"uname-r": wsl, "uname-m": "aarch64"}, "Windows on ARM"), ({"server": "windows/amd64"}, "Linux containers"),
                 ({"server": "linux/arm"}, "not supported"), ({"endpoint": "ssh://host"}, "another computer"),
                 ({"endpoint": "tcp://10.0.0.1:2375"}, "another computer"), ({"oldcompose": "yes"}, "too old"),
                 ({"daemon": "Cannot connect"}, "systemctl start docker"), ({"daemon": "permission denied"}, "docker group"),
                 ({"daemon": "Cannot connect", "uname-s": "Darwin"}, "Start Docker Desktop"),
                 ({"daemon": "Cannot connect", "uname-r": wsl}, "WSL integration")]
        for flags, message in cases:
            with self.subTest(flags=flags):
                self.set(**flags)
                result = self.install(code=1)
                self.assertIn(message, result.stderr)
                self.assertIn("step 1/4", result.stderr)
                self.set(**dict.fromkeys(flags))
        self.assertEqual(list(self.home.iterdir()), [])
        self.set(**{"uname-r": wsl})
        self.assertIn("Windows browser", self.install().stdout)

    def test_missing_docker_and_tools(self):
        tools = self.work / "few"
        tools.mkdir()
        for name in ("sh", "awk", "sed", "grep", "find", "rm", "cat"):
            (tools / name).symlink_to(shutil.which(name))
        (tools / "uname").symlink_to(self.work / "bin/uname")
        self.assertIn("Docker is not installed", self.install(code=1, PATH=str(tools)).stderr)
        (tools / "docker").symlink_to(self.work / "bin/docker")
        error = self.install(code=1, PATH=str(tools)).stderr
        self.assertRegex(error, "missing: curl openssl .*sha256sum")

    def test_inherited_settings(self):
        for name in ("POSTGRES_PASSWORD", "WORMATION_HTTP_BIND", "COMPOSE_FILE", "COMPOSE_PROJECT_NAME"):
            self.assertIn(f"unset {name}\n", self.install(code=1, **{name: "x\ny"}).stderr)
        self.assertIn("DOCKER_DEFAULT_PLATFORM", self.install(code=1, DOCKER_DEFAULT_PLATFORM="linux/arm64").stderr)
        self.install(DOCKER_DEFAULT_PLATFORM="linux/amd64")

    def test_release_selection_and_verification(self):
        asset, checksum = (self.fake / "assets" / name for name in releases.ASSETS)
        good, line = asset.read_bytes(), checksum.read_text()
        bad = [(good + b"#", line, "does not match"), (good, "", "not valid"), (good, line * 2, "not valid"),
               (good, line.replace("  ", " "), "not valid"), (good, line.replace("compose", "other"), "not valid")]
        for text in (good.replace(b"wormation-worker:" + TAG.encode(), b"wormation-worker:v1.0.0"),
                     good.replace(b"image: postgres:18", b"image: evil:18")):
            bad.append((text, f"{hashlib.sha256(text).hexdigest()}  {asset.name}\n", "does not use the images"))
        for data, text, message in bad:
            with self.subTest(message=message):
                asset.write_bytes(data)
                checksum.write_text(text)
                self.assertIn(message, self.install(code=1).stderr)
        checksum.unlink()
        self.assertIn("has no file compose.production.yml.sha256", self.install(code=1).stderr)
        self.assets()
        for latest, message in (("v0.63.0", "does not support"), ("nightly", "did not report")):
            self.set(latest=latest)
            self.assertIn(message, self.install(code=1).stderr)
        self.set(offline="yes")
        self.assertIn("connection to github.com", self.install("--version", TAG, code=1).stderr)
        self.set(offline=None, nopull="yes")
        self.assertIn("manifest unknown", self.install("--version", TAG, code=1).stderr)
        self.assertEqual(list(self.home.iterdir()), [])
        self.assertNotIn('"up", "-d"', self.calls())
        # The pin wins over Latest. No branch or other tag is ever requested.
        self.set(nopull=None)
        self.calls() and (self.fake / "calls").unlink()
        self.install("--version", TAG)
        self.assertNotIn("releases/latest", self.calls())
        self.assertIn(f"/releases/download/{TAG}/", self.calls())

    def test_port_conflicts(self):
        self.set(busy="8000")
        error = self.install(code=1).stderr
        self.assertIn("Port 8000 is in use", error)
        self.assertIn("--port 8001", error)
        self.assertFalse(self.dir.exists())
        # Docker notices a conflict that the first check cannot see.
        self.set(busy=None, bindfail="8000")
        error = self.install(code=1).stderr
        self.assertIn("settings and data remain", error)
        settings = self.settings()
        self.install("--port", "8001")
        self.assertEqual(self.settings(), {**settings, "WORMATION_HTTP_PORT": "8001",
                                           "WORMATION_PUBLIC_BASE_URL": "http://127.0.0.1:8001"})
        self.assertIn("already uses port 8001", self.install("--port", "8002", code=1).stderr)

    def test_port_retry_preserves_custom_origin(self):
        self.set(bindfail="8123")
        self.install("--port", "8123", code=1)
        env = self.dir / ".env"
        origin = "https://ui.example.org:8123"
        env.write_text(env.read_text().replace("http://127.0.0.1:8123", origin))
        self.install("--port", "8124")
        self.assertEqual(self.settings()["WORMATION_PUBLIC_BASE_URL"], origin)
        before = self.snapshot()
        self.install()
        self.assertEqual(self.snapshot(), before)

    def test_rerun_preserves_older_settings_without_origin(self):
        self.install()
        env = self.dir / ".env"
        env.write_text("".join(line for line in env.read_text().splitlines(keepends=True)
                               if not line.startswith("WORMATION_PUBLIC_BASE_URL=")))
        before = self.snapshot()
        self.install()
        self.assertEqual(self.snapshot(), before)

    def test_failed_start_resumes_with_the_same_settings(self):
        self.set(unhealthy="yes")
        result = self.install(code=1)
        self.assertIn("server is unhealthy", result.stderr)
        self.assertNotIn("leak", result.stderr)
        self.assertIn("docker compose logs", result.stderr)
        settings = self.settings()
        self.set(unhealthy=None, crashloop="yes")
        self.assertIn("keeps restarting", self.install(code=1).stderr)
        self.set(crashloop=None, published="0.0.0.0:8000")
        self.assertIn("is not published on 127.0.0.1", self.install(code=1).stderr)
        self.set(published=None)
        self.install()
        self.assertEqual(self.settings(), settings)

    def test_foreign_state(self):
        for flags, message in (({"foreign": "other-1\n"}, "Containers of another"), ({"volume": "yes"}, "settings are missing"),
                               ({"network": "yes"}, "network")):
            self.set(**flags)
            self.assertIn(message, self.install(code=1).stderr)
            self.set(**dict.fromkeys(flags))
        self.dir.mkdir(parents=True)
        (self.dir / "notes").write_text("mine")
        self.dir.parent.chmod(0o700)
        self.dir.chmod(0o700)
        self.assertIn("install.state is missing", self.install(code=1).stderr)
        self.assertEqual((self.dir / "notes").read_text(), "mine")
        shutil.rmtree(self.dir.parent)
        target = self.work / "elsewhere"
        target.mkdir()
        self.dir.parent.symlink_to(target)
        self.assertIn("not a private folder", self.install(code=1).stderr)
        self.assertEqual(list(target.iterdir()), [])
        self.dir.parent.unlink()
        self.dir.parent.mkdir()
        self.dir.parent.chmod(0o777)
        self.assertIn("not a private folder", self.install(code=1).stderr)

    def test_changed_installation(self):
        self.install()
        original = self.snapshot()
        env = original[".env"].decode()
        edits = [("compose.yaml", original["compose.yaml"] + b"#", "compose.yaml was changed"),
                 (".env", env.replace(PRIVATE, "").encode(), "were changed or are missing"),
                 (".env", (env + "COMPOSE_FILE=other.yaml\n").encode(), "were changed"),
                 (".env", env.replace("BIND=127.0.0.1", "BIND=0.0.0.0").encode(), "were changed"),
                 (".env", env.replace("PORT=8000", "PORT=9000").encode(), "Set it back to 8000"),
                 ("install.state", b"phase=ready\n", "damaged"),
                 ("compose.override.yaml", b"services: {}", "changes this installation")]
        for name, data, message in edits:
            with self.subTest(message=message):
                (self.dir / name).write_bytes(data)
                (self.dir / name).chmod(0o600)
                self.assertIn(message, self.install(code=1).stderr)
                (self.dir / name).unlink()
                if name in original:
                    (self.dir / name).write_bytes(original[name])
                    (self.dir / name).chmod(0o600)
        self.assertIn("does not change versions", self.install("--version", "v9.9.9", code=1).stderr)
        self.set(owner=str(self.work))
        self.assertIn("Containers of another", self.install(code=1).stderr)
        self.set(owner=None, volume=None)
        self.assertIn("volume wormation-quickstart_pgdata is missing", self.install(code=1).stderr)
        self.set(volume="yes")
        # Closing first setup is a documented edit and survives a rerun.
        closed = env.replace("SETUP=true", "SETUP=false").encode()
        (self.dir / ".env").write_bytes(closed)
        self.install()
        self.assertEqual(self.snapshot(), {**original, ".env": closed})

    def test_concurrent_and_interrupted_runs(self):
        self.set(hang="yes")
        first = subprocess.Popen([self.shell, str(SCRIPT)], env=self.env, text=True,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        for _ in range(200):
            if (self.fake / "hanging").exists():
                break
            time.sleep(0.05)
        second = subprocess.run([self.shell, str(SCRIPT)], env=self.env, text=True, capture_output=True)
        self.assertEqual(second.returncode, 1)
        self.assertIn("Another installer is running", second.stderr)
        self.assertTrue((self.dir.parent / "quickstart.lock").exists())
        first.send_signal(signal.SIGTERM)
        out, error = first.communicate(timeout=30)
        self.assertEqual((first.returncode, out), (130, ""), error)
        self.assertIn("Interrupted in step 2/4", error)
        self.assertEqual(list(self.home.iterdir()), [])
        self.set(hang=None)
        self.install()

    def test_terminal_output(self):
        plain = self.install()
        self.assertTrue((plain.stdout + plain.stderr).isascii())
        self.assertNotIn("\x1b", plain.stdout + plain.stderr)
        for env, styled, unicode in ((dict(), True, True), (dict(NO_COLOR="1"), False, True),
                                     (dict(TERM="dumb"), False, False), (dict(LANG="C"), True, False)):
            with self.subTest(env=env):
                parent, child = pty.openpty()
                result = subprocess.Popen([self.shell, str(SCRIPT)], env={**self.env, **env}, stdin=subprocess.DEVNULL,
                                          stdout=subprocess.PIPE, stderr=child)
                os.close(child)
                shown = b""
                while True:
                    try:
                        data = os.read(parent, 4096)
                    except OSError:
                        break
                    if not data:
                        break
                    shown += data
                os.close(parent)
                out = result.communicate()[0].decode()
                shown = shown.decode()
                self.assertEqual(result.returncode, 0)
                # stdout is a pipe here, so the summary stays plain.
                self.assertTrue(out.isascii() and "\x1b" not in out)
                self.assertEqual("\x1b[" in shown, styled)
                self.assertEqual("✓" in shown, unicode)
                text = releases.re.sub("\x1b\\[[0-9]+m", "", shown)
                self.assertNotIn("\x1b", text)
                self.assertLessEqual(max(map(len, text.splitlines())), 80)


# The same tests with dash where /bin/sh is another shell.
for number, other in enumerate(SHELLS[1:]):
    globals()[f"InstallTests{number}"] = type(f"InstallTests{number}", (InstallTests,), {"shell": other})


if __name__ == "__main__":
    unittest.main()
