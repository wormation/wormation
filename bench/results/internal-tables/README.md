# Internal table lookups

Use an idle PostgreSQL 17 or 18 instance, a role with `CREATEDB` and a fresh
data directory per major. From the repository root, set `DATABASE_URL` and run:

```sh
just target-check
WORMATION_INDEX_BENCH=1 CARGO_INCREMENTAL=0 cargo test -p wormation-db --test internal_tables selective_lookup_benchmark -- --ignored --nocapture
```

The test seeds 100,000 rows, runs `ANALYZE` and times the shared grid and
Select Rows `list_rows` path with limits 50 and 100. Each query gets five
warmups and 30 measured calls on one connection. It prints JSON `EXPLAIN
(ANALYZE, BUFFERS)` for the corresponding ordered physical lookup without
planner overrides. Each indexed case must use a managed index, touch fewer
shared blocks (hits plus reads) and reduce p95. A rolled-back 5,000-row SQL
insert measures physical write overhead without application or network batching.

Local Docker, Alpine images, 2026-12-21. Each pair is baseline → Standard.
Compare within one PostgreSQL major. Timing includes database round trips.

| PostgreSQL | Lookup | p95 µs, 50 | p95 µs, 100 | Shared blocks, 50 / 100 |
|---|---|---:|---:|---|
| 17 | URL | 6549 → 272 | 6682 → 271 | 1528 → 2 / 1528 → 2 |
| 17 | Mixed-case text | 16662 → 265 | 26212 → 301 | 2245 → 2 / 2245 → 2 |
| 17 | Three dates | 27278 → 372 | 26961 → 419 | 1534 → 4 / 1528 → 4 |
| 18 | URL | 9748 → 348 | 6053 → 776 | 1528 → 2 / 1528 → 2 |
| 18 | Mixed-case text | 19179 → 305 | 26706 → 458 | 2245 → 2 / 2245 → 2 |
| 18 | Three dates | 25347 → 1058 | 24994 → 442 | 1528 → 4 / 1528 → 4 |

Building all three indexes took 157 ms on 17 and 193 ms on 18. They occupied
15,204,352 bytes on each. Insert throughput in rows/s went from 93,906 to
77,581 on 17 and from 100,967 to 69,933 on 18.
