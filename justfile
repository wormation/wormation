set dotenv-load

compose := "docker compose -f docker/compose.yml"
buf := "admin-ui/node_modules/.bin/buf"

# List available recipes
default:
    @just --list

# Install JS dependencies and generate the API client
setup:
    pnpm install
    just proto

# Start Postgres; add --profile observability to also start Jaeger
dev-deps *compose_args:
    {{compose}} {{compose_args}} up -d --wait

# Stop local dev dependencies
dev-down:
    {{compose}} down

# Restart this checkout's server, workers and Admin UI, starting Postgres if needed
dev: target-check
    #!/usr/bin/env bash
    set -euo pipefail
    command -v curl >/dev/null || { echo "just dev requires curl" >&2; exit 1; }
    bash scripts/stop-dev.sh
    export WORMATION_LISTEN="${WORMATION_LISTEN:-127.0.0.1:8080}"
    listen="$WORMATION_LISTEN"
    case "$listen" in
      127.0.0.1:*|\[::1\]:*) export WORMATION_ALLOW_FIRST_ADMIN_SETUP="${WORMATION_ALLOW_FIRST_ADMIN_SETUP:-true}" ;;
    esac
    if command -v lsof >/dev/null; then
      for port in "${listen##*:}" 5173; do
        if listeners=$(lsof -nP -t -a -iTCP:"$port" -sTCP:LISTEN); then
          echo "TCP port $port is already in use by:" >&2
          ps -ww -o pid,user,comm -p "${listeners//$'\n'/,}" >&2 || true
          echo "Run 'just dev-free-port $port' to review and stop its listener." >&2
          exit 1
        fi
      done
    fi

    status() {
      if [[ -t 1 ]]; then printf '\033[1;36m==> [%s]\033[0m %s\n' "$1" "$2"; else printf '==> [%s] %s\n' "$1" "$2"; fi
    }
    # Build in the foreground so Cargo's output belongs to the announced application.
    build() {
      local app="$1" started=$SECONDS
      shift
      status "$app" "building"
      if ! cargo build "$@"; then
        status "$app" "build failed" >&2
        return 1
      fi
      status "$app" "built in $((SECONDS - started))s"
    }

    # A clean target directory also removes the optional local Code runtime.
    case "${WORMATION_CODE_COMPONENT:-}" in
      target/code.wasm|./target/code.wasm|"$PWD/target/code.wasm")
        if [[ ! -e target/code.wasm && ! -L target/code.wasm ]]; then
          status code "building missing target/code.wasm (requires rustup target add wasm32-wasip2)"
          just plugin-code
        fi
        ;;
    esac

    just dev-deps
    trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
    build server -p wormation-server --features plugin-dev-links
    status server "starting"
    cargo run -p wormation-server --features plugin-dev-links &
    server_pid=$!

    case "$listen" in
      0.0.0.0:*) listen="127.0.0.1:${listen##*:}" ;;
      \[::\]:*) listen="[::1]:${listen##*:}" ;;
    esac
    until curl --fail --silent --max-time 1 --noproxy '*' "http://$listen/healthz" >/dev/null; do
      if ! kill -0 "$server_pid" 2>/dev/null; then
        wait "$server_pid"
        echo "Wormation server exited before becoming ready" >&2
        exit 1
      fi
      sleep 0.25
    done

    status server "ready at http://$listen"

    # Vite compiles on demand, so the UI is usable while the worker builds.
    status admin-ui "starting (no build step)"
    pnpm -C admin-ui dev &
    if build worker -p wormation-worker; then
      # Another `just dev` may have stopped this stack during the build.
      if ! kill -0 "$server_pid" 2>/dev/null; then
        status server "stopped while the worker was building" >&2
        exit 1
      fi
      status worker "starting"
      cargo run -p wormation-worker &
    fi
    wait

# Show and optionally stop the local processes listening on a TCP port
dev-free-port port:
    #!/usr/bin/env bash
    set -euo pipefail
    port={{quote(port)}}
    if [[ ! "$port" =~ ^[1-9][0-9]{0,4}$ ]] || (( port > 65535 )); then
      echo "Provide a TCP port from 1 to 65535." >&2
      exit 2
    fi
    command -v lsof >/dev/null || { echo "just dev-free-port requires lsof" >&2; exit 1; }

    listener_pids() {
      lsof -nP -t -a -iTCP:"$port" -sTCP:LISTEN
    }

    listeners=$(listener_pids || true)
    if [[ -z "$listeners" ]]; then
      echo "No visible TCP listener on port $port."
      exit 0
    fi
    echo "TCP listeners on port $port:"
    ps -o pid,user,comm -p "${listeners//$'\n'/,}"
    if ! read -r -p "Send SIGTERM to these processes? [y/N] " answer || [[ ! "$answer" =~ ^[yY]([eE][sS])?$ ]]; then
      echo "No processes stopped."
      exit 0
    fi
    if [[ $(listener_pids || true) != "$listeners" ]]; then
      echo "The listeners changed; run 'just dev-free-port $port' again." >&2
      exit 1
    fi

    IFS=' ' read -r -a pids <<< "${listeners//$'\n'/ }"
    kill -TERM "${pids[@]}"
    for attempt in {1..10}; do
      sleep 0.2
      if ! listener_pids >/dev/null; then
        echo "TCP port $port is free."
        exit 0
      fi
    done
    echo "TCP port $port is still in use after SIGTERM." >&2
    exit 1

