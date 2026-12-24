"""Opt-in end-to-end rehearsal against a disposable loopback registry."""
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch
from uuid import uuid4

import images
import local_images as local
import releases
from releases import SERVICES, run


@unittest.skipUnless(os.environ.get("TEST_IMAGE_REGISTRY"), "requires a disposable registry and regctl")
class RegistryTest(unittest.TestCase):
    def test_digest_round_trip(self):
        registry = os.environ["TEST_IMAGE_REGISTRY"]
        self.assertRegex(registry, r"^127\.0\.0\.1:\d+$")
        prefix = f"{registry}/trial-{uuid4().hex}"
        commit, tag = "a" * 40, "v1.0.0"
        refs = {tag: commit}
        row = dict(tag=tag, multi_arch=True, yanked=False, previous=None, sha=commit,
                   template=Path(releases.COMPOSE).read_text())
        with (tempfile.TemporaryDirectory() as work, patch.object(images, "remote", return_value=refs),
              patch.object(local, "PREFIX", prefix), patch.object(releases, "remote", return_value=refs),
              patch.object(releases, "history", return_value=[row]), patch.object(releases, "releases", return_value={}),
              patch.object(local, "run", return_value=f"https://github.com/{releases.REPO}"),
              patch.object(local, "command") as release,
              patch.dict(os.environ, IMAGE_SOURCE="https://example.org/test")):
            root = Path(work)
            for arch in images.ARCHES:
                # No target CPU emulation required: these tiny images never execute.
                directory = root / arch
                directory.mkdir()
                local_prefix = f"{prefix}-local-{arch}"
                for service in SERVICES:
                    repo = f"{local_prefix}-{service}"
                    run("docker", "buildx", "build", "--platform", f"linux/{arch}", "--provenance=false",
                        "--output", f"type=docker,oci-mediatypes=true,dest={directory / service}.tar",
                        "-t", f"{repo}:{tag}", "-f", "-", ".", cwd=work, input=f"""FROM scratch
LABEL org.opencontainers.image.revision={commit} org.opencontainers.image.version={tag}
LABEL org.opencontainers.image.licenses=MIT org.opencontainers.image.source=https://example.org/test
LABEL service={service}
COPY <<EOF /fixture
{service}-{arch}
EOF
""")
                images.process(directory, prefix, tag, commit, arch, False, local_prefix)
                shutil.copyfile(directory / f"{arch}.json", root / f"{arch}.json")
                for service in SERVICES:
                    run("docker", "image", "rm", f"{local_prefix}-{service}:{tag}")
            ready = {a: local.fingerprint(root / a) for a in images.ARCHES}
            (root / "verified.json").write_text(json.dumps(ready))
            local.publish(root, tag, commit)
            release.assert_called_once_with(sys.executable, "docker/releases.py", "--tag", tag,
                                            "--commit", commit, "--proofs", work, "--apply")
            run(sys.executable, "docker/images.py", "public", env={
                **os.environ, "IMAGE_PREFIX": prefix, "IMAGE_TAG": tag, "IMAGE_EXPORT": work,
                "WORMATION_BUILD_COMMIT": commit,
            })
            proofs = images.records(root, prefix, tag, commit)
            for service in SERVICES:
                image = f"{prefix}-{service}:{tag}"
                index = (root / f"{service}.digest").read_text()
                self.assertEqual(images.merge(image, commit, proofs[service]), index)
                with self.assertRaises(ValueError):
                    images.merge(image, commit, proofs["worker" if service == "server" else "server"])
                name = prefix.split("/", 1)[1] + "-" + service
                tags = json.loads(run("curl", "-fsS", f"http://{registry}/v2/{name}/tags/list"))["tags"]
                self.assertEqual(tags, [tag])
                for proof in proofs[service].values():
                    run("docker", "image", "rm", f"{prefix}-{service}@{proof['manifest']}")
