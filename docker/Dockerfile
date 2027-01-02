# Build targets: `server`, `worker`, `admin-ui`.
#   docker build -f docker/Dockerfile --target server -t wormation-server .
ARG CHEF_IMAGE=lukemathwalker/cargo-chef:0.1.78-rust-1-slim@sha256:3f738fc5769f300a57a09a4541475e0c65e1f0cdae1918ddc03e12723382fc66
# Planning, Wasm and static web assets are portable. Run their tools on the
# builder CPU and share these layers between both Linux image variants.
FROM --platform=$BUILDPLATFORM ${CHEF_IMAGE} AS chef
WORKDIR /src

FROM chef AS workspace
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY examples/node-smoke-tests/*.json examples/node-smoke-tests/
# Only pages embedded by crates/mcp/src/library.rs affect the Rust binaries.
COPY docs/modules/development/pages/versioning.adoc docs/modules/development/pages/editor-tools.adoc docs/modules/development/pages/error-handling.adoc docs/modules/development/pages/
COPY docs/modules/setup/pages/credentials.adoc docs/modules/setup/pages/
COPY docs/modules/ai/pages/ai-agents.adoc docs/modules/ai/pages/
COPY proto proto
COPY examples/plugins/code examples/plugins/code
COPY examples/plugins/hello examples/plugins/hello

FROM workspace AS planner
# Only change Cargo's discovery in the planner. Explicit targets, the license
# inventory and the real build still use the checked-in workspace.
RUN for manifest in crates/*/Cargo.toml; do \
        for key in autotests autoexamples; do \
            grep -q "^${key}[[:space:]]*=" "$manifest" || \
                sed -i "/^\[package\]$/a ${key} = false" "$manifest" || exit 1; \
        done; \
    done && cargo chef prepare

FROM scratch AS release-recipe
COPY --from=planner /src/recipe.json /

# Fetch and audit the locked graph without invalidating the UI for Rust edits.
# Preserve Cargo's auto-discovered target names, with empty source placeholders.
FROM workspace AS manifests
RUN mkdir /tmp/graph && \
    find Cargo.* crates examples/plugins -type f \( -name Cargo.toml -o -name Cargo.lock \) \
      -exec cp --parents -t /tmp/graph {} + && \
    find crates examples/plugins -type f \( -path '*/src/main.rs' -o -path '*/src/lib.rs' \
      -o -path '*/src/bin/*.rs' -o -path '*/benches/*.rs' -o -path '*/tests/*.rs' -o -name build.rs \) \
      -exec sh -c 'for f do mkdir -p "/tmp/graph/${f%/*}"; touch "/tmp/graph/$f"; done' sh {} +

# One native Vite graph, with separate license inventories for each runtime.
FROM --platform=$BUILDPLATFORM node:24-slim AS node
FROM chef AS notice-deps
COPY --from=node /usr/local/bin/node /usr/local/bin/
COPY --from=node /usr/local/lib/node_modules/corepack /usr/local/lib/node_modules/corepack
RUN node /usr/local/lib/node_modules/corepack/dist/corepack.js enable --install-directory /usr/local/bin pnpm
COPY package.json pnpm-workspace.yaml pnpm-lock.yaml ./
COPY admin-ui/package.json admin-ui/
COPY docs/package.json docs/
RUN pnpm install --frozen-lockfile --filter @wormation/admin-ui
COPY --from=manifests /tmp/graph/ ./
RUN cargo fetch --locked

FROM notice-deps AS notices
COPY LICENSE ./
COPY scripts/licenses scripts/licenses
COPY admin-ui admin-ui
RUN node scripts/licenses/generate.mjs --target both --out /notices --check --bundle

FROM scratch AS notice-export
ARG TARGETARCH
COPY --from=notices /notices/${TARGETARCH}/ /

