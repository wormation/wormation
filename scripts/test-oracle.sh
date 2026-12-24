#!/usr/bin/env bash
set -euo pipefail
if [[ -n "${CI:-}" ]]; then
  echo "Oracle Free is for opt-in local testing only." >&2
  exit 1
fi
if [[ "${ACCEPT_ORACLE_FREE:-}" != Y ]]; then
  echo "Review https://www.oracle.com/downloads/licenses/oracle-free-use-terms.html and run ACCEPT_ORACLE_FREE=Y just test-oracle if you accept." >&2
  exit 1
fi
name="wormation-test-oracle-$$"
dir=$(mktemp -d)
trap 'if [[ -n "${container:-}" ]]; then docker rm -fv "$container" >/dev/null 2>&1 || true; fi; rm -rf "$dir"' EXIT
container=$(docker run -d --name "$name" -p 127.0.0.1::1521 -p 127.0.0.1::2484 \
  -e ORACLE_RANDOM_PASSWORD=yes -e APP_USER=wormtest -e APP_USER_PASSWORD=WormationTest366 \
  gvenzl/oracle-free:full-faststart)
for _ in {1..90}; do
  if docker exec "$name" healthcheck.sh >/dev/null 2>&1; then ready=1; break; fi
  sleep 2
done
if [[ -z "${ready:-}" ]]; then echo "Oracle Free failed to start" >&2; exit 1; fi
docker exec -i "$name" bash < scripts/oracle-test-tls.sh
docker exec "$name" bash -c 'cat "$ORACLE_HOME/network/admin/test-wallet/ca.pem"' > "$dir/ca.pem"
tcp=$(docker port "$name" 1521/tcp)
tls=$(docker port "$name" 2484/tcp)
export WORMATION_TEST_DATABASE_ORACLE_PORT="${tcp##*:}"
export WORMATION_TEST_ORACLE_TLS_PORT="${tls##*:}"
export WORMATION_TEST_ORACLE_CA="$dir/ca.pem"
cargo test --locked -p wormation-integrations --lib oracle
if [[ "${E2E_ORACLE:-}" == 1 ]]; then
  E2E_ORACLE_PORT="$WORMATION_TEST_DATABASE_ORACLE_PORT" just test-e2e oracle.spec.ts
fi
