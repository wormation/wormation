#!/usr/bin/env bash
set -euo pipefail

scenario=${1:-latency-small}
if (( $# > 0 )); then shift; fi
out_dir="${CARGO_TARGET_DIR:-target}/bench-results"
out_file=
args=()
workers=${BENCH_WORKER_REPLICAS:-2}
servers=${BENCH_SERVER_REPLICAS:-1}
if [[ $scenario == sync-webhook ]]; then servers=${BENCH_SERVER_REPLICAS:-3}; fi
while (( $# > 0 )); do
  case "$1" in
    --engine | --engine=*) echo "The benchmark no longer accepts --engine" >&2; exit 2 ;;
    --output-dir) out_dir=$2; shift 2 ;;
    --output) out_file=$2; shift 2 ;;
    *) args+=("$1"); shift ;;
  esac
done
if [[ ( "$scenario" == all || "$scenario" == queue-scale ) && -n "$out_file" ]]; then
  echo "Use --output-dir with the full benchmark suite" >&2
  exit 2
fi
if [[ $scenario == cache-lookup ]]; then
  # Production workers never resolve a test endpoint in place of a public
  # HTTPS origin. Use the private sqlx database and test transport instead.
  if (( ${#args[@]} )); then echo 'Use BENCH_CACHE_RUNS and --output for cache-lookup.' >&2; exit 2; fi
  just target-check
  out_file=${out_file:-$out_dir/cache-lookup.json}
  if [[ $out_file != /* ]]; then out_file="$PWD/$out_file"; fi
  mkdir -p "$(dirname "$out_file")"
  WORMATION_CACHE_BENCH="$out_file" \
    cargo test --locked -p wormation-worker --lib cache_lookup_benchmark -- --ignored --nocapture
  exit
fi
if [[ $scenario == queue-scale ]]; then
  for replicas in 5 10 20; do
    BENCH_SERVER_REPLICAS=3 BENCH_WORKER_REPLICAS=$replicas \
      bash bench/run.sh throughput --clients 100 --seconds "${BENCH_SECONDS:-30}" \
        --output "$out_dir/throughput-$replicas.json" ${args[@]+"${args[@]}"}
  done
  exit
fi

if [[ ! "$workers" =~ ^[1-9][0-9]*$ || ! "$servers" =~ ^[1-9][0-9]*$ ]]; then
  echo "BENCH_WORKER_REPLICAS and BENCH_SERVER_REPLICAS must be positive integers" >&2
  exit 2
fi
compose=(docker compose -p "wormation-bench-$$" -f bench/compose.yml --profile bench)
for backend in "${BENCH_QUEUE_BACKEND:-postgres}" "${BENCH_EVENT_BUS:-auto}"; do
  case "$backend" in
    redis) compose+=(--profile valkey) ;;
    kafka) compose+=(--profile kafka) ;;
  esac
done

build=--build
if [[ -n ${BENCH_PREBUILT:-} ]]; then
  BENCH_PREBUILT=$(cd "$BENCH_PREBUILT" && pwd)
  for file in wormation-server wormation-worker wormation-bench code.wasm; do
    path="$BENCH_PREBUILT/$file"
    if [[ ! -f $path || ! -s $path || ( $file != code.wasm && ! -x $path ) ]]; then
      echo "Missing or unusable benchmark artifact: $path" >&2
      exit 1
    fi
  done
  compose+=(-f bench/compose.ci.yml)
  build=--no-build
  driver="$BENCH_PREBUILT/wormation-bench"
else
  cargo build --locked --release -p wormation-bench >&2
  driver="${CARGO_TARGET_DIR:-target}/release/wormation-bench"
  if [[ ${BENCH_REUSE_IMAGES:-0} == 1 ]]; then build=--no-build; fi
fi

# Only the uniquely named benchmark project is removed.
cleanup() {
  local result=$?
  if (( result != 0 )); then "${compose[@]}" logs --tail=15 >&2; fi
  "${compose[@]}" down -v >&2 || true
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if [[ ${BENCH_TRACE:-0} == 1 ]]; then
  compose+=(--profile observability)
  export BENCH_OTLP_ENDPOINT=http://jaeger:4317
else
  export BENCH_OTLP_ENDPOINT=
fi
case "$scenario" in
  all | fork-join | asymmetric-fork | wide-fork) compose+=(--profile fork) ;;
esac
if [[ ${BENCH_QUEUE_BACKEND:-} == kafka || ${BENCH_EVENT_BUS:-} == kafka ]]; then
  "${compose[@]}" up -d --wait kafka >&2
fi
"${compose[@]}" up -d --wait "$build" --scale "server=$servers" --scale "worker=$workers" >&2
target="replica 1"
if [[ $scenario == sync-webhook ]]; then target="all replicas"; fi
export BENCH_TOPOLOGY="$servers server replicas (2 CPUs each; driver uses $target); $workers workers (2 CPUs, 4 run slots and ${BENCH_PARALLEL_NODE_SLOTS:-1} extra node slots each); Postgres 18 (2 CPUs); mock servers (1 CPU each); Postgres max_connections=${BENCH_PG_MAX_CONNECTIONS:-100}; queue=${BENCH_QUEUE_BACKEND:-postgres}; events=${BENCH_EVENT_BUS:-auto}"

export BENCH_URL
BENCH_URL="http://$("${compose[@]}" port --index 1 server 8080)"
export BENCH_REPLICA_URLS
BENCH_REPLICA_URLS=$(
  for (( index=1; index<=servers; index++ )); do
    echo "http://$("${compose[@]}" port --index "$index" server 8080)"
  done | paste -sd ',' -
)
export BENCH_DATABASE_URL
BENCH_DATABASE_URL="postgres://bench:bench@$("${compose[@]}" port postgres 5432)/bench"
export BENCH_WORKER_CONTAINERS
BENCH_WORKER_CONTAINERS=$("${compose[@]}" ps -q worker | paste -sd ',' -)

export BENCH_WORKER_METRICS
BENCH_WORKER_METRICS=$(
  for (( index=1; index<=workers; index++ )); do
    echo "http://$("${compose[@]}" port --index "$index" worker 9091)/metrics"
  done | paste -sd ',' -
)
ready="$BENCH_URL/healthz"

if ! curl --silent --show-error --fail --max-time 5 --retry 30 --retry-all-errors --retry-delay 1 "$ready" >/dev/null; then
  echo "Benchmark API did not become ready: $ready" >&2
  exit 1
fi
if [[ ${BENCH_TRACE:-0} == 1 ]]; then
  echo "Benchmark Jaeger: http://$("${compose[@]}" port jaeger 16686)" >&2
fi

if [[ -z ${BENCH_MACHINE:-} ]]; then
  host_cpu=$(sysctl -n machdep.cpu.brand_string 2>/dev/null || true)
  host_cpu=${host_cpu:-$(uname -m)}
  docker_host=$(docker info --format '{{.OperatingSystem}}; {{.Architecture}}; {{.NCPU}} CPUs; {{.MemTotal}} bytes RAM')
  export BENCH_MACHINE
  BENCH_MACHINE="$(uname -s) $host_cpu; $docker_host"
fi

run() {
  local name=$1
  local suffix=$2
  local output=()
  shift 2
  if [[ -n "$out_file" ]]; then
    output=(--output "$out_file")
  elif [[ -n "$out_dir" ]]; then
    output=(--output "$out_dir/wormation-$name$suffix.json")
  fi
  "$driver" run "$name" "${output[@]}" "$@" "${args[@]}"
}

if [[ "$scenario" == all ]]; then
  run latency-small ""
  for clients in 10 100 500; do run throughput "-$clients" --clients "$clients"; done
  run fanout-items ""
  run fork-join ""
  run asymmetric-fork ""
  run wide-fork ""
  run wide-join ""
  run big-data-short ""
  run big-data ""
  run editor-page ""
  run wait-heavy ""
else
  run "$scenario" ""
fi
