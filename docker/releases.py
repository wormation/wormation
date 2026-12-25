"""Inventory by default. Publish only verified remote tags; never create or move a tag."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

REPO = os.environ.get("GITHUB_REPOSITORY", "wormation/wormation")
API = f"repos/{REPO}/releases"
PREFIX = f"ghcr.io/{REPO.split('/')[0].lower()}/wormation-"
SERVICES = ("server", "worker", "admin-ui")
COMPOSE = "docker/compose.production.yml"
INSTALLER = "scripts/install.sh"
ASSETS = ("compose.production.yml", "compose.production.yml.sha256")
VERSION = re.compile(r"v(\d+)\.(\d+)\.(\d+)(-[\w.-]+)?")
# The five pre-rename releases are disconnected snapshot roots. Only these
# reviewed pairs can cross a history boundary, never arbitrary future tags.
SNAPSHOTS = [
    "32f8acf56bfeb3ff8cd3df17f089135cc0d22a90",
    "4aeb85cf22bc86ad460968732e72422f18376c16",
    "c4e72e86d882e417bfe754053c0b19e9c01dad46",
    "8934059d49599eb75747870c25944786c8803718",
    "275944aa2103f834bb6a67bb29e6eae750cfd494",
    "84326385deac10a27ef9b63a2a5792057bee978f",
]


def run(*cmd, **kwargs):
    p = subprocess.run(cmd, text=True, capture_output=True, **kwargs)
    if p.returncode:
        raise RuntimeError(f"{cmd[0]}: {p.stderr.strip()}")
    return p.stdout


def api(path, *args):
    return json.loads(run("gh", "api", path, *args))


def releases():
    pages = api(API + "?per_page=100", "--paginate", "--slurp")
    return {r["tag_name"]: r for page in pages for r in page}


def latest():
    try:
        return api(API + "/latest")["tag_name"]
    except RuntimeError as error:
        if "HTTP 404" not in str(error):
            raise


def remote():
    refs = {}
    for line in run("git", "ls-remote", "--tags", "origin", "v*").splitlines():
        sha, ref = line.split()
        tag = ref.removeprefix("refs/tags/").removesuffix("^{}")
        if VERSION.fullmatch(tag) and (tag not in refs or ref.endswith("^{}")):
            refs[tag] = sha
    if not refs:
        raise RuntimeError("No version tags found")
    return refs


def digest(image):
    try:
        value = run("docker", "buildx", "imagetools", "inspect", "--format", "{{.Manifest.Digest}}", image).strip()
    except RuntimeError as error:
        if str(error).endswith(f"{image}: not found"):
            return None
        raise
    if not re.fullmatch("sha256:[0-9a-f]{64}", value):
        raise RuntimeError(f"Invalid digest for {image}: {value}")
    return value


def images(tag):
    return {s: f"{PREFIX}{s}:{tag}" for s in SERVICES}


def pin(template, tag):
    refs = images(tag)
    pattern = r"(?m)^( +image: +)ghcr\.io/[\w.-]+/wormation-(admin-ui|worker|server):\S+$"
    text, count = re.subn(pattern, lambda m: m[1] + refs[m[2]], template)
    if count != 3:
        raise ValueError("missing or incompatible Compose image definitions")
    with tempfile.TemporaryDirectory() as work:
        config = json.loads(run("docker", "compose", "--env-file", "/dev/null", "-f", "-",
                                "config", "--format", "json", input=text, cwd=work,
                                env={"PATH": os.environ["PATH"], "HOME": os.environ["HOME"],
                                     "POSTGRES_PASSWORD": "dummy"}))
    for service, image in refs.items():
        if config["services"].get(service, {}).get("image") != image:
            raise ValueError(f"Incorrect Compose pin for {service}")
    return text


def section(tag, text):
    version = re.escape(tag.removeprefix("v").removesuffix("-clean"))
    match = re.search(rf"^## \[?v?{version}\]?(?: - (\d{{4}}-\d\d-\d\d))?( \[YANKED\])?$"
                      r"(.*?)(?=^## |\Z)", text, re.M | re.S)
    return (match[1], bool(match[2]), match[3].strip()) if match else (None, False, "")


def version(tag):
    return tuple(map(int, VERSION.fullmatch(tag).groups()[:3]))


def prerelease(tag):
    return "-" in tag and not re.fullmatch(r"v0\.[2-5]\.0-clean", tag)


def history(refs):
    rows = []
    changelog = Path("CHANGELOG.md").read_text()
    for tag, sha in refs.items():
        paths = run("git", "ls-tree", "-r", "--name-only", sha, "--", "CHANGELOG.md", COMPOSE,
                    "docker/images.py", INSTALLER).splitlines()
        read = lambda path: run("git", "show", f"{sha}:{path}") if path in paths else ""
        date, yanked, changes = section(tag, read("CHANGELOG.md"))
        if not date:
            date, yanked, changes = section(tag, changelog)
        rows.append(dict(tag=tag, sha=sha, date=date or run("git", "show", "-s", "--format=%cs", sha).strip(),
                         multi_arch="docker/images.py" in paths, installer=INSTALLER in paths,
                         yanked=yanked, changes=changes, template=read(COMPOSE)))
    rows.sort(key=lambda r: (r["date"], version(r["tag"]), not prerelease(r["tag"]), r["tag"]))
    previous = None
    for row in rows:
        row["previous"] = previous
        if previous:
            base = refs[previous]
            if (base, row["sha"]) not in zip(SNAPSHOTS, SNAPSHOTS[1:]) and subprocess.call(
                    ["git", "merge-base", "--is-ancestor", base, row["sha"]]):
                raise RuntimeError(f"Divergent history: review {previous} → {row['tag']}")
        if not prerelease(row["tag"]):
            previous = row["tag"]
    return rows


def stable(rows):
    return max((r["tag"] for r in rows if not r["yanked"] and "-" not in r["tag"]), key=version, default=None)


def migration(row, refs):
    base = row["previous"]
    sha = row["sha"]
    if not base:
        return "Initial installation. The server initializes PostgreSQL on startup.", False
    before = refs[base]
    changed = run("git", "diff", "--name-only", before, sha).splitlines()
    sql = [f for f in changed if f.startswith("crates/db/migrations/")]
    manual = [f for f in changed if re.search(r"(^|/)(\.env|config|upgrade|deployment|install-docker|compose)", f)]
    if COMPOSE in manual:
        diff = run("git", "diff", "-U0", before, sha, "--", COMPOSE)
        if all(re.match(r"^[+-] +image: ghcr.io/[^/]+/wormation-(server|worker|admin-ui):", line)
               for line in diff.splitlines() if line.startswith(("+", "-")) and not line.startswith(("+++", "---"))):
            manual.remove(COMPOSE)
    notes = ["Back up PostgreSQL and upgrade server, worker and Admin UI together."]
    if sql:
        notes.append("The server applies these migrations automatically at startup: " + ", ".join(f"`{f}`" for f in sql))
    review = bool(manual or re.search(r"breaking|manual migration|prerequisite", row["changes"], re.I))
    if sql:
        patch = run("git", "diff", "-U0", before, sha, "--", "crates/db/migrations/")
        review |= bool(re.search(r"^\+.*\b(DROP|TRUNCATE|DELETE FROM)\b", patch, re.I | re.M))
    if manual:
        notes.append("Changed deployment inputs: " + ", ".join(f"`{f}`" for f in manual))
    if not review:
        notes.append("No manual migration is required.")
    return "\n\n".join(notes), review


def guidance(row, refs):
    text, review = migration(row, refs)
    path = Path("docker/migrations") / f"{row['tag']}.md"
    extra = path.read_text().strip() if path.exists() else ""
    return (text + "\n\n" + extra, False) if extra else (text, review)


def notes(row, guidance):
    tag, previous = row["tag"], row["previous"]
    web = f"https://github.com/{REPO}"
    link = f"{web}/compare/{previous}...{tag}" if previous else f"{web}/commits/{tag}/"
    if previous:
        generated = api(API + "/generate-notes", "-f", f"tag_name={tag}",
                        "-f", f"previous_tag_name={previous}")["body"]
    else:
        generated = run("git", "log", "--format=- %s (%h)", row["sha"])
    refs = "\n".join(f"- `{image}`" for image in images(tag).values())
    guides = run("git", "ls-tree", "-r", "--name-only", row["sha"], "--", "docs/modules",
                 "docker/.env.production.example").splitlines()
    setup = next((path for path in guides if path.endswith("/pages/install-docker.adoc")), "README.md")
    environment = "docker/.env.production.example" if "docker/.env.production.example" in guides else ".env.example"
    verify = f"Verify it with `sha256sum -c {ASSETS[1]}`. " if row.get("installer") else ""
    return (f"{row['changes'] or generated}\n\n## Migration\n\n{guidance}\n\n"
            f"## Deployment\n\nDownload `compose.production.yml` below. {verify}"
            f"[Environment]({web}/blob/{tag}/{environment}) · [Setup]({web}/blob/{tag}/{setup})\n\n{refs}\n\n"
            + (f"{generated}\n\n" if row["changes"] else "") + f"[Full history]({link})\n")


def require_tag_workflow(tag, commit):
    """Prevent accidental publication from a workstation or a rehearsal."""
    ref = f"refs/tags/{tag}"
    if not (tag and re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag)
            and commit and re.fullmatch(r"[a-f0-9]{40}", commit)
            and os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and os.environ.get("GITHUB_EVENT_NAME") == "push"
            and os.environ.get("GITHUB_REPOSITORY") == "wormation/wormation"
            and os.environ.get("GITHUB_WORKFLOW_REF") == f"{REPO}/.github/workflows/images_publish.yml@{ref}"
            and os.environ.get("GITHUB_REF") == ref and os.environ.get("GITHUB_SHA") == commit
            and json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text()).get("created") is True):
        raise ValueError("Publication requires a new stable tag in the GitHub-hosted release workflow")


def write_assets(directory, compose):
    """The checksum covers the final pinned bytes, in the format of sha256sum."""
    asset, checksum = (directory / name for name in ASSETS)
    data = compose.encode()
    asset.write_bytes(data)
    checksum.write_bytes(f"{hashlib.sha256(data).hexdigest()}  {asset.name}\n".encode())
    return str(asset), str(checksum)


def publish(row, body, compose, manifests=None, proofs=None):
    tag = row["tag"]
    if remote().get(tag) != row["sha"]:
        raise RuntimeError(f"Missing or moved tag {tag}")
    if tag in releases():
        return
    if row["multi_arch"]:
        # Match the published indexes to this workflow's verified build records.
        subprocess.run(["python3", "docker/images.py", "public"], check=True, env={
            **os.environ, "IMAGE_PREFIX": PREFIX.rstrip("-"), "IMAGE_TAG": tag,
            "WORMATION_BUILD_COMMIT": row["sha"], "IMAGE_SOURCE": f"https://github.com/{REPO}",
            "IMAGE_EXPORT": str(proofs or ""), "IMAGE_INDEXES": json.dumps(manifests),
        })
        if remote().get(tag) != row["sha"]:
            raise RuntimeError(f"Tag moved while verifying {tag}")
    with tempfile.TemporaryDirectory() as work:
        assets = write_assets(Path(work), compose)
        run("gh", "release", "create", tag, *assets, "--repo", REPO, "--verify-tag",
            "--title", tag, "--notes-file", "-", "--latest=false",
            *(["--prerelease"] if prerelease(tag) else []), input=body)
    print("Created", tag)


def promote(refs, candidate, installer=False, published=False):
    if refs != remote():
        raise RuntimeError("Remote tags changed; rerun inventory before promotion")
    release = releases().get(candidate)
    # GitHub can list a release several seconds after creating it.
    for _ in range(12 if published else 0):
        if release:
            break
        time.sleep(5)
        release = releases().get(candidate)
    if published and not release:
        raise RuntimeError(f"{candidate} was published but is not listed; rerun this job to promote it")
    if not release or release["draft"] or release["prerelease"] or latest() == candidate:
        return
    # The installer follows Latest, so both files must be ready for download.
    ready = {a["name"] for a in release.get("assets", []) if a["state"] == "uploaded"}
    if installer and not ready.issuperset(ASSETS):
        raise RuntimeError(f"{candidate} lacks installer assets: {sorted(set(ASSETS) - ready)}")
    run("gh", "api", "-X", "PATCH", f"{API}/{release['id']}", "-f", "make_latest=true")
    if latest() != candidate:
        raise RuntimeError("Latest verification failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apply", action="store_true")
    parser.add_argument("--tag")
    parser.add_argument("--commit")
    parser.add_argument("--proofs", type=Path, help="Digest records from the publishing job")
    args = parser.parse_args()
    if args.proofs and not args.tag:
        parser.error("--proofs requires a single tag")
    if args.apply:
        require_tag_workflow(args.tag, args.commit)
        if not args.proofs:
            parser.error("--apply requires the verified workflow artifacts")
    refs = remote()
    if (args.tag or args.commit) and (not args.commit or refs.get(args.tag) != args.commit):
        parser.error("Provide --tag and its exact remote --commit")
    rows = history(refs)
    existing, current = releases(), latest()
    candidate = stable(rows)
    print("Latest:", current, "eligible:", candidate)
    pending = []
    blocked = []
    for row in rows:
        tag = row["tag"]
        if args.tag and tag != args.tag:
            continue
        state = existing.get(tag)
        manifests = {name: digest(image) for name, image in images(tag).items()}
        issue = None
        try:
            compose = pin(row["template"], tag)
        except ValueError as error:
            issue = str(error)
        if state:
            action = "draft: review manually" if state["draft"] else "skip existing"
        elif issue or not all(manifests.values()) or row["yanked"]:
            action = "blocked"
        else:
            instructions, review = guidance(row, refs)
            action = "review migration" if review else "create"
            body = notes(row, instructions)
            print(body)
            if not review:
                pending.append((row, body, compose, manifests, args.proofs))
        if action not in ("skip existing", "create"):
            blocked.append(tag)
        print(json.dumps(dict(tag=tag, commit=row["sha"], previous=row["previous"], date=row["date"],
                              images=manifests, compose=issue or "validated", latest=current == tag, action=action)), flush=True)
    print("Exceptions:", blocked)
    if args.apply:
        for item in pending:
            publish(*item)
        if args.tag in blocked:
            raise SystemExit(f"Review blocked release {args.tag}")
        promote(refs, candidate, any(r["installer"] for r in rows if r["tag"] == candidate),
                published=args.tag == candidate)


if __name__ == "__main__":
    main()
