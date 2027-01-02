# Public catalog lookup

Run `just dev-deps` and `just bench cache-lookup`. Set `BENCH_CACHE_RUNS`
to 1–400 (default 100). The report goes to `target/bench-results/cache-lookup.json`
unless `--output` supplies a path. Run against an idle development PostgreSQL
instance: WAL measurements include activity in other databases on that server.
Set `BENCH_CACHE_TAIL` to 0–100 to append that many pass-through nodes to
each workflow and sample memory at different flow lengths.

The benchmark runs the worker test binary with its own SQLx database and
an in-process catalog fixture. It never contacts an external catalog or
changes production DNS policy. One request at a time goes through enqueue,
claim, execution, output verification and completion. Two worker labels
alternate in the same process. Each batch contains three orders (A, B, A)
with different quantities. A product contains its ID and a 512-byte
description. The mixed case seeds B and the warm case seeds both. Seeding
and clearing are outside the timed interval.

The direct baseline prepares a request for every item. The KV baseline
reads each distinct product key with Full result, branches on `found`,
fetches missing products and writes with a one-hour expiry. It maps each
value back to the original order by SKU. Both baselines combine this logic
in a test node so extra mapping and branch checkpoints do not inflate
their costs. Cache uses the production frame and checkpoint path with the
same test transport. The comparison measures local overhead; the fixture
adds no simulated network delay. An actual catalog's latency and rate
limits determine the benefit of avoiding calls.

Each row reports request count, median and 99th percentile latency,
throughput over timed intervals, PostgreSQL WAL bytes and the largest
worker process RSS sample after a batch. RSS includes the test runtime
and allocator retention. The harness asserts the exact number of requests
and checks product and quantity at every output position.

## Local sample, 2027-01-02

Apple Silicon, debug worker test binary, development PostgreSQL, concurrency
one, 100 measured batches per row. Browser tests were active during this
sample. Treat the WAL and latency figures as indicative.

| Variant | State | Calls | p50 ms | p99 ms | Runs/s | WAL bytes | Max sampled RSS KiB |
|---|---|---:|---:|---:|---:|---:|---:|
| Direct | Cold | 300 | 13.34 | 43.41 | 67.69 | 1,471,816 | 36,848 |
| Direct | Mixed | 300 | 12.77 | 28.02 | 74.10 | 1,220,720 | 37,056 |
| Direct | Warm | 300 | 12.82 | 30.28 | 70.99 | 1,211,936 | 37,056 |
| KV | Cold | 200 | 15.02 | 26.38 | 62.47 | 1,383,512 | 37,536 |
| KV | Mixed | 100 | 14.00 | 20.85 | 69.14 | 1,313,720 | 37,584 |
| KV | Warm | 0 | 12.31 | 19.53 | 78.19 | 1,221,232 | 37,584 |
| Cache | Cold | 200 | 18.09 | 61.13 | 51.30 | 1,637,184 | 38,800 |
| Cache | Mixed | 100 | 15.56 | 23.74 | 61.64 | 1,572,080 | 38,848 |
| Cache | Warm | 0 | 16.18 | 24.74 | 60.60 | 1,385,984 | 38,848 |

Both reuse strategies eliminated all 300 calls on warm repeats. Cache added
3.37 ms to the median warm batch versus direct lookup with the in-process
fixture. Cache still prepares the requests, verifies the live revision,
reads PostgreSQL and checkpoints counts on a hit. Misses also check quotas
and write results. The test does not isolate those costs individually.
There is one queue claim per batch in each variant and no child dispatch.

With `BENCH_CACHE_TAIL=32 BENCH_CACHE_RUNS=8`, the largest Cache RSS sample
was 38,976 KiB, 128 KiB above the short-flow sample. Warm calls stayed at
zero. This is a check for retained data after a batch; sampling cannot
rule out transient allocations during a request.
