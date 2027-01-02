import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import ci_images
import images
import release_cache as cache


SHA = "a" * 40
KEY = "b" * 64


def fixture(layout):
    blobs = layout / "blobs/sha256"
    blobs.mkdir(parents=True)

    def store(data, media):
        digest = images.sha(data)
        (blobs / digest.split(":")[1]).write_bytes(data)
        return dict(digest=digest, size=len(data), mediaType=media)

    layer = store(b"test", "application/vnd.oci.image.layer.v1.tar+gzip")
    config = store(b'{"records":[{}]}', "application/vnd.buildkit.cacheconfig.v0")
    manifest = store(json.dumps(dict(config=config, layers=[layer])).encode(),
                     "application/vnd.oci.image.manifest.v1+json")
    (layout / "index.json").write_text(json.dumps(dict(manifests=[manifest])))
    return manifest["digest"], blobs / layer["digest"].split(":")[1]


class ReleaseCacheTests(unittest.TestCase):
    def test_isolated_references(self):
        amd = cache.reference("amd64", KEY)
        self.assertNotEqual(amd, cache.reference("arm64", KEY))
        self.assertNotEqual(amd, cache.reference("amd64", "c" * 64))
        for arch, key in [("amd64", "../other"), ("other", KEY)]:
            with self.assertRaises(ValueError):
                cache.reference(arch, key)

    def test_missing_denied_interrupted_and_corrupt_cache_fall_back(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(cache, "build_target"):
            root = Path(tmp)
            (root / "recipe").mkdir()
            (root / "recipe/recipe.json").write_bytes(b"recipe")
            for error in [FileNotFoundError(), subprocess.CalledProcessError(1, ["regctl"]),
                          subprocess.TimeoutExpired(["regctl"], 180)]:
                with patch.object(cache, "copy", side_effect=error):
                    key, source = cache.restore(root, "amd64")
                    self.assertTrue(key)
                    self.assertIsNone(source)
            with patch.object(cache, "copy"):
                digest, layer = fixture(root / "input")
                key, source = cache.restore(root, "amd64")
                self.assertIn(f"digest={digest}", source)
                (root / "recipe/recipe.json").write_bytes(b"changed")
                layer.write_bytes(b"oops")
                other, source = cache.restore(root, "amd64")
                self.assertNotEqual(key, other)
                self.assertIsNone(source)

    def test_select_latest_stable_ancestor_only(self):
        with patch.object(subprocess, "check_output", return_value="v1.2.0-rc1\nv1.1.0\nv1.0.0\n") as git:
            self.assertEqual(cache.previous_tag(), "v1.1.0")
            self.assertIn("HEAD^", git.call_args.args[0])
            git.return_value = "v1.2.0-beta\n"
            self.assertIsNone(cache.previous_tag())

    def test_seed_only_for_compatible_miss_and_only_target_artifacts(self):
        with (tempfile.TemporaryDirectory() as work, patch.object(cache, "previous_tag", return_value="v1.0.0"),
              patch.object(subprocess, "check_output") as git, patch.object(subprocess, "run") as run,
              patch.object(cache, "copy") as copy, patch.object(cache, "discard_seed_layers") as cleanup):
            root = Path(work)
            dockerfile = cache.DOCKERFILE.read_bytes()
            git.side_effect = [dockerfile + b"# different toolchain"]
            cache.seed(root, "amd64", KEY)
            git.side_effect = [dockerfile, '[[package]]\nsource = "different"']
            cache.seed(root, "amd64", KEY)
            run.assert_not_called()
            recipe = root / "previous/src/recipe.json"
            recipe.parent.mkdir(parents=True)
            recipe.write_bytes(b"old recipe")
            old_key = hashlib.sha256(dockerfile + recipe.read_bytes()).hexdigest()
            previous = [dockerfile, Path("Cargo.lock").read_text(), b"tagged files"]
            git.side_effect = previous
            cache.seed(root, "amd64", old_key)
            copy.assert_not_called()
            git.side_effect = previous
            digest, _ = fixture(root / "previous-cache")
            cache.seed(root, "amd64", KEY)
            self.assertEqual(copy.call_args.args[0], cache.reference("amd64", old_key))
            args = run.call_args.args[0]
            self.assertIn("seed-cargo", args)
            self.assertIn(cache.SEED_ARG, args)
            self.assertIn(f"type=local,src={root}/previous-cache,digest={digest}", args)
            self.assertFalse((root / "previous-cache").exists())
            cleanup.assert_called_once()

    def test_seed_transition_and_failed_import_cleanup(self):
        prior = b"reviewed historical Dockerfile"
        with (tempfile.TemporaryDirectory() as work, patch.object(cache, "previous_tag", return_value="v1.0.0"),
              patch.object(cache, "PRE_SEED_DOCKERFILE", hashlib.sha256(prior).hexdigest()),
              patch.object(cache, "FIRST_SEED_DOCKERFILE", hashlib.sha256(cache.DOCKERFILE.read_bytes()).hexdigest()),
              patch.object(subprocess, "check_output", side_effect=[prior, Path("Cargo.lock").read_text(), b"tar"]),
              patch.object(subprocess, "run", side_effect=[None, subprocess.TimeoutExpired("docker", 90)]) as run,
              patch.object(cache, "copy"), patch.object(cache, "discard_seed_layers") as cleanup):
            root = Path(work)
            recipe = root / "previous/src/recipe.json"
            recipe.parent.mkdir(parents=True)
            recipe.write_bytes(b"old recipe")
            fixture(root / "previous-cache")
            cache.optional(cache.seed, root, "arm64", KEY)
            self.assertNotIn(cache.SEED_ARG, run.call_args.args[0])
            self.assertTrue(run.call_args.kwargs["input"].startswith(prior))
            cleanup.assert_called_once()
            self.assertFalse((root / "previous-cache").exists())

    def test_export_matches_release_bake_arguments(self):
        with tempfile.TemporaryDirectory() as work, patch.object(cache, "build_target") as build:
            root = Path(work)
            digest, _ = fixture(root / "layout")
            cache.export(root, "amd64", KEY, SHA)
            self.assertEqual(build.call_args.args[:4], ("amd64", "release-deps", "--build-arg", cache.SEED_ARG))
            self.assertEqual(json.loads((root / "cache.json").read_text()),
                             dict(arch="amd64", key=KEY, commit=SHA, digest=digest))

    def test_cleanup_requires_explicit_disposable_runner_builder(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(subprocess, "run") as run:
            builder = "builder-12345678-1234-1234-1234-123456789abc"
            os.environ["RELEASE_BUILDER"] = builder
            cache.discard_seed_layers()
            os.environ.update(GITHUB_ACTIONS="true", RUNNER_ENVIRONMENT="github-hosted", RELEASE_BUILDER="default")
            cache.discard_seed_layers()
            run.assert_not_called()
            os.environ["RELEASE_BUILDER"] = builder
            cache.discard_seed_layers()
            self.assertIn(builder, run.call_args.args[0])
            self.assertIn("type=regular", run.call_args.args[0])

    def test_only_promote_intact_current_artifacts_to_fixed_package(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(cache, "copy") as copy:
            root = Path(tmp)
            digest, layer = fixture(root / "layout")
            record = dict(arch="arm64", key=KEY, commit=SHA, digest=digest)
            (root / "cache.json").write_text(json.dumps(record))
            for arch, sha in [("amd64", SHA), ("arm64", "c" * 40)]:
                with self.assertRaises(ValueError):
                    cache.promote(root, arch, sha)
            copy.assert_not_called()
            cache.promote(root, "arm64", SHA)
            copy.assert_called_once_with(f"ocidir://{root}/layout@{digest}", cache.reference("arm64", KEY))
            layer.write_bytes(b"oops")
            with self.assertRaisesRegex(ValueError, "Corrupt"):
                cache.promote(root, "arm64", SHA)
            copy.assert_called_once()

    def test_only_verified_tag_misses_export(self):
        def verify(root, *args, **kwargs):
            (root / "arm64").mkdir()
            (root / "verified.json").write_text("{}")

        for mode, rehearsal, hit, export in [
                ("off", False, False, False), ("read", False, False, False),
                ("write", True, False, False), ("write", False, True, False),
                ("write", False, False, True)]:
            with (self.subTest(mode=mode, rehearsal=rehearsal, hit=hit), tempfile.TemporaryDirectory() as tmp,
                  patch.dict(os.environ, RELEASE_CACHE=mode),
                  patch.object(ci_images.local, "architectures", return_value=["arm64"]),
                  patch.object(ci_images.local, "release_commit", return_value=SHA),
                  patch.object(ci_images.local, "build", side_effect=verify) as build,
                  patch.object(cache, "restore", autospec=True, return_value=(KEY, "source" if hit else None)) as restore,
                  patch.object(cache, "seed", autospec=True, side_effect=OSError("no prior cache")) as seed,
                  patch.object(cache, "export", autospec=True, side_effect=OSError("disk full")) as save):
                root = Path(tmp)
                ci_images.build(root / "ok", "arm64", "v1.0.0", SHA, rehearsal)
                self.assertEqual(restore.called, mode != "off")
                self.assertEqual(seed.called, mode != "off" and not hit)
                self.assertEqual(build.call_args.kwargs["cache_arg"], None if mode == "off" else cache.SEED_ARG)
                self.assertEqual(build.call_args.kwargs["cache_from"], "source" if hit else None)
                self.assertEqual(save.called, export)
                self.assertTrue((root / "ok/arm64/verified.json").exists())
                save.reset_mock()
                build.side_effect = ValueError("verification failed")
                with self.assertRaisesRegex(ValueError, "verification failed"):
                    ci_images.build(root / "bad", "arm64", "v1.0.0", SHA, rehearsal)
                save.assert_not_called()
