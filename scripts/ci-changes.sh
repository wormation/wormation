#!/usr/bin/env bash
# Print which CI jobs the changes since a base commit need, as `job=true|false`.
# Usage: scripts/ci-changes.sh [base]. Without a usable base, every job runs.
# Unknown paths run the full test suite. Rebuild release images separately
# when their build definitions change or the comparison base is unavailable.
set -euo pipefail
cd "$(dirname "$0")/.."

jobs=(rust ui browser licenses installer docs benchmark)
selected=" "
need() { selected+="$* "; }

# Rust embeds or tests against some docs pages and Admin UI fixtures.
used_by_rust() {
  local name=${1#docs/modules/}
  git grep -qF -e "${name%.adoc}" -- 'crates/*.rs'
}

classify() {
  case $1 in
    docs/* | admin-ui/*) if used_by_rust "$1"; then need rust; fi ;;
  esac

  case $1 in
    # Generated node reference, checked against the runtime registry.
    docs/node-reference.py | docs/modules/nodes/pages/*/* | \
      docs/modules/nodes/pages/catalog.adoc | docs/modules/nodes/pages/node-overview.adoc) need docs rust ;;
    docs/modules/tutorials/attachments/*) need docs ui browser ;;
    docs/package.json) need docs licenses ;;
    docs/*) need docs ;;

    admin-ui/public/favicon.svg | admin-ui/src/assets/brand/*) need ui browser licenses docs ;;
    admin-ui/*) need ui browser licenses ;;

    crates/db/src/resource_icons.json) need rust ui browser benchmark ;;
    Cargo.toml | Cargo.lock | crates/*/Cargo.toml | examples/plugins/*/Cargo.toml) need rust browser licenses benchmark ;;
    crates/* | examples/plugins/*) need rust browser benchmark ;;
    proto/*) need rust ui browser benchmark ;;
    examples/node-smoke-tests/*) need rust ui browser docs benchmark ;;
    examples/agent-skills/*) need rust browser ;;
    CHANGELOG.md) need rust ;;
    scripts/check-test-databases.py) need rust ;;

    buf.yaml | buf.gen.yaml) need ui ;;
    package.json | pnpm-lock.yaml | pnpm-workspace.yaml) need ui browser licenses docs ;;
    deny.toml | LICENSE | scripts/licenses/*) need licenses ;;
    scripts/install.sh) need installer ;;
    docker/nginx.conf) need browser licenses installer ;;
    docker/Dockerfile) need licenses installer benchmark benchmark_images ;;
    docker/*) need licenses installer benchmark ;;
    docker-bake.hcl | .dockerignore) need licenses benchmark benchmark_images ;;
    .github/workflows/images_publish.yml) need licenses ;;
    .github/workflows/docs_publish.yml) need docs ;;

    # No job reads these. Gitleaks always runs.
    bench/results/* | bench/*.md | deploy/* | fuzz/* | examples/observability/*) ;;
    .agents/* | .openidea/* | README.md | AGENTS.md | CLAUDE.md) ;;
    .gitignore | .gitleaks.toml | .env.example | .release-it.json | .github/FUNDING.yml) ;;
    bench/*) need rust benchmark ;;

    *)
      echo "No rule for $1: running the full test suite" >&2
      need "${jobs[@]}"
      ;;
  esac
}

base=${1:-}
if [[ -n $base ]] && fork=$(git merge-base "$base" HEAD 2>/dev/null); then
  echo "Comparing with $fork" >&2
  # Without rename detection, a moved file counts at its old and new path.
  files=$(git -c core.quotePath=false diff --name-only --no-renames "$fork" HEAD)
  while IFS= read -r file; do
    [[ -z $file ]] || classify "$file"
  done <<< "$files"
else
  echo "No base commit: running every job" >&2
  need "${jobs[@]}" benchmark_images
fi

for job in "${jobs[@]}" benchmark_images; do
  if [[ $selected == *" $job "* ]]; then echo "$job=true"; else echo "$job=false"; fi
done
