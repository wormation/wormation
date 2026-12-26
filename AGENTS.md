# Wormation — Agent Guide

Wormation is a low-code automation platform. A Rust control-plane **server** stores and schedules flows, Rust **workers** run flows as DAG pipelines, and a Vue 3 + Vite **Admin UI** is used to build and monitor them. PostgreSQL is both the system of record and the job queue.

**Goal:** fast, scalable workflow automation. Prefer designs that scale horizontally (more workers, more server replicas) and keep per-run memory flat; treat throughput and latency as features.

**AI first:** AI is a core capability, not an add-on. Wormation must expose an MCP server so AI agents can discover, build, run and inspect flows; the product itself gets AI features (e.g. assisted flow building and debugging in the Admin UI); and the node set includes AI nodes (LLM calls, agents with tools, embeddings and similar).

See `bench/results/run-trace/README.md` for the gates on default detailed trace capture.

## Spec-driven development

Use the [spec-driven-development skill](.agents/skills/spec-driven-development/SKILL.md) before starting a non-trivial feature or working on an existing numbered plan. The roadmap and plans live in the separate Git repository at `../specs` relative to this repository root; start with `../specs/AGENTS.md`.

## Architecture Overview

### Components & Layout
```text
.
├── AGENTS.md                 # Project & architecture overview (keep compact)
├── Cargo.toml                # Cargo workspace root (shared deps in [workspace.dependencies])
├── justfile                  # Single entry point for all dev tasks
├── buf.yaml / buf.gen.yaml   # Proto lint config / TS client generation
├── pnpm-workspace.yaml       # JS workspace: admin-ui, docs
├── crates/
│   ├── app/                  # Shared flow and run use cases
│   ├── ai/                   # AI provider clients, tool messages and worker runtime contract
│   ├── assistant/            # Editor context and draft proposals
│   ├── mcp/                  # Streamable HTTP server adapter and optional stdio bridge
│   ├── server/               # wormation-server: tonic gRPC (+tonic-web) on axum, webhooks
│   ├── worker/               # wormation-worker: claims runs from Postgres, executes DAGs
│   ├── api-proto/            # Shared Rust gRPC client and server bindings generated from proto/
│   ├── observability/        # Shared OTLP traces and Prometheus metrics
│   ├── bench/                # wormation-bench: benchmark client and result comparison
│   ├── engine/               # Shared flow model: DAG, ports, validation (NodeCatalog)
│   ├── expr/                 # {{ $json.path }} templates and structured conditions
│   ├── auth/                 # Argon2 passwords, bearer-token sessions, login rate limit
│   ├── credentials/          # Sealed credential fields, type descriptors and OAuth grants
│   ├── triggers/             # Webhook configuration, response contract and cron schedules
│   ├── queue/                # Dispatch, broker leases, event buses and execution payload adapters
│   ├── db/                   # sqlx repositories, queue primitives
│   │   └── migrations/       # sqlx migrations (single source of schema truth)
│   ├── nodes/                # Node trait, descriptors, registry, built-in nodes
│   └── plugin-host/          # Sandboxed Wasmtime runtime and host functions for custom nodes
├── proto/wormation/v1/      # Protobuf API: auth, flow, run services
├── admin-ui/                 # Vue 3 + Vite + TS, shadcn-vue/Reka UI, Tailwind, Vue Flow, Pinia
│   └── src/gen/              # Generated TS client (buf, committed)
├── docker/                   # Dockerfiles, nginx.conf, compose.yml (dev Postgres + `stack` profile)
├── bench/                    # Benchmark Compose configuration and measured baselines
└── docs/                     # Antora documentation site (`just docs`)
    └── supplemental-ui/      # muench.dev theme + Mermaid extensions (vendored, do not edit here)
```

### Runtime topology
```text
Admin UI ──gRPC-Web──▶ server ◀── webhooks / event sources (MQTT, Kafka, mail, files)
                         │ enqueue runs, cron, triggers (optional broker relay)
                         ▼
                     PostgreSQL  (flows, runs, node_runs, credentials, job queue)
                         ▲
                         │ claim jobs (FOR UPDATE SKIP LOCKED), persist node results
                      worker × N  ──▶ built-in Rust nodes / WASM plugin nodes (wasmtime)
```

## Key Design Decisions

