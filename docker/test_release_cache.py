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
                  patch.object(cache, "export", autospec=True, side_effect=OSError("disk full")) as save):
                root = Path(tmp)
                ci_images.build(root / "ok", "arm64", "v1.0.0", SHA, rehearsal)
                self.assertEqual(restore.called, mode != "off")
                self.assertEqual(build.call_args.kwargs["cache_from"], "source" if hit else None)
                self.assertEqual(save.called, export)
                self.assertTrue((root / "ok/arm64/verified.json").exists())
                save.reset_mock()
                build.side_effect = ValueError("verification failed")
                with self.assertRaisesRegex(ValueError, "verification failed"):
                    ci_images.build(root / "bad", "arm64", "v1.0.0", SHA, rehearsal)
                save.assert_not_called()
