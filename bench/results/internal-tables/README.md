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

## Sorting (361)

```sh
WORMATION_SORT_BENCH=1 CARGO_INCREMENTAL=0 cargo test -p wormation-db --test internal_tables sort_benchmark -- --ignored --nocapture
```

100,000 rows with a mixed-case text column and an integer column holding 50,000
distinct values. Each query reads 100 rows through `list_rows` with five warmups
and 30 measured calls. The deep page continues from the middle of the table.
Measured on 2026-12-24 with local Alpine containers and tmpfs storage, on a
machine with other work running, so treat small differences as noise.

p95 in ms, first page / deep page:

| Order | 17, no index | 17, Standard | 18, no index | 18, Standard |
|---|---:|---:|---:|---:|
| Append order | 1.6 / 2.7 | 1.2 / 1.2 | 1.6 / 1.4 | 5.0 / 5.3 |
| Number, ascending | 49.0 / 28.3 | 1.5 / 16.8 | 41.4 / 24.3 | 7.2 / 43.6 |
| Number, descending | 53.0 / 23.8 | 41.4 / 23.7 | 77.6 / 24.2 | 51.9 / 28.6 |
| Text, ascending | 78.8 / 81.4 | 84.1 / 77.7 | 78.7 / 105.9 | 107.2 / 94.4 |

A Standard index serves only the first pages of an ascending sort on a number or
date (104 blocks instead of 1,592). Descending order needs a sort because ties
keep append order, and text sorts by a collated prefix that no managed index
covers. Those queries scan the table and keep only the requested rows, which
stays well below the 10-second statement timeout. Append order generates the
same SQL as before this change.

## Collections (331)

The current fixture adds a Tags column and a fourth index (GIN). Each row
has one of 1,000 groups and a distinct item tag. The overlap query looks for
two item tags, while containment requires both a group and an item tag.
All ten ordered lookups used managed indexes on each major. Both membership
plans used a bitmap index scan and touched eight blocks, down from 2,205.

| PostgreSQL | Lookup | p95 µs, 50 | p95 µs, 100 |
|---|---|---:|---:|
| 17 | Contains any | 11369 → 361 | 11229 → 376 |
| 17 | Contains all | 8599 → 349 | 8684 → 348 |
| 18 | Contains any | 9943 → 385 | 10329 → 470 |
| 18 | Contains all | 7087 → 333 | 7303 → 324 |

Building the four indexes took 280 ms on 17 and 497 ms on 18. They occupied
23,085,056 bytes on each. Insert throughput in rows/s went from 104,835 to
78,024 on 17 and from 103,743 to 69,950 on 18.

The distribution matters. In an initial 17 run with only 100 groups, the
planner estimated 888 matches for a two-item overlap and chose the ordered
position index, scanning 100,000 rows. With 1,000 groups the literal plan
used GIN, but a reused generic plan still cost 14,472 µs at p95 for limit 50.
Membership queries now avoid caching that prepared statement so the planner
can cost the actual array. The measurements above include replanning.
PostgreSQL still chooses the access path; common tags and negative filters
may require a scan.

## Scalar baseline (329)

The following measurements used the original three-column fixture at
`793f7fce`, before adding the Tags column.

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
