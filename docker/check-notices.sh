#!/usr/bin/env bash
set -euo pipefail
dir=$(mktemp -d)
trap 'rm -rf "$dir"; if [[ -n ${id:-} ]]; then docker rm -f "$id" >/dev/null; fi' EXIT
if [[ -n ${FRESH_NOTICES:-} ]]; then
  cp "$FRESH_NOTICES"/{THIRD_PARTY_LICENSES.txt,third-party-licenses.json} "$dir/"
else
  docker buildx build --target notice-export -f docker/Dockerfile --output "type=local,dest=$dir" .
fi
prefix=${IMAGE_PREFIX:-wormation}
tag=${IMAGE_TAG:-ci}
for component in server worker admin-ui; do
  image="$prefix-$component:$tag"
  docker image inspect "$image" >/dev/null || { echo "Unverified: load $image with docker buildx bake --load" >&2; exit 1; }
  echo "Checking $image: /licenses/LICENSE and /licenses/THIRD_PARTY_LICENSES.txt against fresh build"
  docker run --rm --entrypoint cat "$image" /licenses/LICENSE | cmp LICENSE -
  docker run --rm --entrypoint cat "$image" /licenses/THIRD_PARTY_LICENSES.txt | cmp "$dir/THIRD_PARTY_LICENSES.txt" -
done
page="$dir/page"
id=$(docker run -d -p 127.0.0.1::80 -e WORMATION_API_UPSTREAM=127.0.0.1:8080 "$image")
url="http://$(docker port "$id" 80/tcp)/licenses"
# Docker can reset connections while nginx is still rendering its config.
# Keep partial responses from failed attempts out of the HTML assertion.
if ! curl --retry 5 --retry-all-errors --retry-delay 1 --max-time 3 -fsS -o "$page" "$url"; then
  docker logs "$id" >&2
  exit 1
fi
grep -i '<!doctype html>' "$page"
for file in THIRD_PARTY_LICENSES.txt third-party-licenses.json; do
  docker exec "$id" cat "/usr/share/nginx/html/licenses/$file" | cmp "$dir/$file" -
  curl -fsS "$url/$file" -o "$dir/http-$file"
  cmp "$dir/$file" "$dir/http-$file"
done
node --input-type=module - "$dir" <<'JS'
import { readFileSync } from 'node:fs'
import { audit } from './scripts/licenses/model.mjs'
const read = file => readFileSync(file, 'utf8')
const prefix = `${process.argv[2]}/http-`
audit(JSON.parse(read(prefix + 'third-party-licenses.json')), read(prefix + 'THIRD_PARTY_LICENSES.txt'), read('LICENSE'),
  read('admin-ui/node_modules/@lucide/vue/LICENSE'), JSON.parse(read(`${process.argv[2]}/third-party-licenses.json`)))
JS
test "$(curl -sS -o /dev/null -w '%{http_code}' "$url/missing.txt")" = 404
node --test scripts/licenses/model.test.mjs
