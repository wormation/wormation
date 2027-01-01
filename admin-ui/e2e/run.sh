#!/usr/bin/env bash
set -euo pipefail

if [[ -n ${E2E_PREBUILT:-} ]]; then
  # Only the CI smoke suite uses this bundle. Local drills also need a worker.
  bundle="$(cd "$E2E_PREBUILT" && pwd)"
  server="$bundle/wormation-server"
  if [[ ! -x $server || ! -s $bundle/ui/index.html || ! -s $bundle/code.wasm ]]; then
    echo "Incomplete browser test bundle: $bundle" >&2
    exit 1
  fi
else
  cargo build --locked -p wormation-server --bin wormation-server
  if [[ -n ${E2E_CONNECT_DRILL:-}${E2E_PLUGIN_NETWORK:-}${E2E_LOOP_DRILL:-}${E2E_PLUGIN_LINK:-} ]]; then
    cargo build --locked -p wormation-worker --bin wormation-worker
  fi
  server="$(cd "${CARGO_TARGET_DIR:-target}/debug" && pwd)/wormation-server"
fi

runtime="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/wormation-e2e.XXXXXX")"
postgres=
cleanup() {
  if [[ -n $postgres ]]; then
    docker rm -f -v "$postgres" >/dev/null
  fi
  rm -rf -- "$runtime"
}
trap cleanup EXIT
if [[ ${E2E_PLUGIN_LINK:-} == 1 ]]; then
  cargo build --locked -p wormation-hello-plugin --features multi-export-fixture --target wasm32-unknown-unknown --release --target-dir target
  wasm-tools component new target/wasm32-unknown-unknown/release/wormation_hello_plugin.wasm -o "$runtime/link.wasm"
fi
if [[ ${E2E_PLUGIN_NETWORK:-} == 1 || ${E2E_PLUGIN_DETAILS:-} == 1 ]]; then
  cargo build --locked -p wormation-hello-plugin --features contract-fixture --target wasm32-unknown-unknown --release --target-dir target
  wasm-tools component new target/wasm32-unknown-unknown/release/wormation_hello_plugin.wasm -o "$runtime/network.wasm"
fi
if [[ -n ${E2E_MCP_AGENTS:-} ]]; then
  cargo build --locked -p wormation-hello-plugin --features large-form --target wasm32-unknown-unknown --release --target-dir target
  wasm-tools component new target/wasm32-unknown-unknown/release/wormation_hello_plugin.wasm -o "$runtime/large-form.wasm"
fi
if [[ ${E2E_NETWORK:-} == 1 ]]; then
  openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost \
    -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" -addext "basicConstraints=CA:FALSE" \
    -keyout "$runtime/network.key" -out "$runtime/network.crt"
fi
node -e 'console.log(require("node:crypto").randomBytes(32).toString("hex"))' > "$runtime/oidc.key"

if [[ -n ${E2E_PREBUILT:-} ]]; then
  cp -R "$bundle/ui" "$runtime/ui"
else
  pnpm -C admin-ui exec vite build --outDir "$runtime/ui" --emptyOutDir --logLevel warn
fi
postgres="$(docker run --detach --rm --publish 127.0.0.1::5432 \
  -e POSTGRES_USER=wormation -e POSTGRES_PASSWORD=wormation -e POSTGRES_DB=wormation \
  "postgres:${E2E_POSTGRES_MAJOR:-18}-alpine")"
deadline=$((SECONDS + 60))
until docker exec "$postgres" pg_isready -h 127.0.0.1 -U wormation -d wormation >/dev/null; do
  if ((SECONDS >= deadline)); then
    docker logs "$postgres" >&2
    exit 1
  fi
  sleep 1
done
address="$(docker port "$postgres" 5432/tcp)"
if [[ ${E2E_VERSIONED:-} == 1 ]]; then
  DATABASE_URL="postgres://wormation:wormation@$address/wormation" "$server" migrate
elif [[ ${E2E_VERSIONED:-} == 0 ]]; then
  DATABASE_URL="postgres://wormation:wormation@$address/wormation" "$server" migrate --schema-only
fi

E2E_DATABASE_URL="postgres://wormation:wormation@$address/wormation" \
  E2E_RUNTIME="$runtime" E2E_SERVER="$server" E2E_POSTGRES="$postgres" \
  pnpm -C admin-ui exec playwright test "$@"
