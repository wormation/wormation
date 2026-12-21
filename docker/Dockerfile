# Builds the Rust binaries. Targets: `server`, `worker`.
#   docker build -f docker/Dockerfile --target server -t wormation-server .
FROM lukemathwalker/cargo-chef:0.1.78-rust-1-slim@sha256:3f738fc5769f300a57a09a4541475e0c65e1f0cdae1918ddc03e12723382fc66 AS chef
WORKDIR /src

FROM chef AS workspace
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY examples/node-smoke-tests/*.json examples/node-smoke-tests/
COPY docs/modules/development/pages docs/modules/development/pages
COPY docs/modules/setup/pages docs/modules/setup/pages
COPY docs/modules/ai/pages docs/modules/ai/pages
COPY proto proto
COPY examples/plugins/code examples/plugins/code
COPY examples/plugins/hello examples/plugins/hello

FROM workspace AS planner
RUN cargo chef prepare

# One target-specific notice build for all runtimes, including standalone UI builds.
FROM node:24-slim AS node
FROM chef AS notice-deps
COPY --from=node /usr/local/bin/node /usr/local/bin/
COPY --from=node /usr/local/lib/node_modules/corepack /usr/local/lib/node_modules/corepack
RUN node /usr/local/lib/node_modules/corepack/dist/corepack.js enable --install-directory /usr/local/bin pnpm
COPY package.json pnpm-workspace.yaml pnpm-lock.yaml ./
COPY admin-ui/package.json admin-ui/
COPY docs/package.json docs/
RUN pnpm install --frozen-lockfile --filter @wormation/admin-ui
COPY --from=workspace /src/ ./
RUN cargo fetch --locked

FROM notice-deps AS notices
COPY LICENSE ./
COPY scripts/licenses scripts/licenses
COPY admin-ui admin-ui
ARG TARGETARCH
RUN node scripts/licenses/generate.mjs --target "$TARGETARCH" --out /notices --check --bundle

FROM scratch AS notice-export
COPY --from=notices /notices/ /

FROM notices AS ui-build
COPY docs/modules/tutorials/attachments docs/modules/tutorials/attachments
COPY examples/node-smoke-tests/fixtures/*.json examples/node-smoke-tests/fixtures/
RUN pnpm -C admin-ui typecheck

# Keep dependencies in ordinary layers: cache mounts aren't exported to GHA.
FROM chef AS wasm
RUN rustup target add wasm32-wasip2
COPY --from=planner /src/recipe.json .
RUN cargo chef cook --release --locked --target wasm32-wasip2 -p wormation-code-plugin
# Only these workspace members participate in the guest build.
COPY Cargo.toml Cargo.lock ./
COPY crates/expr crates/expr
COPY examples/plugins/code examples/plugins/code
RUN cargo build --release --locked --target wasm32-wasip2 -p wormation-code-plugin

FROM chef AS build
COPY --from=planner /src/recipe.json .
RUN cargo chef cook --release --locked -p wormation-server -p wormation-worker
COPY --from=workspace /src/ ./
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
COPY --from=notices /notices/THIRD_PARTY_LICENSES.txt /licenses/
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
COPY --from=notices /notices/THIRD_PARTY_LICENSES.txt /licenses/