# Run the server (applies migrations on start)
server *args: target-check
    cargo run -p wormation-server --features plugin-dev-links -- {{args}}

# Run a worker
worker *args: target-check
    cargo run -p wormation-worker -- {{args}}

# Build the Rust example component for WORMATION_PLUGIN_DIR=target/plugins
plugin-example:
    cargo build --locked -p wormation-hello-plugin --target wasm32-unknown-unknown --release --target-dir target
    mkdir -p target/plugins
    wasm-tools component new target/wasm32-unknown-unknown/release/wormation_hello_plugin.wasm -o target/plugins/hello.wasm

# Build the Code node component for WORMATION_CODE_COMPONENT=target/code.wasm
plugin-code:
    cargo build --locked -p wormation-code-plugin --target wasm32-wasip2 --release --target-dir target
    cp target/wasm32-wasip2/release/wormation_code_plugin.wasm target/code.wasm

# Copy a plugin template (javascript or python) to a new directory
plugin-new language destination:
    #!/usr/bin/env bash
    set -euo pipefail
    case {{quote(language)}} in
      javascript|python) ;;
      *) echo "Choose javascript or python" >&2; exit 2 ;;
    esac
    mkdir -- {{quote(destination)}}
    language={{quote(language)}}
    cp "examples/plugins/$language/manifest.toml" "examples/plugins/$language/guest."* {{quote(destination)}}

# Run the Admin UI dev server (proxies gRPC-Web to :8080)
ui:
    pnpm -C admin-ui dev

# List the URLs of the local services
dev-urls:
    #!/usr/bin/env bash
    api="${WORMATION_LISTEN:-0.0.0.0:8080}"; api="http://localhost:${api##*:}"
    echo "Dev (just server / just worker / just ui):"
    echo "  Admin UI         http://localhost:5173"
    echo "  API (gRPC-Web)   $api"
    echo "  Health check     $api/healthz"
    echo "  Webhook trigger  POST $api/hooks/<flow_id>"
    echo "  Server metrics   $api/metrics"
    echo "  Jaeger (opt-in)  http://localhost:16686"
    echo "  Postgres         ${DATABASE_URL:-postgres://wormation:wormation@localhost:5432/wormation}"
    echo
    echo "Docker stack (just stack):"
    echo "  Admin UI         http://localhost:8000"
    echo "  API (gRPC-Web)   http://localhost:8080"
    echo
    echo "Docs (after just docs):"
    echo "  file://{{justfile_directory()}}/docs/build/site/index.html"

# Build Rust and the Admin UI
build: target-check
    cargo build --workspace --locked
    cargo fetch --locked
    pnpm -C admin-ui typecheck
    node scripts/licenses/generate.mjs --check --out target/licenses --bundle

# Show Cargo disk usage and compare with WORMATION_TARGET_BUDGET_GIB (default 20)
target-size:
    node scripts/cargo-target.mjs size

# Stop before compiling if existing Cargo artifacts exceed the budget
target-check:
    node scripts/cargo-target.mjs check

# Clear native dev/test incremental caches only (stop builds first)
clean-incremental:
    node scripts/cargo-target.mjs clean-incremental

# Remove workspace artifacts while keeping compiled external dependencies
clean-workspace:
    cargo clean --workspace

# Clear the entire Cargo target directory, including dependencies
clean-rust:
    cargo clean

# Benchmark an isolated release stack (default: latency-small; use all for the full suite)
bench scenario="latency-small" *args:
    bash bench/run.sh {{scenario}} {{args}}

# Compare two benchmark JSON files
bench-compare a b: target-check
    cargo run --locked --release -p wormation-bench -- compare '{{a}}' '{{b}}'

# Initialize a development credential key pair without overwriting existing keys
credentials-keygen: target-check
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ -f .env ]] && grep -Eq '^[[:space:]]*(export[[:space:]]+)?(WORMATION|RUSTMATION)_CREDENTIALS_' .env; then
      echo "Credential key settings already exist in .env" >&2
      exit 1
    fi
    install -d -m 700 .wormation
    if [[ ! -f .env ]]; then cp .env.example .env; fi
    public_key=$(cargo run --locked -p wormation-worker -- credentials keygen --private-key-file .wormation/credentials.key)
    printf '\nWORMATION_CREDENTIALS_PUBLIC_KEY=%s\nWORMATION_CREDENTIALS_PRIVATE_KEY_FILE=.wormation/credentials.key\n' "$public_key" >> .env

# Run all tests (Postgres-backed tests are skipped; see test-db)
test: target-check
    cargo test --workspace
    pnpm -C admin-ui test

