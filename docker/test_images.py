import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import ci_images as ci
import local_images as local
import images as i


TAG = "v1.2.3"
SHA = "a" * 40
REF = "registry:5000/server:" + TAG
DIGESTS = {arch: i.sha(arch.encode()) for arch in i.ARCHES}
EXPECTED = {arch: dict(manifest=digest, config=i.sha(digest.encode())) for arch, digest in DIGESTS.items()}


def index(arches):
    return {"mediaType": "application/vnd.oci.image.index.v1+json",
            "manifests": [dict(platform=dict(os="linux", architecture=a), digest=DIGESTS[a]) for a in arches]}


class ImageTests(unittest.TestCase):
    def test_anonymous_pulls_keep_only_endpoint_and_buildx_location(self):
        with (tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, DOCKER_CONTEXT="desktop",
                DOCKER_AUTH_CONFIG="private"), patch.object(i, "run", side_effect=[
                    "unix:///desktop.sock", "/plugins/docker-buildx"])):
            i.anonymous(Path(tmp))
            self.assertNotIn("DOCKER_CONTEXT", os.environ)
            self.assertNotIn("DOCKER_AUTH_CONFIG", os.environ)
            self.assertEqual(os.environ["DOCKER_HOST"], "unix:///desktop.sock")
            config = json.loads(Path(os.environ["DOCKER_CONFIG"], "config.json").read_text())
            self.assertEqual(config, {"cliPluginsExtraDirs": ["/plugins"], "auths": {"ghcr.io": {}}})

    def test_runnable_platforms(self):
        data = index(i.ARCHES)
        data["manifests"].append({"annotations": {"vnd.docker.reference.type": "attestation-manifest"}})
        self.assertEqual(i.indexes(data), DIGESTS)
        for arches in ([], ["amd64"], ["amd64", "arm64", "amd64"]):
            with self.assertRaises(ValueError):
                i.indexes(index(arches))
        data["manifests"][0]["platform"]["os"] = "windows"
        with self.assertRaises(ValueError):
            i.indexes(data)

    def test_wrong_cpu_or_commit(self):
        config = dict(os="linux", architecture="arm64", config={"Labels": {
            "org.opencontainers.image.revision": SHA, "org.opencontainers.image.licenses": "MIT",
            "org.opencontainers.image.version": TAG}})
        with patch.dict(os.environ, IMAGE_SOURCE=""):
            i.check_config(config, "arm64", TAG, SHA)
            for arch, commit in (("amd64", SHA), ("arm64", "other")):
                with self.assertRaises(ValueError):
                    i.check_config(config, arch, TAG, commit)

    def test_swapped_or_inaccessible_manifest_blocks_publication(self):
        with (patch.object(i, "digest", return_value="index"),
              patch.object(i, "inspect", side_effect=[index(i.ARCHES), {"config": {"digest": "wrong"}}])):
            with self.assertRaisesRegex(ValueError, "expected"):
                i.verify(REF, SHA, EXPECTED)
        with patch.object(i, "digest", side_effect=RuntimeError("unauthorized")):
            with self.assertRaisesRegex(RuntimeError, "unauthorized"):
                i.verify(REF, SHA)

    def test_partial_retry_never_overwrites_or_ignores_conflicts(self):
        with (patch.object(i, "remote", return_value={TAG: SHA}) as refs,
              patch.object(i, "digest", return_value="existing"),
              patch.object(i, "run") as command, patch.object(i, "verify") as verify):
            i.merge(REF, SHA, EXPECTED)
            verify.assert_called_once_with(REF, SHA, EXPECTED)
            verify.side_effect = ValueError("conflict")
            with self.assertRaisesRegex(ValueError, "conflict"):
                i.merge(REF, SHA, EXPECTED)
            refs.return_value = {TAG: "moved"}
            with self.assertRaisesRegex(ValueError, "moved"):
                i.merge(REF, SHA, EXPECTED)
            command.assert_not_called()

    def test_partial_conflict_blocks_other_merges(self):
        with (patch.object(i, "digest", side_effect=[None, "existing"]),
              patch.object(i, "inspect", return_value=index(i.ARCHES))):
            with self.assertRaisesRegex(ValueError, "Conflicting .*worker"):
                i.check_partial("test", TAG, "amd64", {"server": EXPECTED["amd64"], "worker": EXPECTED["arm64"]})

    def test_mixed_records(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            for arch in i.ARCHES:
                data = dict(prefix="test", tag=TAG, arch=arch, commit=SHA,
                            images={s: EXPECTED[arch] for s in i.SERVICES})
                path = directory / f"{arch}.json"
                path.write_text(json.dumps(data))
            self.assertEqual(i.records(directory, "test", TAG, SHA)["server"], EXPECTED)
            path.write_text(json.dumps({**data, "commit": "other"}))
            with self.assertRaisesRegex(ValueError, "identity"):
                i.records(directory, "test", TAG, SHA)

    def test_no_upload_without_verified_input(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(i, "run") as run:
            with self.assertRaisesRegex(ValueError, "Missing verification"):
                i.process(Path(tmp), "test", TAG, SHA, "amd64", True)
            run.assert_not_called()

    def test_local_build_defaults_to_daemon_cpu(self):
        with patch.object(local, "run", return_value="aarch64"):
            self.assertEqual(local.architectures("native"), ["arm64"])
            self.assertEqual(local.architectures("all"), ["arm64", "amd64"])

    def test_upgrade_uses_only_an_earlier_amd64_release(self):
        with patch.dict(os.environ, CHECK_UPGRADE_FROM="v1.1.0"), patch.object(local, "command") as pull:
            with self.assertRaisesRegex(ValueError, "amd64"):
                local.upgrade_from(TAG, ["arm64"])
            for previous in [TAG, "v1.10.0", "latest", "../image"]:
                with patch.dict(os.environ, CHECK_UPGRADE_FROM=previous), self.assertRaisesRegex(ValueError, "earlier"):
                    local.upgrade_from(TAG, ["amd64"])
            pull.assert_not_called()
            local.upgrade_from(TAG, ["amd64"])
            self.assertEqual(pull.call_count, 3)
            for service in i.SERVICES:
                pull.assert_any_call("docker", "pull", "--platform=linux/amd64",
                                     f"ghcr.io/wormation/wormation-{service}:v1.1.0")

    def test_wrong_checkout_or_dirty_tag_cannot_release(self):
        for responses in ([SHA, "wrong"], [SHA, SHA, "modified"]):
            with patch.object(local, "run", side_effect=responses), self.assertRaises(ValueError):
                local.release_commit(TAG)
        with self.assertRaises(ValueError):
            local.release_commit("../other-tag")

    def test_local_verify_failure_never_marks_ready(self):
        with (tempfile.TemporaryDirectory() as work, patch.object(local, "command"),
              patch.object(local, "check_tools"), patch.object(local.subprocess, "run") as cleanup,
              patch.object(local, "verify_arch", side_effect=ValueError("test failed")),
              patch.object(i, "merge") as merge):
            with self.assertRaisesRegex(ValueError, "test failed"):
                local.build(Path(work), TAG, SHA, i.ARCHES, True)
            self.assertFalse(Path(work, "verified.json").exists())
            merge.assert_not_called()
            self.assertEqual(cleanup.call_args.args[0][:3], ["docker", "image", "rm"])

    def test_missing_or_changed_artifact_stops_before_registry_access(self):
        with tempfile.TemporaryDirectory() as work, patch.object(local.releases, "remote") as remote:
            root = Path(work)
            with self.assertRaises(FileNotFoundError):
                ci.collect(root, TAG, SHA)
            for arch in i.ARCHES:
                directory = root / arch
                directory.mkdir()
                for service in i.SERVICES:
                    (directory / f"{service}.tar").write_bytes(b"fixture")
                data = dict(prefix=local.PREFIX, tag=TAG, arch=arch, commit=SHA,
                            images={s: EXPECTED[arch] for s in i.SERVICES})
                for path in [root, directory]:
                    (path / f"{arch}.json").write_text(json.dumps(data))
                (directory / "verified.json").write_text(json.dumps({arch: local.fingerprint(directory)}))
            ready = {a: local.fingerprint(root / a) for a in i.ARCHES}
            (root / "verified.json").write_text(json.dumps(ready))
            self.assertEqual(local.prepared(root, TAG, SHA)["server"], EXPECTED)
            with patch.object(i, "archive", return_value=EXPECTED["amd64"]):
                with self.assertRaisesRegex(ValueError, "Unexpected .*arm64"):
                    ci.collect(root, TAG, SHA)
            (root / "arm64/worker.tar").write_bytes(b"substitution")
            with self.assertRaisesRegex(ValueError, "archive changed"):
                local.prepared(root, TAG, SHA)
            with self.assertRaisesRegex(ValueError, "Changed arm64 archive"):
                ci.collect(root, TAG, SHA)
            remote.assert_not_called()

    def test_release_blockers_stop_before_first_upload(self):
        row = dict(tag=TAG, multi_arch=True, yanked=False, template="compose")
        with (patch.object(ci, "collect"), patch.object(local.releases, "require_tag_workflow"),
              patch.object(local.releases, "remote", return_value={TAG: SHA}) as refs,
              patch.object(local.releases, "history", return_value=[row]),
              patch.object(local.releases, "releases", return_value={}) as releases,
              patch.object(local.releases, "pin"), patch.object(local.releases, "guidance", return_value=("", True)),
              patch.object(i, "process") as upload, patch.object(i, "check_partial") as check):
            with self.assertRaisesRegex(ValueError, "migrations"):
                ci.publish(Path("."), TAG, SHA)
            releases.return_value = {TAG: {"draft": True}}
            with self.assertRaisesRegex(ValueError, "already exists"):
                ci.publish(Path("."), TAG, SHA)
            refs.return_value = {TAG: "moved"}
            with self.assertRaisesRegex(ValueError, "moved"):
                ci.publish(Path("."), TAG, SHA)
            check.assert_not_called()
            upload.assert_not_called()

    def test_prepared_tag_skips_builder_and_publication(self):
        with (tempfile.TemporaryDirectory() as tmp, patch.object(local, "ROOT", Path(tmp)),
              patch.object(local, "release_commit", return_value=SHA), patch.object(local, "prepared") as checked,
              patch.object(local, "build") as build, patch.object(ci, "publish") as publish,
              patch.dict(os.environ), patch("sys.argv", ["local_images", "prepare", TAG])):
            directory = Path(tmp, f"{TAG}-{SHA}")
            directory.mkdir()
            local.main()
            checked.assert_called_once_with(directory, TAG, SHA)
            build.assert_not_called()
            publish.assert_not_called()

    def test_hosted_build_requires_native_engine_and_matching_revision(self):
        with (patch.object(local, "architectures", return_value=["arm64"]),
              patch.object(local, "release_commit", return_value="other"),
              patch.object(local, "build") as build):
            with self.assertRaisesRegex(ValueError, "native amd64"):
                ci.build(Path("."), "amd64", TAG, SHA, False)
            with self.assertRaisesRegex(ValueError, "checkout"):
                ci.build(Path("."), "arm64", TAG, SHA, False)
            build.assert_not_called()

    def test_local_and_manual_commands_cannot_publish(self):
        with (patch.dict(os.environ, GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REF="refs/heads/main",
                         GITHUB_SHA=SHA), patch.object(ci, "collect") as collect,
              patch("sys.argv", ["ci_images", "publish"])):
            with self.assertRaisesRegex(ValueError, "GitHub-hosted"):
                ci.main()
            collect.assert_not_called()
        with patch("sys.argv", ["local_images", "publish", TAG]), patch("sys.stderr"), self.assertRaises(SystemExit):
            local.main()
