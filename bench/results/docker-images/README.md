# Docker image build measurements

Plan 386 measures local builds through verification of all three images for
both CPUs. Track GHCR transfers, anonymous pulls and GitHub Release creation
separately. A cache hit alone cannot establish a release speedup.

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
