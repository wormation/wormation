#!/usr/bin/env bash
# Only ever exercise a unique project, fresh volume and loopback port.
set -euo pipefail
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
export POSTGRES_PASSWORD WORMATION_BOOTSTRAP_ADMIN_PASSWORD WORMATION_HTTP_PORT
POSTGRES_PASSWORD=$(openssl rand -hex 20)
WORMATION_BOOTSTRAP_ADMIN_PASSWORD=$(openssl rand -hex 20)
export WORMATION_BOOTSTRAP_ADMIN_EMAIL=smoke@example.test WORMATION_HTTP_BIND=127.0.0.1
mkdir "$dir/oidc"
export WORMATION_OIDC_KEY_DIRECTORY="$dir/oidc"
WORMATION_HTTP_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
select_images() {
  local service
  {
    echo 'services:'
    for service in server worker admin-ui; do
      printf '  %s:\n    image: %s-%s:%s\n    pull_policy: never\n' "$service" "$1" "$service" "$2"
    done
  } > "$dir/override.yml"
}
if [[ -n ${CHECK_UPGRADE_FROM:-} ]]; then
  [[ $CHECK_UPGRADE_FROM =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 1
  previous=ghcr.io/wormation/wormation
  select_images "$previous" "$CHECK_UPGRADE_FROM"
  # Create disposable keys without changing any developer settings. The
  # unprivileged worker writes inside the container, not to the host.
  docker run --pull=never --rm --entrypoint sh "$previous-worker:$CHECK_UPGRADE_FROM" -ec \
    'wormation-worker credentials keygen --private-key-file /tmp/smoke.key; cat /tmp/smoke.key' > "$dir/keys"
  WORMATION_CREDENTIALS_PUBLIC_KEY=$(sed -n '1p' "$dir/keys")
  WORMATION_CREDENTIALS_PRIVATE_KEY=$(sed -n '2p' "$dir/keys")
  export WORMATION_CREDENTIALS_PUBLIC_KEY WORMATION_CREDENTIALS_PRIVATE_KEY
  openssl rand -hex 32 > "$dir/oidc/key"
  chmod 755 "$dir/oidc"
  chmod 644 "$dir/oidc/key"
else
  select_images "${IMAGE_PREFIX:?}" "${IMAGE_TAG:?}"
fi
compose=(docker compose --env-file /dev/null -p "images-$(openssl rand -hex 8)" \
  -f docker/compose.production.yml -f "$dir/override.yml")
trap '"${compose[@]}" down -v || echo "Could not remove smoke stack" >&2; rm -rf "$dir"' EXIT
"${compose[@]}" up -d --wait --wait-timeout 150
url="http://127.0.0.1:$WORMATION_HTTP_PORT"
curl --retry 5 --retry-connrefused -fsS "$url/" -o "$dir/ui"
grep -qi '<!doctype html>' "$dir/ui"
rpc() {
  admin-ui/node_modules/.bin/buf curl --protocol grpcweb --schema proto \
    -H "@$dir/headers" -d @- "$url/wormation.v1.$1"
}
touch "$dir/headers"
login() {
  jq -nc '{email:env.WORMATION_BOOTSTRAP_ADMIN_EMAIL,password:env.WORMATION_BOOTSTRAP_ADMIN_PASSWORD}' |
    rpc AuthService/Login | jq -er '.token | select(length > 0)'
}
token=$(login)
printf 'Authorization: Bearer %s\nx-wormation-node-versions: 1\n' "$token" > "$dir/headers"
if [[ -n ${CHECK_UPGRADE_FROM:-} ]]; then
  credential=$(echo '{"name":"Upgrade test","type":"httpBearer","fields":{"origin":"https://example.test","token":"disposable"}}' |
    rpc CredentialService/CreateCredential | jq -er '.credential.id')
fi
id=$(echo '{"name":"Image smoke"}' | rpc FlowService/CreateFlow | jq -er '.flow.id')
jq -nc --arg id "$id" '{flowId:$id, draft:{id:$id,name:"Image smoke",nodes:[
  {id:"start",type:"trigger.start",configJson:"{}"},
  {id:"code",type:"core.code",behaviorVersion:2,configJson:({mode:"all",source:"return [{ok:true}]"}|tojson)}
],edges:[{from:"start",to:"code"}]}}' > "$dir/draft"
execute_flow() {
  # Compose considers the worker running before its first capability heartbeat.
  # Retry only that precondition, never a request which might have queued a run.
  for attempt in {1..60}; do
    if rpc RunService/StartRun < "$dir/draft" > "$dir/run" 2> "$dir/error"; then
      break
    fi
    if [[ $attempt == 60 ]] || ! grep -q 'No compatible worker fleet' "$dir/error"; then
      cat "$dir/error" >&2
      "${compose[@]}" logs --tail 20 worker >&2
      exit 1
    fi
    sleep 1
  done
  run=$(jq -er '.runId' "$dir/run")
  for _ in {1..30}; do
    state=$(jq -nc --arg runId "$run" '{$runId}' | rpc RunService/GetRun)
    case $(jq -r '.state.run.status' <<< "$state") in
      succeeded) echo "Start → Code succeeded ($run)"; return ;;
      failed|cancelled) echo "$state" >&2; exit 1 ;;
    esac
    sleep 1
  done
  echo "Timed out waiting for $run" >&2
  exit 1
}
execute_flow
if [[ ${CHECK_RESTART:-0} == 1 || -n ${CHECK_UPGRADE_FROM:-} ]]; then
  "${compose[@]}" down
  select_images "${IMAGE_PREFIX:?}" "${IMAGE_TAG:?}"
  "${compose[@]}" up -d --wait --wait-timeout 150
  jq -nc --arg runId "$run" '{$runId}' | rpc RunService/GetRun |
    jq -e '.state.run.status == "succeeded"' > /dev/null
  echo "Run persisted after container recreation"