# Run all tests including those that need Postgres (starts the dev database)
test-db: target-check dev-deps
    cargo test --workspace -- --include-ignored
    pnpm -C admin-ui test

# Test Oracle on a disposable local Oracle Free server (requires ACCEPT_ORACLE_FREE=Y)
test-oracle: target-check
    bash scripts/test-oracle.sh

# Test the SQL Server node on a disposable local server. Needs acceptance of Microsoft's licence terms
test-mssql tag="2022-latest": target-check
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "${ACCEPT_EULA:-}" != Y ]]; then
      echo "SQL Server is proprietary. Read https://go.microsoft.com/fwlink/?linkid=857698 and, if you accept the terms, run: ACCEPT_EULA=Y just test-mssql" >&2
      exit 1
    fi
    name="wormation-test-mssql-$$"
    password=Wormation-test1
    trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT
    docker run -d --platform linux/amd64 --name "$name" -p 127.0.0.1::1433 -e ACCEPT_EULA=Y \
      -e MSSQL_PID=Developer -e "MSSQL_SA_PASSWORD=$password" "mcr.microsoft.com/mssql/server:{{tag}}" >/dev/null
    for _ in {1..60}; do
      if docker exec "$name" /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P "$password" -b \
        -Q "CREATE DATABASE wormation_test" >/dev/null 2>&1; then ready=1; break; fi
      sleep 2
    done
    if [[ -z "${ready:-}" ]]; then docker logs --tail 20 "$name" >&2; exit 1; fi
    port=$(docker port "$name" 1433/tcp)
    WORMATION_TEST_DATABASE_MSSQL_PORT="${port##*:}" \
      cargo test --locked -p wormation-integrations --lib -- --include-ignored mssql

# Check Db2 LUW SQL in a disposable privileged container (requires IBM licence acceptance)
test-db2-fixture version="12.1" consent="":
    bash scripts/test-db2-fixture.sh {{quote(version)}} {{quote(consent)}}

# Run the browser smoke test on an isolated local stack (install Playwright Chromium first)
test-e2e *args: target-check
    bash admin-ui/e2e/run.sh {{args}}

# Check formatting, lints and types
lint: target-check
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    {{buf}} lint
    pnpm -C admin-ui lint
    pnpm -C admin-ui icons:check
    pnpm -C admin-ui typecheck

# Build and smoke-test local images: native, amd64, arm64 or all
images arch="native":
    python3 docker/local_images.py build {{quote(arch)}}

# Verify both architectures from a clean local version tag without publishing
images-prepare tag:
    python3 docker/local_images.py prepare {{quote(tag)}}

# Check that all dependencies use allowed free-software licenses (needs cargo-deny)
licenses notices="":
    cargo deny --locked check licenses bans sources
    pnpm -C admin-ui licenses list --prod --json | node admin-ui/scripts/check-licenses.mjs
    just licenses-check {{quote(notices)}}

# Refresh the reviewed amd64 and arm64 notice snapshots
licenses-generate:
    node scripts/licenses/generate.mjs --target both

# Check both target inventories using one production UI graph
licenses-check notices="":
    pnpm -r licenses list --json | node admin-ui/scripts/check-licenses.mjs --workspace
    node scripts/licenses/generate.mjs --check --target both {{if notices == "" { "" } else { "--out " + quote(notices) }}}
    node --test scripts/licenses/model.test.mjs

# Check the quick start installer with fake Docker and downloads (requires ShellCheck)
installer-check:
    shellcheck -s sh scripts/install.sh
    python3 docker/test_install.py

# Scan Git history for secrets (requires Gitleaks)
gitleaks:
    gitleaks git --no-banner --redact=100 --verbose .

# Apply formatters and auto-fixes
fmt:
    cargo fmt --all
    pnpm -C admin-ui lint:fix

# Regenerate node icon assets: brand glyph components and the node icon manifest
icons: target-check
    pnpm -C admin-ui icons:brands
    WORMATION_UPDATE_ICON_MANIFEST=1 cargo test -p wormation-integrations --test node_icons

# Lint protos and regenerate the TypeScript client (Rust is generated by build.rs)
proto:
    {{buf}} lint
    {{buf}} generate

# Check protos for breaking changes against main
proto-breaking:
    {{buf}} breaking --against '.git#branch=main'

# Create a new migration
migration name:
    sqlx migrate add --source crates/db/migrations {{name}}

# Apply migrations without starting the server
migrate *args:
    just server migrate {{args}}

# Build all docs versions into docs/build/site, previewing the unreleased docs by default
docs start_page="next@wormation::index.adoc":
    pnpm -C docs build --start-page '{{start_page}}'

# Build the published docs from main and stable tags (requires full history)
docs-ci:
    #!/usr/bin/env bash
    set -euo pipefail
    git show-ref --verify --quiet refs/heads/main || git branch --quiet --track main origin/main
    pnpm -C docs test
    pnpm -C docs build

# Build and start the full stack in Docker (UI on :8000)
stack:
    {{compose}} --profile stack up -d --build