FROM notices AS ui-build
COPY docs/modules/tutorials/attachments docs/modules/tutorials/attachments
COPY examples/node-smoke-tests/*.json examples/node-smoke-tests/
COPY examples/node-smoke-tests/fixtures/*.json examples/node-smoke-tests/fixtures/
RUN pnpm -C admin-ui typecheck

# Keep dependencies in reusable BuildKit layers.
FROM chef AS wasm-deps
RUN rustup target add wasm32-wasip2
COPY --from=planner /src/recipe.json .
ARG RELEASE_CARGO_SEED=0
RUN --mount=type=cache,id=wormation-release-seed,target=/seed \
    if [ "$RELEASE_CARGO_SEED" = 1 ] && [ -f /seed/ready ] && [ -d /seed/wasm ]; then \
        (cp -a /seed/wasm target || rm -rf target) && rm -rf /seed/wasm; \
    fi && \
    cargo chef cook --release --locked --target wasm32-wasip2 -p wormation-code-plugin

FROM wasm-deps AS wasm
# Only these workspace members participate in the guest build.
COPY Cargo.toml Cargo.lock ./
COPY crates/expr crates/expr
COPY examples/plugins/code examples/plugins/code
RUN cargo build --release --locked --target wasm32-wasip2 -p wormation-code-plugin

FROM ${CHEF_IMAGE} AS native-deps
WORKDIR /src
COPY --from=planner /src/recipe.json .
# The optional seed contains only compiled artifacts. Cargo checks the new
# graph and the resulting layer must work on its own on the next runner.
ARG RELEASE_CARGO_SEED=0
RUN --mount=type=cache,id=wormation-release-seed,target=/seed \
    if [ "$RELEASE_CARGO_SEED" = 1 ] && [ -f /seed/ready ] && [ -d /seed/native ]; then \
        (cp -a /seed/native target || rm -rf target) && rm -rf /seed/native; \
    fi && \
    cargo chef cook --release --locked -p wormation-server -p wormation-worker

# Export both dependency graphs from the same builder, without compiling
# the application or running a second license/UI build.
FROM scratch AS release-deps
COPY --from=native-deps /src/recipe.json /native.json
COPY --from=wasm-deps /src/recipe.json /wasm.json

FROM native-deps AS build
# Compile the workspace libraries before the two crates that embed the Git
# revision. Cargo Chef supplies a temporary worker library; discard it before
# copying the real sources so even older checkout timestamps are safe.
COPY --from=workspace --exclude=crates/server --exclude=crates/worker /src/ ./
RUN cargo build --release --locked -p wormation-server -p wormation-worker --lib && \
    cargo clean --release -p wormation-worker && rm -rf crates/server crates/worker
COPY --from=workspace /src/crates/server crates/server
COPY --from=workspace /src/crates/worker crates/worker
COPY CHANGELOG.md ./
ENV WORMATION_REQUIRE_CHANGELOG=true
ARG WORMATION_BUILD_COMMIT
RUN cargo build --release --locked -p wormation-server -p wormation-worker

FROM debian:trixie-slim AS runtime
ENV XDG_CACHE_HOME=/tmp/wormation-cache
ENV WORMATION_CODE_COMPONENT=/usr/local/share/wormation/code.wasm
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 wormation
COPY --from=wasm /src/target/wasm32-wasip2/release/wormation_code_plugin.wasm /usr/local/share/wormation/code.wasm
COPY LICENSE /licenses/
ARG TARGETARCH
COPY --from=notices /notices/${TARGETARCH}/THIRD_PARTY_LICENSES.txt /licenses/
USER wormation

FROM runtime AS server
COPY --from=build /src/target/release/wormation-server /usr/local/bin/
EXPOSE 8080
ENTRYPOINT ["wormation-server"]

FROM runtime AS worker
COPY --from=build /src/target/release/wormation-worker /usr/local/bin/
ENTRYPOINT ["wormation-worker"]

FROM nginx:1-alpine AS admin-ui
ENV WORMATION_API_UPSTREAM=server:8080
COPY docker/nginx.conf /etc/nginx/templates/default.conf.template
COPY --from=ui-build /src/admin-ui/dist /usr/share/nginx/html
COPY LICENSE /licenses/
ARG TARGETARCH
COPY --from=notices /notices/${TARGETARCH}/ /usr/share/nginx/html/licenses/
COPY --from=notices /notices/${TARGETARCH}/THIRD_PARTY_LICENSES.txt /licenses/
