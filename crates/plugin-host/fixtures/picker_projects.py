"""Build disposable variants of two real projects for declared_choices_on_linked_projects.

Run from the Wormation root with the site project, space project and a fresh
output directory as arguments. Set WORMATION_PICKER_PROJECTS to that directory
for the database test. No source changes are made in the supplied projects.
"""
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys


def build(source, dest, routes):
    dest.mkdir(parents=True)
    for name in ("Cargo.toml", "Cargo.lock", "manifest.toml", "build.sh"):
        shutil.copyfile(source / name, dest / name)
    shutil.copytree(source / "src", dest / "src")
    if (source / "assets").exists():
        shutil.copytree(source / "assets", dest / "assets")
    manifest = dest / "manifest.toml"
    text = manifest.read_text()
    extra = "".join(f', "choices:{name}"' for name in routes)
    text = text.replace('"dependent-choices"]', f'"dependent-choices"{extra}]')
    if dest.name == "space":
        host = re.search(r'hosts = \["([^"]+)"\]', text)[1]
        text = text.replace(host, "scoped.example")
    manifest.write_text(text)
    fields = dest / "src/fields.rs"
    text, count = re.subn(r'json!\(\{"fields":\s*fields\}\)',
                          'json!({"fields":fields,"lookups":' + json.dumps(routes) + '})',
                          fields.read_text())
    assert count == 1
    if dest.name == "space":
        # A property can only be chosen while its parent is visible.
        original = '["listByStructure", "createObject", "createStructuredObject"]'
        assert text.count(original) == 1
        text = text.replace(original, original[:-1] + ', "appendBlocks", "updateBlock"]')
    fields.write_text(text)
    subprocess.run(["sh", "build.sh"], cwd=dest, check=True)


if __name__ == "__main__":
    site, space, root = map(Path, sys.argv[1:])
    build(site, root / "site", {
        "entryId": dict(path="/api/admin/entries", items="/entries", label=["/title", "/slug"],
                        value="/entry_id", detail="/locale", search="query", page=dict(param="page", size="page_size")),
        "shortlinkId": dict(path="/api/admin/shortlinks", items="/shortlinks", label=["/slug"], value="/id"),
    })
    structures = dict(path="/space/structures", items="/structures", label=["/title", "/id"], value="/id")
    build(space, root / "space", {
        "structureId": structures,
        "propertyId": dict(structures, label=["/name", "/id"],
                           within=dict(match="/id", field="structureId", items="/propertyDefinitions"),
                           detail="/type"),
    })
