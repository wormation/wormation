import contextlib
import io
import os
from pathlib import Path
import subprocess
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

    def test_release_depends_on_three_verified_pushes(self):
        workflow = Path(".github/workflows/images_publish.yml").read_text()
        self.assertIn("release:\n    needs: publish", workflow)
        # Must run before the login, and before the release becomes visible.
        self.assertRegex(workflow, r"(?s)needs: publish.*check-public-images\.sh.*docker login.*releases\.py")
        with tempfile.TemporaryDirectory() as work:
            docker = Path(work) / "docker"
            docker.write_text("""#!/bin/sh
case "$1" in
  push)
    if [ "$2" = wormation-worker:test ] && [ "$FAIL" = push ]; then exit 1; fi
    printf 'digest: sha256:%064d\\n' 0 ;;
  buildx)
    if [ "$FAIL" = mismatch ]; then printf 'sha256:%064d\\n' 1; else printf 'sha256:%064d\\n' 0; fi ;;
  *) exit 2 ;;
esac
""")
            docker.chmod(0o755)
            for failure in ("push", "mismatch", ""):
                env = dict(os.environ, PATH=work + ":" + os.environ["PATH"], IMAGE_PREFIX="wormation",
                           IMAGE_TAG="test", FAIL=failure)
                result = subprocess.run(["bash", "docker/publish-images.sh"], env=env, capture_output=True)
                self.assertEqual(result.returncode, 1 if failure else 0)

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

    def test_inventory_and_repeated_apply(self):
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
            with patch("sys.argv", ["releases", "--apply"]):
                r.main()
                r.main()
            self.assertEqual(writes, ["v1.2.0", "v1.4.0", "v2.0.0-rc1"])
