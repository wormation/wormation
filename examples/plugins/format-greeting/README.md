# Format greeting: runtime form experiment

[Verification results and artifact hashes](results.md)

The compiled component contributes **data**. Its code runs in Wasmtime, not
in the browser. Version 1 declares a mode, conditional prefix and uppercase
switch; version 2 adds a key/value editor. No frontend assets are packaged.
The `unknown`, `malformed`, `reserved` and `duplicate` builds are test probes.
Do not install the whole build directory as directory plugins.

## Try it

From the Wormation root, with the Rust WASM target, `wasm-tools` and server CLI:

```sh
rustup target add wasm32-unknown-unknown
sh examples/plugins/format-greeting/build.sh
demo=examples/plugins/format-greeting
target/debug/wormation-server plugin pack --manifest "$demo/manifest.toml" \
  --component "$demo/target/default.wasm" --output "$demo/target/greeting.wormation-plugin"
```

Upload under **Admin settings → Plugins**, enable without grants, reload the
editor and add **Format greeting** after **Start**. Set run input to
`{"name":"Ada"}`. Choose Custom, enter `Welcome`, enable Uppercase, save and
execute. Expect `{"name":"Ada","message":"WELCOME ADA"}`. Switching back to
Standard with Uppercase off gives `Hello Ada` even if `prefix` is still stored.
To test v2, use `compound.wasm`, change the manifest version to `2.0.0` and
pack to a new filename. Leave v1 enabled.

## Repeat the checks

Use an empty disposable Postgres database and local test credentials, **not**
a shared installation. The script creates drafts, packages, runs and a second
tenant. Run from the repository root in a clean environment with default limits,
signing disabled and no HTTP grants. Install `uv`, Python 3.11+, pnpm and the
project prerequisites. Run `just setup` if needed.

```sh
cargo build --locked -p wormation-server -p wormation-worker
just plugin-example
sh examples/plugins/format-greeting/build.sh
cargo build --locked -p wormation-hello-plugin --features contract-fixture \
  --release --target wasm32-unknown-unknown --target-dir target
wasm-tools component new target/wasm32-unknown-unknown/release/wormation_hello_plugin.wasm \
  -o target/contract.wasm
cp target/contract.wasm target/state.wasm
python3 examples/plugins/format-greeting/contract.py
cargo test -p wormation-plugin-host
uv run --with grpcio-tools python -m grpc_tools.protoc -Iproto \
  --python_out=target --grpc_python_out=target proto/wormation/v1/*.proto
uv run --with playwright playwright install chromium
pnpm -C admin-ui exec vite build
```

Export `DATABASE_URL` for the empty database and `WORMATION_BOOTSTRAP_ADMIN_PASSWORD`
for a fresh test password in the server and test shells. Start these in separate
terminals; let the server finish migrations before starting the worker.

```sh
WORMATION_BOOTSTRAP_ADMIN_EMAIL=admin@example.com WORMATION_LISTEN=127.0.0.1:18165 \
  WORMATION_PLUGIN_DIR="$PWD/target/plugins" target/debug/wormation-server
WORMATION_WORKER_METRICS_LISTEN=127.0.0.1:19165 \
  WORMATION_PLUGIN_DIR="$PWD/target/plugins" target/debug/wormation-worker
WORMATION_API=http://127.0.0.1:18165 pnpm -C admin-ui exec vite preview --host 127.0.0.1 --port 14165 --strictPort
```

With the three Hello World template repositories
([plugin-hello-rust](https://github.com/wormation/plugin-hello-rust),
[plugin-hello-javascript](https://github.com/wormation/plugin-hello-javascript),
[plugin-hello-python](https://github.com/wormation/plugin-hello-python))
checked out beside Wormation, run these **in order**. Cold JS/Python compilation
can take minutes on a debug build; the server serializes tenant compilations.

```sh
export WORMATION_SERVER="$PWD/target/debug/wormation-server"
work=$(mktemp -d)
for repo in plugin-hello-rust plugin-hello-javascript plugin-hello-python; do
  cp -R "../$repo" "$work/$repo"
  (cd "$work/$repo" && sh build.sh && python3 check.py)
done
probe() {
  PYTHONPATH=target uv run --with grpcio-tools --with playwright \
    python -u examples/plugins/format-greeting/verify.py "$@"
}
probe browser
probe starters "$work"
probe state
probe isolation
```

For the missing-worker case start a separate clean stack with only the server
loading `target/plugins` and `WORMATION_PLUGIN_DIR=''` on its sole worker.
Run `probe missing`, restart that worker with the server's directory and run
`probe restored`. Override `PLUGIN_TEST_PORT` if the server port differs.
Stop the test processes and discard the test databases afterwards.

## What the UI can do

Trace: [SDK contract](https://github.com/wormation/plugin-sdk/blob/main/wit/node.wit) → `crates/plugin-host/build.rs` → `crates/plugin-host/src/lib.rs`
and `tenant.rs` → `FlowService.ListNodeTypes` → `admin-ui/src/flow/schema.ts`
→ `NodeConfigPanel.vue` → `fields/FieldInput.vue`. Schema size is limited to
32 KiB. Imports are `log` and `http-fetch`; exports are `descriptors`,
`output-ports` and `execute`. Dynamic ports do not imply dynamic form fields.

| Probe | Current behavior | Smallest change for more |
|---|---|---|
| `string`, `boolean`, `select` with `options` | Host text box, switch and static choices. | None for these controls. |
| `showIf: {mode:["custom"]}` | Local dependency evaluated when mode changes. Hidden values can persist. | Extend the bounded predicate vocabulary for more operators. |
| `keyValue` | Host component adds/removes name/value rows, not new schema definitions. | Add a reusable renderer for new structures. |
| `guestColor` | No matching input in `FieldInput`. A label alone is not a custom widget. | Register a host control with a fallback type. |
| Null field, invalid options | New uploads and directory registrations reject malformed entries. | Validate further type-specific shapes before adding controls. |
| Blank custom prefix | Editor and API allow saving; `execute` returns a configuration error. | Declarative constraints in the editor and server for early feedback; keep guest checks. |
| Fetched choices, field change events, dynamic field creation | No guest callback in WIT 0.2.0. `showIf` only switches declared fields. | Prefer local option maps. For data-dependent choices add a versioned read-only RPC and optional guest export. |

### Extension decision

1. **Prefer existing declarative fields.** Use tenant-authorized catalog reads,
   keep forms within the current size and metadata budgets, and preserve old
   version pins. No editor rebuild, new import, migration or browser code.
2. **Use host-rendered controls for richer forms.** A new Vue renderer requires
   one frontend release, not a WIT change. Advertise supported schema versions
   and provide a primitive fallback for older clients. For callbacks, negotiate
   an optional WIT version, scope gRPC calls by tenant and digest, debounce and
   cancel stale requests, limit responses to 32 KiB and enforce a short deadline.
   Deny network and credentials by default; require separate explicit grants.
   Preserve old contracts and migrate values only when replacing a node.
3. **Defer embedded UI.** It needs a separately signed browser artifact, an
   isolated origin and sandboxed frame, restrictive CSP, authenticated message
   channels with schema, size and rate limits, expiry and explicit permissions.
   Expose no session, raw credential or unrestricted API. Negotiate protocol
   versions and fall back to the declarative form. Server-side WASM isolation
   cannot isolate code executing in the browser.
