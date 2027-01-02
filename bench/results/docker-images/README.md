# Docker image build measurements

Plan 386 measures local builds through verification of all three images for
both CPUs. Track GHCR transfers, anonymous pulls and GitHub Release creation
separately. A cache hit alone cannot establish a release speedup.

## Release dependency cache (plan 510, 2027-01-01)

[v0.84.0](https://github.com/wormation/wormation/actions/runs/53137100688)
ran without a persistent release cache. Both jobs ran concurrently:

| Linux CPU | Build and verify | Native Cargo dependencies | Workspace libraries | Final Cargo build |
|---|---:|---:|---:|---:|
| AMD64 | 1,054 s | 535 s | 142 s | 264 s |
| ARM64 | 1,045 s | 507 s | 145 s | 287 s |

The last three columns use Cargo's elapsed times. The Wasm and UI stages
overlap the native build. The separate publish job took 92 seconds.

### Operating the cache

The `RELEASE_CACHE` Actions repository variable controls `images_publish.yml`:

| Value | Stable tag | Manual rehearsal on `main` |
|---|---|---|
| unset or `off` | Skip all cache transfers | Skip all cache transfers |
| `read` | Import if available | Import if available |
| `write` | Import; seed on a miss after verification | Import only |

Rehearse with `read` before enabling `write`. The current GHCR package
`wormation/wormation-buildcache` is public. Treat all exported layers as
public, including source files. Private storage would require a new package
with Actions access for this repository. Only trusted publishers may write:
BuildKit reuses executable code.
The native jobs have read access and the existing publish job copies the
verified layouts only after publishing the three indexes. The first eligible
tag seeds each missing CPU; check the next tag for `CACHED` on both
`cargo chef cook` lines. Local builds and the benchmark use separate paths.

Each `rust-<arch>-<hash>` tag identifies a Dockerfile and `cargo chef`
recipe. Different recipes cannot overwrite one another. BuildKit checks its
own layer keys too. The planner disables implicit test and example discovery
in workspace crates under `crates/`; it retains explicit targets. The audit
and application build use the original manifests. The exported cache includes
intermediate source layers, so keep secrets out of the Docker build context.

Cache artifacts expire after one day. During package maintenance remove
unused recipe versions from **wormation-buildcache** only, keeping the latest
working recipe for each CPU. For suspected corruption, set `RELEASE_CACHE`
to `off`, remove the affected cache version and re-enable `write` after
checking package access. A cache miss or failed transfer logs a warning;
the standard image, notice, restart and release checks remain mandatory.

### Reusing crates across recipe changes (2027-01-02)

An exact hit still imports the current key directly. On a miss, the release
builder tries one earlier stable tag: the highest version reachable from
`HEAD^`. It skips the fallback if external `Cargo.lock` records changed or
the Dockerfiles differ, except for the pinned transition from the v0.86.0
Dockerfile to the first version with cache mounts.

The builder reconstructs the earlier recipe from Git and verifies the OCI
layout for its CPU. A separate `seed-cargo` stage copies only the two Cargo
`target/` trees into a temporary mount. The current native and Wasm cooks
run with `--locked`. Cargo checks which artifacts are fresh. A missing or
incomplete seed leaves an ordinary cold build. Only a verified tag build
in `write` mode can export the current recipe's self-contained cache.

Look for `Seeding Cargo from`, `Cache seed:` and the **current** cooks'
`Compiling` lines. `CACHED` on the earlier cooks only proves the seed was
available. To replay locally, use an isolated v0.86.0 checkout with the
candidate Dockerfile and scripts, full tag history, `regctl` and a fresh
native `docker-container` builder selected via `BUILDX_BUILDER`. Run from
the checkout root:

```sh
PYTHONPATH=docker python3 - <<'PY'
import release_cache as cache
arch = "arm64"  # match the native builder
key, source = cache.restore(cache.ROOT, arch)
if not source:
    cache.seed(cache.ROOT, arch, key)
cache.build_target(arch, "release-deps", "--build-arg", cache.SEED_ARG,
                   "--progress", "plain", "--output", "type=cacheonly",
                   *(["--cache-from", source] if source else []))
PY
```

For a cold control, run only `build_target` on a separate fresh builder
with `source = None`. Keep both builders disposable and remove them after
the comparison. Production uses a fresh GitHub-hosted builder per CPU.

#### v0.85.0 → v0.86.0 replay

The [v0.86.0 release](https://github.com/wormation/wormation/actions/runs/53285280726)
added `wormation-engine` to `wormation-dashboards`. The recipe changed,
although all 912 external lockfile records stayed identical. Both hosted
jobs missed. With the candidate, separate Apple silicon builders produced
these local results using the v0.85.0 GHCR caches:

| Linux ARM64 | Cold `release-deps` | Seeded full Bake |
|---|---:|---:|
| Native cook: external `Compiling` lines | 717 | 0 |
| Wasm cook: external `Compiling` lines | 187 | 0 |
| Native cook: Cargo elapsed | 149 s | 8.68 s |
| Wasm cook: Cargo elapsed | 52.69 s | 6.07 s |

These are individual Cargo stages in different builds. The stages overlap.
Preparing the ARM64 seed from a previously downloaded 1,440,556,754-byte
cache took 32.8 s, excluding the GHCR transfer. The three-image Bake took
205.8 s. The images passed notice and restart checks, including v0.86.0
at `c4ece683`. A new builder imported the resulting 1,440,632,932-byte
cache and both dependency stages reported `CACHED`.

Another fresh builder used that export to seed a build with `float_roundtrip`
enabled on the Code plugin's `serde_json` dependency. The Wasm cook recompiled
`serde_json`, `wormation-plugin-sdk` and `boa_engine`. The native cook
reused all external crates. The original v0.85.0 → v0.86.0 replay on
emulated Linux AMD64 also produced zero external compilations in both
cooks.

#### First hosted fallback: v0.86.0 → v0.87.0

Compare [v0.86.0](https://github.com/wormation/wormation/actions/runs/53285280726)
with [v0.87.0](https://github.com/wormation/wormation/actions/runs/53312795213).
The new Dockerfile and `serde.workspace = true` in the worker changed the
key. Both runners imported `da28b2a9…` from v0.86.0 after missing `32ccae12…`.
Count `Compiling` lines without `(/src/` in the two current dependency
stages. Exclude preparation of the seed, application builds and cache export.

| Metric | AMD64 | ARM64 |
|---|---:|---:|
| External compilation lines, v0.86.0 → v0.87.0 | 906 → 0 | 904 → 0 |
| Build and verify including export, v0.86.0 → v0.87.0 | 17m21s → 14m39s | 17m20s → 8m24s |
| v0.87.0 exact lookup / seed including transfer | 8.7 s / 59.4 s | 8.4 s / 69.7 s |
| Seed bytes / exported bytes | 1,488,124,593 / 1,488,254,617 | 1,440,601,615 / 1,440,609,069 |
| Native / Wasm Cargo cook | 11.98 s / 3.78 s | 4.96 s / 2.26 s |
| Workspace libraries / final binaries | 3m58s / 6m28s | 1m49s / 3m03s |
| Cache export / separate artifact upload | 32.4 s / 9 s | 23.1 s / 11 s |

From workflow creation through image publication, elapsed time fell from
19m42s to 16m41s. The v0.87.0 publisher then downloaded both caches in
15 s and promoted them in 31 s. Through both installer checks, elapsed
time fell from 22m59s to 19m34s. Summed durations of successful jobs fell
from 41m59s to 29m51s. These observations confirm reuse across different
recipes. They do not establish the warm or cold budget against matched
disabled-cache runs.

### Reproducing the comparison

Apply the same candidate Dockerfile to isolated v0.83.0 and v0.84.0 trees.
For each tree, use an independent `docker-container` builder and run:

```sh
docker buildx build -f docker/Dockerfile --target release-recipe \
  --output type=local,dest=.wormation/recipe .
shasum -a 256 .wormation/recipe/recipe.json
```

Both trees produced the same recipe on Linux AMD64 (emulated) and ARM64
(native) on Apple silicon. On ARM64 the v0.83.0 native and Wasm dependency
stages took 121.7 s and 33.1 s on a clean builder. A loopback registry
round trip with `regctl` 0.12.0 restored the v0.83.0 cache on a separate
builder for v0.84.0. Both dependency stages reported `CACHED`.

A fresh ARM64 builder then ran the full v0.84.0 Bake group with `--pull`
and the restored cache on `server` and `worker`. Bake took 224.5 s, excluding
cache retrieval and runtime checks. Both cooks hit; the application compiled
from the new sources. All three images passed the notice checks. Start → Code
survived container recreation and both binaries reported v0.84.0 at `e45ed95b`.
The original local cache contained 1,595,003,506 compressed layer bytes.
A separate forced zstd recompression trial transferred 1,436,671,967 bytes
through the local registry. Production requests zstd level 1 for new layers
and lets BuildKit reuse existing compressed layers.

In a separate ARM64 profiling build, add `--timings` to both native
`cargo build` commands and export `/src/target/cargo-timings/` from the
`build` stage. The longest library units were integrations (47.3 s), nodes
(40.7 s) and plugin-host (37.5 s). The final build was dominated by the
server binary (75.7 s), MCP library (40.8 s) and worker binary (33.4 s).
These units overlap. Cargo did not isolate linker time for the binaries.

For hosted trials compare disabled, empty and previous-revision caches on
the same runner classes with matching base digests. Record three trials per
case, including cache export, artifact transfer and promotion, the slower
build job and elapsed time through image publication. Local transfer times
do not establish a GitHub Actions speedup.

## Starting point, 2026-12-24

The original amd64-only workflow reports these durations for “Build and verify
image notices before publication”. They come from different releases and
cache states, so they are context for future comparisons.

| GitHub Actions run | Build and check | Tag workflow including publication |
|---|---:|---:|
| [v0.60.0](https://github.com/wormation/wormation/actions/runs/51433065938) | 1,326 s | 1,391 s |
| [v0.61.0](https://github.com/wormation/wormation/actions/runs/51566720485) | 963 s | 1,032 s |
| [v0.62.0](https://github.com/wormation/wormation/actions/runs/51645078577) | 211 s | 275 s |

[CI on the v0.62.0 commit](https://github.com/wormation/wormation/actions/runs/51636352216)
started at 17:39:49 UTC. The amd64 image job waited until 18:11:16 for
Rust tests and finished at 18:35:29. The benchmark separately built two of
the same targets. Plan 386 removes the extra main-branch image job.
New version tags build on two native GitHub-hosted runners in parallel.
The CI benchmark continues to build its own two disposable images.
Use a manual run of `images_publish.yml` on main to measure both builds
and artifact transfer without publishing. Local archive reuse timings below
do not apply to a new tag workflow.

## Local checks, 2026-12-24

On Apple silicon (Node 26.8.1), five paired runs with warm dependencies
produced the same two inventories as the individual commands. The tests
alternated execution order. Other build work ran on the machine, so these
numbers describe the license step only.

| Audit | Elapsed seconds | Median |
|---|---|---:|
| Separate `--target amd64` and `--target arm64` | 8.96, 6.30, 6.35, 6.77, 6.66 | 6.66 s |
| Shared `--target both` | 4.48, 4.38, 4.34, 4.68, 4.89 | 4.48 s |

This reduced median elapsed time by 33%. Reproduce from a checkout with
locked Cargo and pnpm dependencies installed:

```sh
time (node scripts/licenses/generate.mjs --check --target amd64 &&
      node scripts/licenses/generate.mjs --check --target arm64)
time node scripts/licenses/generate.mjs --check --target both
```

The local release rehearsal used the v0.62.0 source base with the new
packaging changes in the working tree, Docker 29.8.2 and Buildx 0.37.2.
The three amd64 archives totaled 273,707,008 bytes and the arm64 archives
278,199,296 bytes. Both sets passed image and HTTP notice checks. The local
registry served all six by digest under three versioned indexes. An ARM64
rebuild after changelog and guide edits preserved the worker and UI manifest
digests and hit the Wasm, dependency fetch and UI bundle caches. The amd64
build ran under emulation; timings across architectures are not comparable.

### Local preparation

In an isolated repository without remotes, `just images-prepare v0.62.0`
completed in 679.0 s, including the two Start → Code runs. The local test
tag identified the packaging changes in that repository only. This was
a single trial with cached dependency layers, concurrent work and a new
source revision. The final Rust build stages took 196.8 s on native ARM64
and 315.7 s on emulated amd64. These are the largest measured costs.
The six saved archives totaled 551,907,328 bytes. No GitHub service was
required to authenticate or retain the set.

### Repeating preparation for the same tag

Three pairs used the same local test commit, warmed BuildKit cache, Docker
engine and base images. Each pair used an empty archive directory for the
first call, then its verified output for the second. Timings cover the
Python preparation command, excluding `just` startup and publication.

| Path | Elapsed seconds | Median |
|---|---|---:|
| Warm Bake, license checks, load and two stack runs | 87.420, 104.987, 90.069 | 90.069 s |
| Recheck tag, checkout, records and six archive hashes | 0.383, 0.432, 0.396 | 0.396 s |

The ratio of medians was **227.4× for repeat preparation**. All three pairs
produced the same six manifest and config digests. Reuse skips Bake, base
refresh, compilation, license generation and smoke tests because the same
archives already passed them. This comparison does not measure a compiler,
changed-source build or end-to-end release speedup. The final set also
passed digest uploads, three index merges and six anonymous pulls against
a loopback registry. GitHub operations were simulated.

### Worker edits and shared platform layers

The next experiment isolated the native ARM64 `build` target. Each pair
added the same new comment to `crates/worker/src/lib.rs` and changed the
40-character build revision. The source otherwise matched the v0.62.0
checkout with the packaging changes. The baseline copied the workspace
after `cargo chef cook` and compiled both binaries together. The candidate
also cached the workspace libraries before copying the real server and
worker sources. Both started with warm dependency layers. Times include
BuildKit planning and compilation, excluding runtime packaging and tests.

| Worker edit | Trial 1 | Trial 2 | Trial 3 | Median |
|---|---:|---:|---:|---:|
| Before library layer | 143.607 s | 127.796 s | 121.755 s | 127.796 s |
| After library layer | 115.262 s | 106.348 s | 106.788 s | 106.788 s |

Median elapsed time fell **16.4%**. Cargo rebuilt five workspace crates
instead of twenty. The first preparation of the new layer took 154.592 s
including the binaries; the table excludes that one-time warmup. A cold
build comparison still needs empty builders. Other work ran on this machine.

To repeat in an isolated checkout, prime each variant, then alternate order
and change the comment and `REV` for each pair. The baseline uses the same
Dockerfile with the library compilation and split source copies replaced by
`COPY --from=workspace /src/ ./` after the native `cargo chef cook` step.

```sh
time docker buildx build --platform linux/arm64 --target build \
  --output type=cacheonly --progress plain --build-arg WORMATION_BUILD_COMMIT="$REV" \
  -f "$DOCKERFILE" .
```

In separate cache checks, a UI edit with the revision fixed reused both
Rust build layers. A worker edit reused the Wasm build, Vite bundle and UI
typecheck across platforms. Both nginx images served the same `index.html`
and carried different, correct SHA-256 values for the target notices. A
deliberately stale ARM64 license pin failed even on the amd64 export.
Appending a comment to each lockfile in turn invalidated the generated
inventory and stopped the build with `Stale third-party-licenses.json`.
One remaining cost: the notice stage runs `cargo fetch` after the pnpm
install, so changing only `pnpm-lock.yaml` repeated that fetch (10.5 s
in the invalidation trial).

The final isolated preparation with `CHECK_RESTART=1` took 714.9 s. Both
CPUs ran Start → Code, retained the run after recreation and reported the
expected server and worker commit. Inspection of the six archives found a
single Wasm digest across both binaries and CPUs, the same UI entry page,
and matching independently generated notices for each CPU. A repeat through
`just images-prepare` verified the saved set in 0.474 s. The extra restart
checks and different cache state preclude comparison to the earlier 679 s run.

## Reproduce

Use an isolated, clean checkout of a local release tag with the workspace
dependencies installed and a Docker engine capable of running both CPUs.
No registry credentials or GitHub Actions run is required. Set `TAG` to
the checked-out version. Use a fresh checkout for each preparation pair.

```sh
git rev-parse HEAD
docker info --format '{{.Architecture}}'
docker buildx version
time env BUILDKIT_PROGRESS=plain just images-prepare "$TAG"
du -sh .wormation/images/*
time just images-prepare "$TAG"
```

The second preparation checks the original six archives without rebuilding
or rerunning the stack. Compare cold builders and builders warmed on the parent
revision independently with `time just images all`, using worker-only, UI-only
and lockfile edits. Hold host, emulation, base digests, tools and checks constant
within a pair. Record at least three pairs per case. Divide the baseline
median elapsed time by the candidate median; retain CPU time, cache bytes
and BuildKit stage timings alongside the ratio. A 100× result requires a
matched median at most 1% of baseline. Label archive reuse separately.

For local verification use `python3 -m unittest discover -s docker`. To include
the registry round trip, point `TEST_IMAGE_REGISTRY` at a disposable
`127.0.0.1:PORT` registry with `gh` installed and `regctl` 0.12.0 configured
for its transport. The test substitutes local Git and GitHub responses.
The test builds six small fixture images, pushes them by digest, creates
the three indexes, pulls both CPU variants and retries publication. It uses
unique repositories and leaves the registry data for inspection.
