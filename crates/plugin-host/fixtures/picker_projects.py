"""Build disposable variants of two real projects for declared_choices_on_linked_projects.

Run from the Wormation root with the site project, space project and a fresh
output directory as arguments. Set WORMATION_PICKER_PROJECTS to that directory
for the database test. No source changes are made in the supplied projects.
"""
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib


def build(source, dest):
    dest.mkdir(parents=True)
    for name in ("Cargo.toml", "Cargo.lock", "manifest.toml", "build.sh"):
        shutil.copyfile(source / name, dest / name)
    shutil.copytree(source / "src", dest / "src")
    if (source / "assets").exists():
        shutil.copytree(source / "assets", dest / "assets")
    if dest.name == "space":
        # Keep the published routes and grants. Only redirect the fixed origin.
        manifest = dest / "manifest.toml"
        text = manifest.read_text()
        host, = tomllib.loads(text)["hosts"]
        manifest.write_text(text.replace(host, "scoped.example"))
    subprocess.run(["sh", "build.sh"], cwd=dest, check=True)


if __name__ == "__main__":
    site, space, root = map(Path, sys.argv[1:])
    build(site, root / "site")
    build(space, root / "space")
