# Wormation

Wormation is a self-hosted, low-code automation platform. Build workflows as graphs in the Vue Admin UI and run them manually, on a schedule, through webhooks, or in response to events. A Rust server manages flows and triggers, while Rust workers execute runs from a shared PostgreSQL queue. Add workers to increase execution capacity.

**[Documentation](docs/modules/ROOT/pages/index.adoc)** · [Quick start](docs/modules/ROOT/pages/quick-start.adoc) · [Architecture](docs/modules/architecture/pages/software/architecture.adoc)

## What you can do

- Build and debug workflows visually, then publish versions independently of draft edits.
- Connect external services using built-in integrations and encrypted credentials.
- Use AI nodes and the flow assistant, or manage workflows from an MCP client.
- Extend the node catalog with WebAssembly plugins and move flows between environments using bundles or Git sync.

## Quick start

With Docker running, paste this into a terminal on macOS, Linux or a WSL 2 distribution on Windows 11:

```sh
curl -fsSL https://wormation.com/install.sh | sh
```

Open the printed address and select **Create administrator**. This starts a private installation for one computer in `~/.wormation/quickstart`. See the [quick start](docs/modules/ROOT/pages/quick-start.adoc) for options, or [install on a server](docs/modules/setup/pages/install-docker.adoc).

## Develop from source

Prerequisites: Rust, Node.js 24, pnpm, `just`, `curl`, and Docker with Compose.

```sh
cp .env.example .env
just setup
just dev
```

Open <http://localhost:5173>. On a fresh database, enter your email, choose and confirm a password, then select **Create administrator**. Sign in with the same email and password. Keep the UI and API private until setup is complete. Existing installations go straight to sign-in.

For automated provisioning, see [First login](docs/modules/ROOT/pages/quick-start.adoc). The API listens on port `8080`. Run `just` to list development commands or `just docs` to build the documentation into `docs/build/site/`.

Running `just dev` again stops your existing dev server, workers and Admin UI in this checkout before starting fresh instances. It reuses the running Postgres container. On macOS, process identification requires `lsof`.

If another application occupies a port, run `just dev-free-port 8080` (or `just dev-free-port 5173` for the Admin UI). This requires `lsof`, shows the listening process, and sends `SIGTERM` only after you confirm. If a Docker container owns the port, stop the container instead; for Wormation's dev Postgres, use `just dev-down`.

Already running Rustmation? See [Upgrade from Rustmation](docs/modules/setup/pages/deployment.adoc#upgrade-from-rustmation) to reuse your database and settings.

To run the browser smoke test, install Chromium with `pnpm -C admin-ui exec playwright install chromium` and run `just test-e2e`. The test uses a fresh Postgres container and does not need the development stack.

To trace local workflows, set `COMPOSE_PROFILES=observability` and `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4317` in `.env`, then run `just dev`. Execute a workflow and search for `wormation-worker` in [Jaeger](http://localhost:16686).

## License

Wormation is released under the [MIT License](LICENSE). Third-party components retain their respective licenses.