- **Modular crates:** The Rust side is a Cargo workspace of focused crates under `crates/`, and the `server` and `worker` binaries stay thin: they parse config, wire things together and run. Put domain logic in library crates (`engine`, `db`, `nodes`, `plugin-host`) that both binaries can share. A new feature area, such as triggers, auth, the plugin host or credentials, gets its own `crates/<name>` library crate instead of growing `server/src`. Library crates must not depend on the binaries, and dependencies point one way only, from the binaries down (`server`/`worker` → `db` → `engine`, and `server`/`worker` → `nodes`). Declare every external dependency once in the root `[workspace.dependencies]` and reference it with `x.workspace = true`; reference internal crates the same way.
- **API:** The Admin UI talks only gRPC-Web. Protobuf in `proto/` is the contract. Rust code is generated at compile time by `crates/api-proto/build.rs` (protox + tonic-prost-build, so no `protoc` is needed). The TS client (protobuf-es v2, which includes the Connect service descriptors) is generated by `just proto` into `admin-ui/src/gen`. The UI calls it through `createGrpcWebTransport` from `@connectrpc/connect-web`. The tonic `Routes` become an axum router with the `auth::require_auth` middleware inside the `GrpcWebLayer`, merged with the plain axum routes (`/healthz`, `/metrics`, `/hooks/{flow_id}`). In dev, Vite proxies `/wormation.v1.*` to `:8080`; in Docker, nginx does. Never hand-edit generated code; change the `.proto` file and regenerate. Call the API by hand with `admin-ui/node_modules/.bin/buf curl --protocol grpcweb --schema proto http://localhost:8080/wormation.v1.FlowService/ListNodeTypes`.
- **Job queue:** PostgreSQL is the default (`LISTEN/NOTIFY`, polling and `dispatch_next_run`). External Redis/Valkey or Kafka dispatch uses a transactional outbox and the indexed `claim_by_id` fence. Keep durable claim and retry semantics in `crates/db/src/queue.rs` and transport/lease logic in `crates/queue`. Status messages contain only run IDs. See `docs/modules/setup/pages/queue-backends.adoc`. The server applies migrations on startup.
- **Flow model:** A flow is a DAG with at least one trigger root. Each run selects one trigger (`runs.trigger_node`) and skips the others. Data flows as lists of items (JSON objects) over named ports: `Edge { from, from_port, to, to_port }`, with `main` as the default port (If: `true`/`false`; Switch: `0..n`/`fallback`; Merge inputs `input1`/`input2`, one edge each). Items on several edges into `main` are concatenated. Steps receiving no items are recorded as `skipped`; disabled steps are also `skipped` and can carry pass-through output on their `main` or first declared non-error port. Status and per-port item counts live in `node_runs`, items in `node_run_outputs` (one row per non-empty port), so a re-claimed run skips completed nodes (`crates/worker/src/executor.rs`). Validation (`FlowDefinition::validate` with the node registry as `NodeCatalog`) lives in `crates/engine` and runs on save, on start and in the worker. Flows are stored as `FlowDefinition` JSON in `flows.definition`; every run executes its own snapshot in `runs.definition`, which is how the editor executes unsaved canvases.
- **Low-memory execution:** The worker holds only what the current node needs, meaning its input assembled from its predecessors' persisted outputs, and writes each node's output to `node_runs` before it moves on. Do not add caches or run-wide state that grow with the size of the flow or its data. When a developer debugs a flow in an interactive session, the server and the Admin UI lazy-load per-node input and output from `node_runs` on demand, for example when a node is selected, instead of streaming or returning the whole run's data at once.
- **Nodes:** Core nodes implement the `wormation_nodes::Node` trait (`descriptor()`, optional config-dependent `output_ports()`, `execute()` returning `NodeResult`) and are registered in `Registry::with_builtins(&BuiltinOptions)`. Descriptors supply `config_schema` via `ListNodeTypes` for editor forms; mark fields that accept expressions with `expression: true`. `crates/expr` provides bounded operators, literals and a fixed function library; do not evaluate scripts in expressions. Long waits and backoffs suspend the run with `run_after`. Shell Execute (`core.shell`) is unsandboxed and disabled unless `WORMATION_ENABLE_SHELL_NODE=true` on server and workers; `WORMATION_HTTP_ALLOW_PRIVATE_NETWORKS=false` blocks private targets for HTTP Request. Wasmtime uses `wit/node.wit` from the pinned `wormation/plugin-sdk` repository. The host capabilities and limits are described in `docs/modules/marketplace/pages/plugins.adoc`.
- **Triggers:** Manual runs (`RunService.StartRun`), webhooks and cron use `queue::enqueue`. Active flows keep production triggers in `trigger_registrations`. The cron scheduler enqueues and advances a schedule in one Postgres transaction under a shared advisory lock. Webhook responses use `run_events`; one-use editor test listeners are shared across server replicas through Postgres. MQTT, Kafka, email and file triggers are planned.
- **Tenancy & auth:** The system is multi-tenant. Every tenant-owned table carries `tenant_id`, and every query must be scoped by it. Local users (argon2id, `crates/auth`) log in with `AuthService.Login` and get an opaque bearer token (only its SHA-256 is stored in `sessions`, 7-day sliding expiry). `auth::require_auth` rejects every gRPC call without a valid token except `Login` and health; handlers read the caller with `auth::principal(&req)` / `auth::tenant(&req)`. The first user comes from `WORMATION_BOOTSTRAP_ADMIN_EMAIL`/`_PASSWORD` or `wormation-server user create`. OIDC is planned as a second way to obtain a `Principal`. Credentials are stored encrypted, and only workers decrypt them at execution time.
- **Tenant storage:** Workflow tables, tenant configuration and detailed execution data use list partitions on `tenant_id` in a schema for each tenant. Query the parent tables using the tenant ID so PostgreSQL prunes unrelated partitions. Tenant creation provisions the schema in the same transaction. Authentication, routing and worker queues stay shared.
- **AI & MCP:** `/mcp` is a stateless Streamable HTTP endpoint using scoped API tokens and the same tenant-scoped application services as gRPC. Both adapters share validation and the queue through `crates/app`. API tokens store only a hash; delegated gRPC methods deny access by default. AI nodes are normal `Node` implementations whose provider keys come from the encrypted credential store. Put provider clients and AI node logic in a library crate; stream or page large inputs and persist outputs per node.
- **Free software only:** every dependency (Rust crates, npm packages, container images) must be under an OSI-approved license. The only exception is CDLA-Permissive-2.0 for packages that contain only data, such as root certificate lists; add each one by name to `deny.toml`. Check new dependencies before adding them and run `just licenses` (`deny.toml`, `admin-ui/scripts/check-licenses.mjs`); PrimeVue 5 was removed for this reason (plan 002).
- **Admin UI:** Vue 3 with `<script setup>` and TypeScript, shadcn-vue components (MIT; generated source in `src/components/ui/`, added with `pnpm dlx shadcn-vue@latest add <name>` and treated as our code) on Reka UI primitives, Tailwind CSS 4 with theme tokens in `src/style.css` (system light/dark), Lucide icons (`@lucide/vue`; node icons are Lucide names or `brand:<name>` glyphs, resolved in `src/lib/icons.ts`; brand glyphs are Lucide-style SVGs in `src/lib/brand-icons/svg/`, compiled with `just icons`, which also refreshes the node icon manifest `src/lib/node-icons.json` checked by `icons.test.ts`; review them at `/dev/icons` in dev builds) and vue-sonner toasts. App-level building blocks live in `src/components/` (`SimpleSelect`, `SegmentedControl`, `ItemPager`, `StatusBadge`, `ConfirmHost` + `useConfirm`). The editor canvas uses `@xyflow/vue` (Vue Flow v2; `@vue-flow/*` is deprecated), and Pinia holds state. Proto ↔ canvas mapping lives in `src/flow/convert.ts` (ports ↔ `sourceHandle`/`targetHandle`), node metadata helpers in `src/flow/schema.ts`. The editor (`src/flow/FlowWorkspace.vue`, inside a `VueFlowProvider`) executes the canvas as a draft; `stores/run.ts` follows `WatchRun` (statuses only) and `RunDataPanel.vue` pages node data via `GetNodeData`. Vue Flow re-runs `isValidConnection` on stored edges, so validators must not reject an edge for conflicting with itself. `stores/auth.ts` + the router guard handle login; the token lives in `localStorage` (`api/session.ts`). Package manager: **pnpm**.

