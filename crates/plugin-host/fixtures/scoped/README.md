# Installed operation fixture

From the core checkout, with PostgreSQL available, `wasm-tools` installed and
the Rust `wasm32-unknown-unknown` target enabled:

```sh
cargo build --locked --manifest-path crates/plugin-host/fixtures/scoped/Cargo.toml \
  --target-dir target/scoped --target wasm32-unknown-unknown --release
wasm-tools component new target/scoped/wasm32-unknown-unknown/release/scoped_guest.wasm \
  -o target/scoped/plugin.wasm
WORMATION_SCOPED_WASM="$PWD/target/scoped/plugin.wasm" \
  cargo test --locked -p wormation-plugin-host --lib installed_operations -- --include-ignored
```

For the same transfers from a development link, build the guest without its
approval node:

```sh
cargo build --locked --manifest-path crates/plugin-host/fixtures/scoped/Cargo.toml \
  --features files --target-dir target/scoped-files --target wasm32-unknown-unknown --release
wasm-tools component new target/scoped-files/wasm32-unknown-unknown/release/scoped_guest.wasm \
  -o target/scoped-files/plugin.wasm
WORMATION_SCOPED_FILES_WASM="$PWD/target/scoped-files/plugin.wasm" \
  cargo test --locked -p wormation-plugin-host --features plugin-dev-links --lib linked_projects -- --include-ignored
```

The test installs the compiled guest and its manifest, checks denial before
grants, streams a binary file through the run store, then reserves a pair of
approval actions and exercises the decision and resume paths. HTTP transport
is intercepted after credential application. For the two integration pilots
build both sibling plugins and set `WORMATION_PILOT_DIR="$PWD/../_plugins"`
when running `just test-db`.

To check the wire format, build the debug server, the component above and
the test worker from the same **committed** source. From the core root run:

```sh
just target-check
python3 crates/plugin-host/fixtures/mock_worker.py
python3 crates/plugin-host/fixtures/uploads.py
E2E_UPLOAD_BUNDLE="$PWD/target/scoped/scoped.wormation-plugin" just test-e2e plugin-uploads
```

Run `python3 crates/plugin-host/fixtures/private_tls.py` separately from
`just test-db` (both use the same SQLx database). The installed Postiz guest
must pass private IP, port, account and service path checks before the test
transport connects to a temporary loopback HTTPS server. The server verifies
that a lost reply never triggers a retry and that redirects are not followed.
To exercise the LAN interface itself, pass its local RFC1918 IPv4 address as
the only argument. This binds the fixture on that interface instead.

## Check removed service actions

Run `python3 -B crates/plugin-host/fixtures/retirement.py` with the local
server binary to check the read-only CLI against disposable databases.
With the loopback worker above, add `--offline` to check a pre-upgrade
draft, validation, import and MCP access. Pass `--wordpress` followed by
the official `wordpress-0.1.0.wormation-plugin` path to also replace that
draft and run the pinned WordPress plugin against a loopback service.

Historical `parity.py --migration` comparisons in service repositories
need a server and test worker with the old executors. Use a separate
checkout of `6b5894c5` for those comparisons. The current registry reserves
the retired names and rejects native execution.

## Rehearse a cutover

Build the server and worker, then build `plugin.wasm`, `clock.wasm` and
`clock.wormation-plugin` in the Rust Hello template. Run from the core root:

```sh
export WORMATION_RUST_TEMPLATE="$PWD/../_plugins/plugin-hello-rust"
cargo test --locked -p wormation-worker --lib pinned_runs_survive_plugin_upgrade -- --include-ignored
python3 crates/plugin-host/fixtures/cutover.py "$WORMATION_RUST_TEMPLATE" \
  plugin-hello-rust@v1.2.0 plugin-hello-javascript@v1.2.0 plugin-hello-python@v1.2.0
```

The worker test uses the development PostgreSQL test harness. The Python
rehearsal starts its own disposable `postgres:18` container, serves only on
loopback and uses `admin-ui/node_modules/.bin/buf`. It exercises the API
before and after activation, restores a pre-activation dump into a second
database, and checks admission and execution again. Omit the optional
`repository@tag` arguments to skip download checks with `gh` and the
sibling `plugin-release-action` checkout.
