"""Build a test-only worker that routes authenticated HTTP calls to loopback.

Run from the core root. Only a disposable source tree and a separate Cargo
target are used. The production worker has no transport override.
"""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile


ROOT = Path.cwd()
TARGET = ROOT / "target/mock-worker"
MARKER = "        let response = client.execute(request).await;"
TRANSPORT = """        let endpoint = std::env::var("FIXTURE_HTTP_PORT").unwrap().parse::<u16>().unwrap();
        let target = request.url_mut();
        assert_eq!(target.scheme(), "https");
        let origin = target.origin().ascii_serialization();
        let cert = std::env::var_os("FIXTURE_TLS_CERT");
        let scheme = if cert.is_some() { "https" } else { "http" };
        let fixture = format!("{scheme}://127.0.0.1:{endpoint}{}", target.as_str().strip_prefix(&origin).unwrap());
        *target = fixture.parse().unwrap();
        request.headers_mut().insert("x-fixture-origin", origin.parse().unwrap());
        let _ = client;
        let mut builder = Client::builder();
        if let Some(cert) = cert {
            let pem = std::fs::read(cert).unwrap();
            builder = builder.tls_certs_only([reqwest::Certificate::from_pem(&pem).unwrap()]);
        }
        let response = builder
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build().unwrap().execute(request).await;"""


def build(working_tree=False):
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    TARGET.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=TARGET) as folder:
        work = Path(folder)
        archive = work / "source.tar"
        subprocess.run(["git", "archive", revision, "-o", archive], check=True)
        with tarfile.open(archive) as source:
            source.extractall(work, filter="data")
        if working_tree:
            # Include local host changes and new migrations in the disposable worker only.
            diff = subprocess.check_output(["git", "diff", "--binary", revision, "--",
                                            "Cargo.toml", "Cargo.lock", "crates", "proto"])
            for path in subprocess.check_output(
                    ["git", "ls-files", "--others", "--exclude-standard", "-z", "--", "crates/db/migrations/*.sql"]
            ).decode().split("\0"):
                if path:
                    patch = subprocess.run(["git", "diff", "--no-index", "--", "/dev/null", path],
                                           stdout=subprocess.PIPE)
                    if patch.returncode != 1:
                        raise RuntimeError(f"Could not include migration {path}")
                    diff += patch.stdout
            if diff:
                subprocess.run(["git", "apply", "--no-index", "-"], cwd=work, input=diff, check=True,
                               env=dict(os.environ, GIT_CEILING_DIRECTORIES=str(TARGET)))
                revision += "+local." + hashlib.sha256(diff).hexdigest()[:12]
        http = work / "crates/observability/src/http_client.rs"
        text = http.read_text()
        if text.count(MARKER) != 1:
            raise RuntimeError("Review the current HTTP transport before running fixtures")
        http.write_text(text.replace(MARKER, TRANSPORT))
        managed = work / "crates/worker/src/managed.rs"
        text = managed.read_text()
        marker = """    let mut r = request
        .timeout(std::time::Duration::from_secs(8))
        .send()"""
        if text.count(marker) != 1:
            raise RuntimeError("Review the managed secret provider transport")
        managed.write_text(text.replace(marker, """    let (client, request) = request
        .timeout(std::time::Duration::from_secs(8)).build_split();
    let mut r = wormation_observability::http_client::execute(&client, request.unwrap(), false)"""))
        oauth = work / "crates/credentials/src/oauth.rs"
        text = oauth.read_text()
        marker = "let mut response = request.send().await.map_err(Error::Transport)?;"
        if text.count(marker) != 1:
            raise RuntimeError("Review the OAuth exchange transport")
        oauth.write_text(text.replace(marker, """let mut request = request.build().map_err(Error::Transport)?;
        use reqwest::Client;
""" + TRANSPORT + """
        let mut response = response.map_err(Error::Transport)?;"""))
        # Secret injection and literal IP authorization happen before this
        # send. Route only the plugin credential test through the same fixture.
        jobs = work / "crates/worker/src/credential_jobs.rs"
        text = jobs.read_text()
        marker = "let status = client\n            .execute(request)\n            .await\n            .map_err(HttpOptions::plugin_error)?"
        if text.count(marker) != 1:
            raise RuntimeError("Review the plugin credential test transport")
        jobs.write_text(text.replace(marker, """let status = wormation_observability::http_client::execute(&client, request, true)
            .await
            .map_err(HttpOptions::plugin_error)?"""))
        subprocess.run(["cargo", "build", "--locked", "--quiet", "-p", "wormation-worker",
                        "--target-dir", TARGET], cwd=work, check=True,
                       env=dict(os.environ, CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0"))
        (TARGET / "revision").write_text(revision + "\n")
        (TARGET / "oauth-revision").write_text(revision + "\n")
        print("Fixture only:", TARGET / "debug/wormation-worker", revision)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--working-tree", action="store_true", help="include tracked changes in the Cargo manifests, crates and proto and new SQL migrations")
    build(parser.parse_args().working_tree)
