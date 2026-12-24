#!/usr/bin/env bash
# Plan 365: exercise the SQL fixture with the server's own CLP before driver integration.
set -euo pipefail

# Pin the Linux/amd64 manifests because the IBM images require privileged mode.
case "${1:-}" in
  11.5) digest=652e99aef2898fe85fa76b61a9a0ac1b2466cc68a8e3e9ea9f089a3421f25272 ;; # 11.5.9.0
  12.1) digest=c59268135d4d120f4a39f0a577f48f0acd199d8dbe89c95c45b290ac41f0fd8b ;; # 12.1.6.0
  *) echo "Choose Db2 LUW 11.5 or 12.1." >&2; exit 2 ;;
esac
if [[ "${2:-}" != accept-ibm-license ]]; then
  echo "IBM Db2 Community Edition is proprietary and runs with Docker --privileged." >&2
  echo "Review IBM's terms at https://www.ibm.com/terms/ and use a disposable Docker host." >&2
  echo "If you accept the terms and privileged execution: just test-db2-fixture $1 accept-ibm-license" >&2
  exit 2
fi

export DB2INST1_PASSWORD
DB2INST1_PASSWORD="Db2x$(openssl rand -hex 16)"
id=$(docker create --platform linux/amd64 --privileged --network none \
  --hostname db2server --add-host db2server:127.0.0.1 --volume /database \
  -e LICENSE=accept -e DB2INSTANCE=db2inst1 -e DB2INST1_PASSWORD -e DBNAME=TESTDB \
  "icr.io/db2_community/db2@sha256:$digest")
trap 'docker rm -fv "$id" >/dev/null' EXIT
unset DB2INST1_PASSWORD
docker start "$id" >/dev/null

# Initial setup can restart the instance. Wait for the image's completion message.
for _ in {1..120}; do
  if [[ $(docker inspect -f '{{.State.Running}}' "$id") != true ]]; then
    echo "Db2 $1 exited during setup." >&2
    exit 1
  fi
  if docker logs "$id" 2>&1 | grep -F 'Setup has completed' >/dev/null; then
    # -s stops on SQL errors; +c lets the fixture control transaction boundaries.
    output=$(docker exec -i "$id" timeout 90 su - db2inst1 -c \
      'cat > fixture.sql && db2 +c -stxf fixture.sql' \
      < scripts/db2-fixture.sql) || { echo "$output" >&2; exit 1; }
    for check in inserted page catalog rolled-back; do
      if ! grep -Eq "^[[:space:]]*ok:${check}[[:space:]]*$" <<< "$output"; then
        echo "Db2 $1 fixture failed: $check" >&2
        echo "$output" >&2
        exit 1
      fi
    done
    echo "Db2 $1 server SQL fixture passed."
    exit 0
  fi
  sleep 5
done
echo "Db2 $1 setup timed out." >&2
exit 1
