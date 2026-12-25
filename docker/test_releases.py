import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import releases as r


class ReleaseTests(unittest.TestCase):
    def test_promote_only_highest_stable_without_replacing_notes(self):
        refs = {"v1.0.0": "old", "v2.0.0": "new", "v3.0.0": "yanked", "v4.0.0-beta": "pre"}
        candidate = r.stable([dict(tag=k, yanked=v == "yanked") for k, v in refs.items()])
        self.assertEqual(candidate, "v2.0.0")
        known = {"v1.0.0": dict(id=1, draft=False, prerelease=False)}
        with (patch.object(r, "remote", return_value=refs) as remote,
              patch.object(r, "releases", return_value=known),
              patch.object(r, "latest", side_effect=["v1.0.0", "v2.0.0"]),
              patch.object(r, "run") as call):
            r.promote(refs, candidate)
            call.assert_not_called()
            known[candidate] = dict(id=2, draft=False, prerelease=False)
            r.promote(refs, candidate)
            call.assert_called_once_with("gh", "api", "-X", "PATCH", f"{r.API}/2", "-f", "make_latest=true")
            remote.return_value = {**refs, "v5.0.0": "racing"}
            with self.assertRaisesRegex(RuntimeError, "tags changed"):
                r.promote(refs, candidate)

    def test_promotion_waits_until_github_lists_the_new_release(self):
        refs = {"v2.0.0": "new"}
        listed = {"v2.0.0": dict(id=2, draft=False, prerelease=False)}
        with (patch.object(r, "remote", return_value=refs), patch.object(r.time, "sleep"),
              patch.object(r, "releases", side_effect=[{}, {}, listed]),
              patch.object(r, "latest", side_effect=["v1.0.0", "v2.0.0"]), patch.object(r, "run") as call):
            r.promote(refs, "v2.0.0", published=True)
            call.assert_called_once_with("gh", "api", "-X", "PATCH", f"{r.API}/2", "-f", "make_latest=true")
        with (patch.object(r, "remote", return_value=refs), patch.object(r.time, "sleep"),
              patch.object(r, "releases", return_value={}), patch.object(r, "run") as call):
            with self.assertRaisesRegex(RuntimeError, "not listed"):
                r.promote(refs, "v2.0.0", published=True)
            call.assert_not_called()

    def test_checksum_covers_the_published_compose_bytes(self):
        uploaded = {}

        def create(*cmd, **kwargs):
            uploaded.update({Path(p).name: Path(p).read_bytes() for p in cmd[4:6]})

        compose = r.pin(Path(r.COMPOSE).read_text(), "v2.3.4")
        with (patch.object(r, "remote", return_value={"v2.3.4": "abc"}), patch.object(r, "releases", return_value={}),
              patch.object(r, "run", side_effect=create), contextlib.redirect_stdout(io.StringIO())):
            r.publish(dict(tag="v2.3.4", sha="abc", multi_arch=False), "", compose)
        self.assertEqual(tuple(uploaded), r.ASSETS)
        self.assertEqual(uploaded[r.ASSETS[0]], compose.encode())
        digest = hashlib.sha256(uploaded[r.ASSETS[0]]).hexdigest()
        self.assertEqual(uploaded[r.ASSETS[1]], f"{digest}  compose.production.yml\n".encode())

    def test_installer_releases_need_both_assets_before_latest(self):
        refs = {"v2.0.0": "new"}
        release = dict(id=2, draft=False, prerelease=False,
                       assets=[dict(name=r.ASSETS[0], state="uploaded"), dict(name=r.ASSETS[1], state="starter")])
        with (patch.object(r, "remote", return_value=refs), patch.object(r, "releases", return_value={"v2.0.0": release}),
              patch.object(r, "latest", side_effect=["v1.0.0", "v1.0.0", "v2.0.0"]), patch.object(r, "run") as call):
            with self.assertRaisesRegex(RuntimeError, "sha256"):
                r.promote(refs, "v2.0.0", installer=True)
            call.assert_not_called()
            release["assets"][1]["state"] = "uploaded"
            r.promote(refs, "v2.0.0", installer=True)
            call.assert_called_once()

    def test_release_waits_for_both_architectures_and_verified_indexes(self):
        workflow = Path(".github/workflows/images_publish.yml").read_text()
        self.assertNotIn("self-hosted", workflow)
        self.assertNotIn("images-publish", Path("justfile").read_text())
        self.assertIn("runner: ubuntu-24.04\n", workflow)
        self.assertIn("runner: ubuntu-24.04-arm\n", workflow)
        build, writes = workflow.split("\n  publish:\n")
        images, release = writes.split("\n  release:\n")
        self.assertNotIn(": write", build)
        self.assertIn("needs: build", images)
        self.assertIn("needs: publish", release)
        self.assertIn("packages: write", images)
        self.assertNotIn("contents: write", images)
        self.assertIn("contents: write", release)
        self.assertNotIn("packages: write", release)
        for job in (images, release):
            self.assertIn("github.event_name == 'push' && github.event.created && github.ref_type == 'tag'", job)
        with (patch.object(r, "remote", return_value={"v1.0.0": "abc"}),
              patch.object(r, "releases", return_value={}),
              patch.object(r.subprocess, "run", side_effect=RuntimeError("pull failed")) as check,
              patch.object(r, "run") as create):
            with self.assertRaisesRegex(RuntimeError, "pull failed"):
                r.publish(dict(tag="v1.0.0", sha="abc", multi_arch=True), "", "", {})
            self.assertEqual(check.call_args.args[0][-1], "public")
            create.assert_not_called()

    def test_only_new_stable_tags_on_github_hosted_runners_can_publish(self):
        tag, sha = "v1.0.0", "a" * 40
        with tempfile.TemporaryDirectory() as work, patch.dict(os.environ):
            event = Path(work) / "event.json"
            event.write_text(json.dumps({"created": True}))
            os.environ.update(GITHUB_ACTIONS="true", RUNNER_ENVIRONMENT="github-hosted",
                              GITHUB_REPOSITORY="wormation/wormation", GITHUB_EVENT_NAME="push",
                              GITHUB_EVENT_PATH=str(event), GITHUB_REF=f"refs/tags/{tag}", GITHUB_SHA=sha,
                              GITHUB_WORKFLOW_REF=f"{r.REPO}/.github/workflows/images_publish.yml@refs/tags/{tag}")
            r.require_tag_workflow(tag, sha)
            for key, value in [("GITHUB_ACTIONS", ""), ("RUNNER_ENVIRONMENT", "self-hosted"),
                               ("GITHUB_EVENT_NAME", "workflow_dispatch"), ("GITHUB_REF", "refs/heads/main"),
                               ("GITHUB_REPOSITORY", "other/fork"), ("GITHUB_SHA", "b" * 40),
                               ("GITHUB_WORKFLOW_REF", "other.yml")]:
                with patch.dict(os.environ, {key: value}), self.assertRaises(ValueError):
                    r.require_tag_workflow(tag, sha)
            event.write_text(json.dumps({"created": False}))
            with self.assertRaises(ValueError):
                r.require_tag_workflow(tag, sha)

    def test_exact_section_and_rendering(self):
        text = "## [Unreleased]\nfuture\n## [0.2.0] - 2026-01-01\nonly\n## [0.1.0]\npast"
        self.assertEqual(r.section("v0.2.0-clean", text), ("2026-01-01", False, "only"))
        template = Path(r.COMPOSE).read_text()
        asset = r.pin(template, "v2.3.4")
        for ref in r.images("v2.3.4").values():
            self.assertIn(ref, asset)
        self.assertIn("${POSTGRES_PASSWORD:?", asset)
        self.assertIn("image: postgres:18", asset)
        with self.assertRaises(ValueError):
            r.pin(template.replace("wormation-worker:", "wrong-worker:"), "v2.3.4")

    def test_first_and_missing_predecessor_release(self):
        row = dict(tag="v1.0.0", sha="abc", previous=None, changes="")
        with patch.object(r, "run", side_effect=["first change", "docs/modules/setup/pages/install-docker.adoc"]) as git:
            self.assertIn("first change", r.notes(row, "initial"))
            self.assertEqual(git.call_args_list[0].args[-1], "abc")
        row.update(previous="v0.5.0-clean")
        with patch.object(r, "api", return_value={"body": "history"}) as api, patch.object(r, "run", return_value=""):
            self.assertIn("v0.5.0-clean...v1.0.0", r.notes(row, "upgrade"))
            self.assertIn("previous_tag_name=v0.5.0-clean", api.call_args.args)

    def test_registry_failure_and_moved_tag(self):
        with patch.object(r, "run", side_effect=RuntimeError("unauthorized")):
            with self.assertRaisesRegex(RuntimeError, "unauthorized"):
                r.digest("image")
        with patch.object(r, "remote", return_value={"v1.0.0": "other"}):
            with self.assertRaisesRegex(RuntimeError, "moved"):
                r.publish(dict(tag="v1.0.0", sha="abc"), "", "")

    def test_inventory_is_read_only_and_local_apply_is_blocked(self):
        tags = ["v1.10.0", "v1.2.0", "v1.1.0", "v1.3.0", "v1.4.0", "v2.0.0-rc1"]
        refs = {tag: tag for tag in tags}
        existing = {"v1.1.0": {"draft": True}, "v1.10.0": {"draft": False, "prerelease": False, "id": 1}}
        writes = []

        def fake(*cmd, **kwargs):
            if cmd[:3] == ("gh", "release", "create"):
                self.assertIn("--latest=false", cmd)
                self.assertIn("--verify-tag", cmd)
                tag = cmd[3]
                self.assertEqual("--prerelease" in cmd, r.prerelease(tag))
                existing[tag] = {"draft": False}
                writes.append(tag)
                return ""
            if cmd[1] == "ls-tree":
                return "CHANGELOG.md\ndocker/compose.production.yml"
            if cmd[1] == "show":
                tag = cmd[-1].split(":")[0]
                return f"## [{tag[1:]}] - 2026-01-01\nchanges"
            self.fail(cmd)

        with (patch.object(r, "remote", return_value=refs),
              patch.object(r, "run", side_effect=fake),
              patch.object(r.subprocess, "call", return_value=0),
              patch.object(r, "releases", return_value=existing),
              patch.object(r, "latest", return_value="v1.10.0"),
              patch.object(r, "migration", return_value=("none", False)),
              patch.object(r, "digest", side_effect=lambda i: None if "worker:v1.3.0" in i else "digest"),
              patch.object(r, "pin", return_value="compose"),
              patch.object(r, "notes", return_value="notes"),
              contextlib.redirect_stdout(io.StringIO()) as log):
            with patch("sys.argv", ["releases"]):
                r.main()
            self.assertEqual(writes, [])
            self.assertIn("draft: review", log.getvalue())
            self.assertIn('"action": "blocked"', log.getvalue())
            with patch("sys.argv", ["releases", "--apply"]), self.assertRaisesRegex(ValueError, "GitHub-hosted"):
                r.main()
            self.assertEqual(writes, [])
            with (patch("sys.argv", ["releases", "--apply", "--tag", "v1.2.0", "--commit", "v1.2.0",
                                     "--proofs", "proofs"]), patch.object(r, "require_tag_workflow")):
                r.main()
                r.main()
            self.assertEqual(writes, ["v1.2.0"])
