#!/usr/bin/env bash
# Fail unless the release images can be pulled without a registry login.
set -euo pipefail

config=$(mktemp -d)
trap 'rm -rf "$config"' EXIT

status=0
for component in server worker admin-ui; do
  image="${IMAGE_PREFIX:?}-${component}:${IMAGE_TAG:?}"
  if DOCKER_CONFIG=$config docker manifest inspect "$image" > /dev/null; then
    echo "Public: $image"
  else
    echo "::error::$image cannot be pulled without a login. Set the package visibility to public in its GitHub package settings, then rerun this job." >&2
    status=1
  fi
done
exit "$status"
