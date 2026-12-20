"""Verify the packed scoped guest on the isolated loopback worker."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

import integration as api


def main():
    root = Path("target/scoped")
    bundle = root / "scoped.wormation-plugin"
    manifest = Path("crates/plugin-host/fixtures/scoped/manifest.toml")
    component = root / "plugin.wasm"
    with tempfile.TemporaryDirectory(dir=root) as work:
        candidate = Path(work) / bundle.name
        pack = [api.SERVER, "plugin", "pack", "--component", component, "--output", candidate, "--manifest"]
        mismatch = Path(work) / "mismatch.toml"
        mismatch.write_text(manifest.read_text().replace(', "binary-upload-raw"', ''))
        rejected = subprocess.run([*pack, mismatch], capture_output=True, text=True)
        assert rejected.returncode and "execution policies" in rejected.stderr, rejected
        subprocess.run([*pack, manifest], check=True)
        candidate.replace(bundle)
    print("scoped component", hashlib.sha256(component.read_bytes()).hexdigest())
    requests = []
    media = "application/octet-stream"
    payload = b""
    reply = b"{}"

    def respond(method, path, headers, raw):
        if method == "GET":
            assert path == "/source"
            return 200, payload
        requests.append(path)
        assert method == "POST" and path == "/file"
        assert headers["x-fixture-origin"] == "https://scoped.example"
        assert int(headers["Content-Length"]) == len(raw) and "Transfer-Encoding" not in headers
        if mode == "form-data":
            prefix = "multipart/form-data; boundary="
            assert headers["Content-Type"].startswith(prefix)
            boundary = headers["Content-Type"][len(prefix):].encode()
            header = ('Content-Disposition: form-data; name="attachment"; filename="Résumé 例.bin"\r\n'
                      f'Content-Type: {media}\r\n\r\n').encode()
            assert raw == b"--" + boundary + b"\r\n" + header + payload + b"\r\n--" + boundary + b"--\r\n"
        else:
            assert headers["Content-Type"] == media and raw == payload
        return (None, None) if reply is None else (201, reply)

    with api.tenant(respond) as call:
        plugin = api.install(call, bundle)
        kind, = [name for name in plugin["kinds"] if ".test.upload@" in name]
        operations = [op for op in plugin["operations"] if op["kind"] == kind]
        assert sorted(op["operation"] for op in operations) == [
            "binary-upload", "binary-upload-form-data", "binary-upload-raw"]

        def activate(exclude=""):
            call("PluginService/SetPluginActivation", package=plugin["package"], version=plugin["version"],
                 installation=plugin["installation"], enabled=True, hosts=["scoped.example"],
                 operations=[dict(op, approved=True) for op in operations if op["operation"] != exclude])

        activate()
        flow = call("FlowService/CreateFlow", name="Upload formats")["flow"]
        start, = flow["nodes"]
        download = dict(url="https://example.com/source", responseFormat="binary")
        upload = dict(id="upload", type=kind)
        flow.update(nodes=[start, dict(id="file", type="core.http", configJson=json.dumps(download)), upload],
                    edges=[{"from": start["id"], "to": "file"}, {"from": "file", "to": "upload"}])

        def check(success, count):
            requests.clear()
            upload["configJson"] = json.dumps(dict(mode=mode))
            run = call("RunService/StartRun", flowId=flow["id"], draft=flow, inputJson="[{}]")["runId"]
            call("RunService/WatchRun", runId=run)
            result = call("RunService/GetNodeData", runId=run, nodeId="upload", side="DATA_SIDE_OUTPUT")
            assert result["status"] == ("succeeded" if success else "failed"), result
            assert len(requests) == count, requests
            if success:
                assert json.loads(result["itemsJson"]) == [{"status": 201}]
            print(mode, len(payload), result["status"], len(requests), "POST(s)", flush=True)
            return run

        for mode in ["form-data", "raw"]:
            for size in [0, 256, 5_000_000, 5_000_001]:
                payload = (bytes(range(256)) * (size // 256 + 1))[:size]
                check(size <= 5_000_000, int(size <= 5_000_000))
        payload = b"fixture"
        for mode in ["wrong-index", "wrong-origin", "header", "invalid"]:
            check(False, 0)
        mode = "raw"
        activate("binary-upload-raw")
        check(False, 0)
        activate()
        reply = b"x" * 65536
        run = check(True, 1)
        foreign = call("RunService/GetNodeData", runId=run, nodeId="file", side="DATA_SIDE_OUTPUT")
        requests.clear()
        result = api.run(call, kind, dict(mode=mode), json.loads(foreign["itemsJson"]))
        assert result["status"] == "failed" and not requests
        reply += b"x"
        check(False, 1)
        reply = None
        check(False, 1)
        mode, reply = "short-reply", b"four"
        check(False, 1)
        print("Upload framing, bounds, denied requests and single dispatch passed")


if __name__ == "__main__":
    main()