fi
if [[ -n ${CHECK_UPGRADE_FROM:-} ]]; then
  "${compose[@]}" exec -T server cat /run/wormation-oidc/key | cmp "$dir/oidc/key" -
  "${compose[@]}" exec -T worker printenv WORMATION_CREDENTIALS_PRIVATE_KEY | cmp <(sed -n '2p' "$dir/keys") -
  echo '{}' | rpc CredentialService/ListCredentials |
    jq -e --arg id "$credential" '.credentials[] | select(.id == $id) | .encryptionKeyMismatch != true' >/dev/null
  echo "Verified credential and keys after upgrade from $CHECK_UPGRADE_FROM"
  execute_flow
fi
# Image labels alone cannot catch stale binaries from a compiler cache.
if [[ -n ${WORMATION_BUILD_COMMIT:-} ]]; then
  echo '{}' | rpc SystemService/GetChangelog |
    jq -e 'if .buildCommit == env.WORMATION_BUILD_COMMIT and .installedVersion == (env.IMAGE_TAG | ltrimstr("v"))
      then true else error("Unexpected server build: \(.installedVersion) at \(.buildCommit)") end' >/dev/null
  # A persisted run can be read before the recreated worker's first heartbeat.
  for attempt in {1..30}; do
    echo '{}' | rpc SystemService/ListWorkers > "$dir/workers"
    if jq -e 'any(.workers[]?; .online and .buildCommit == env.WORMATION_BUILD_COMMIT
        and .version == (env.IMAGE_TAG | ltrimstr("v"))
        and ((env.CHECK_UPGRADE_FROM // "") == "" or .credentialKeyStatus == "WORKER_CREDENTIAL_KEY_STATUS_MATCHES_SERVER"))' \
        "$dir/workers" >/dev/null; then
      break
    fi
    if [[ $attempt == 30 ]]; then
      echo "No online worker with the expected version, revision and key status" >&2
      jq '.workers[]? | {version,buildCommit,online,credentialKeyStatus}' "$dir/workers" >&2
      exit 1
    fi
    sleep 1
  done
  echo "Server and worker reported $IMAGE_TAG at $WORMATION_BUILD_COMMIT"
fi