## Commands

All tasks go through `just` (run `just` to list recipes). Binaries and `just` read `.env` (copy it from `.env.example`).

| Task | Command |
|------|---------|
| First setup | `just setup` (pnpm install + TS client generation) |
| Start / stop dev Postgres | `just dev-deps` / `just dev-down` |
| Run server / worker / UI | `just server`, `just worker`, `just ui` (UI on :5173) |
| Run the whole dev stack at once | `just dev` (Postgres + server + worker + UI, Ctrl+C stops all) |
| Build everything / free Rust build space | `just build` / `just clean-rust` |
| Inspect Cargo disk usage / enforce pre-build budget | `just target-size` / `just target-check` (`WORMATION_TARGET_BUDGET_GIB`, default 20) |
| Clear native dev/test incremental cache / workspace artifacts | `just clean-incremental` / `just clean-workspace` |
| Benchmark / compare results | `just bench all` / `just bench-compare <a> <b>` |
| Create local credential keys | `just credentials-keygen` |
| All tests | `just test` (DB tests are `#[ignore]`d); with Postgres: `just test-db` |
| Single Rust test | `cargo test -p wormation-engine rejects_cycle` |
| Single UI test | `pnpm -C admin-ui exec vitest run src/flow/convert.test.ts` |
| Lint & format check | `just lint` (rustfmt, clippy `-D warnings`, buf lint, eslint, vue-tsc); `just fmt` to fix |
| Regenerate TS API client | `just proto` |
| New migration / apply | `just migration <name>` / `just migrate` |
| Docs site (all versions) | `just docs` (output in `docs/build/site`); CI: `just docs-ci` |
| Full Docker stack | `just stack` (UI on :8000, API on :8080) |
| List local URLs | `just dev-urls` |
| CI (GitHub Actions) | `.github/workflows/ci.yml` mirrors `just lint`, `just test-db`, `just licenses`, `just gitleaks`, `just installer-check`, `just docs-ci`; keep both in sync. `scripts/ci-changes.sh` skips jobs by changed path; update its rules when a job reads new files |
| License check (free software only) | `just licenses` (needs `cargo install --locked cargo-deny`) |
| Scan Git history for secrets | `just gitleaks` (needs Gitleaks) |
| Check the quick start installer | `just installer-check` (needs ShellCheck) |
| Create a user | `just server user create --email you@example.com` |

Dev and test builds share a profile with line tables for workspace crates and no dependency debug info. Reuse the target directory across feature work. Run `just target-check` before each direct Cargo build, test, check, clippy or run invocation. The main dev, build, test and lint recipes do this automatically. This checks existing usage, not growth during a build. Run `just target-size` after each release in a long session: version bumps can leave old binaries behind. If over budget, pause compilation and report the breakdown. Stop builds before cleanup. Prefer `just clean-incremental` for large incremental caches or `just clean-workspace` for stale workspace artifacts. Reserve `just clean-rust` for a full reset: it also removes dependencies and other files under `target/`.

## Conventions

- **Changelog:** Update the root [CHANGELOG.md](CHANGELOG.md) for every release using [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/). Record notable user-facing changes under `Unreleased` as they land, grouped by change type. Before tagging a release, move its entries into a linked version section dated `YYYY-MM-DD`, keep the newest release first, and update the comparison links.
- **Changelog security entries:** Place security fixes under `### Security` in `CHANGELOG.md` and include CVE or GHSA identifiers when assigned.
- **Schema changes** only go through new files in `crates/db/migrations/`. Never edit an applied migration.
- **Generated code:** the TS client in `admin-ui/src/gen` is committed. Rust proto code lives in `OUT_DIR` and is not committed.
- **Node smoke tests:** Add an importable smoke test flow file to [`examples/node-smoke-tests/`](examples/node-smoke-tests/) for every new node.
- **SQL** uses runtime `sqlx::query*` with `.bind()`; there are no compile-time macros, so no `DATABASE_URL` is needed at build time. sqlx 0.9 only accepts `&'static str` SQL: share column lists with `macro_rules!` + `concat!`, not `format!`.
- **DB tests** use `#[sqlx::test(migrator = "wormation_db::MIGRATOR")]` plus `#[ignore = "needs Postgres (just test-db)"]`, so `just test` runs without a database.
- **Docs** are AsciiDoc under `docs/modules/<area>/pages/`. Add pages to the area index and `nav.adoc`, keep ROOT for home and compatibility, and use version-relative xrefs. See `docs/modules/development/pages/contribute.adoc` for node reference generation and link checks. Diagrams use `[mermaid]` listing blocks.
- **In-app User Guide:** Describe every new feature in the [English User Guide](admin-ui/src/help/README.md) in the same change. Update the article for the page where users discover or use the feature, refresh any screenshots the change makes inaccurate, and add an article and a contextual **Help** link for every new Admin UI page.
- **Docs versioning:** Document changes alongside the code. Push a stable `vX.Y.Z` tag to publish a release; do not create release branches. `docs/release-tags.js` selects the highest patch per minor line since Wormation 0.6. Antora serves the newest line at `/wormation/latest/`, older lines at `/wormation/X.Y/` and `main` at `/wormation/next/`. Corrections to published docs ship in a new patch tag. `just docs` also previews the checked-out worktree, including uncommitted edits. Use `git fetch --tags` locally and full history (`fetch-depth: 0`) with `just docs-ci` in CI.
- Use Conventional Commits for commit messages: type(scope): description, with an optional scope. Examples: feat: add a product screenshot and fix(styles): prevent mobile overflow.
