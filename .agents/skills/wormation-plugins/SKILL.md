---
name: wormation-plugins
description: Create, build, test, package, sign, install, upgrade, or troubleshoot Wormation WASM plugins and reusable custom workflow nodes. Use whenever a Wormation task mentions a new plugin, custom node, plugin SDK or WIT, a .wasm component, a .wormation-plugin or legacy .rmplugin bundle, directory plugin loading, tenant plugin capabilities, or a plugin node missing from the editor. For in-flow JavaScript or a built-in Rust node, use the corresponding Wormation workflow instead.
---

# Wormation WASM plugins

Work from the Wormation checkout that matches the target runtime. Paths and `just` commands below are relative to its root. Start at the artifact the user already has: scaffold source for a new node, build existing source, or test and pack an existing component. If asked to create or package it, produce the files and run the applicable checks locally.

## Choose the installation model

- **Tenant package:** default for a distributable plugin or a node for one tenant. Build a `.wormation-plugin` bundle from the WASM component and a manifest. A tenant administrator uploads and enables the version.
- **Directory plugin:** for operator-managed nodes shared by all tenants. Put the same `.wasm` component in `WORMATION_PLUGIN_DIR` on the server and every worker, then start or restart them. No manifest or bundle is required. With the local Compose stack, `WORMATION_PLUGIN_HOST_DIRECTORY` selects the host directory mounted into those services.
- **Code node:** for JavaScript that belongs to a single flow. Use `core.code` in the flow editor. `just plugin-code` builds its runtime component; it does not scaffold a custom node. For built-in nodes compiled into Wormation, follow the repository's `AGENTS.md` node guidance.

## Scaffold and implement

1. Establish the language, node kind, inputs and outputs, config fields, and any network requirements. Follow the language of existing source; otherwise use Rust for a new plugin unless the user prefers JavaScript or Python. Use the user's destination or choose a fresh one; preserve existing files.
2. Read `crates/plugin-sdk/wit/node.wit` for the `plugin` world, currently `wormation:node@0.2.0`. Match the SDK, guest imports and packer to the target host. Read the matching example under `examples/plugins/` and the relevant sections of `docs/modules/marketplace/pages/plugins.adoc`. `docs/modules/tutorials/pages/plugin-tutorial.adoc`, when present, gives a complete standalone Rust example.
3. Use a unique namespaced guest kind such as `acme.format`. Avoid Wormation's reserved namespaces (`core`, `trigger`, `ai`, `vector`, `tenantpkg`, `integration`). Export `descriptors`, `output-ports`, and `execute` using the language bindings.
   - Declare ports and editor fields in the descriptor; `config-schema` is a JSON string containing a `fields` array. Use a registered icon from `admin-ui/src/lib/icons.ts` or the brand icons under `admin-ui/src/lib/brand-icons/svg/`.
   - Implement the output-ports export even for a fixed-port node. For dynamic outputs, set `dynamic-outputs` and keep the ports returned for a config consistent with those emitted by execution.
   - Read inputs by port; each `items` value encodes a JSON array of objects. Return arrays of objects on declared ports and deliberate config or execution errors for invalid input. Apply defaults in the guest so it also works outside the editor.
4. Use only the host imports allowed by the WIT: logging and `http-fetch`. The guest has no direct WASI filesystem, process, network, or credential access. Instances are fresh on each execution. Keep capabilities empty for pure transforms.

### Build a component

Use the matching path below. `just plugin-example` builds the repository's Rust example as `target/plugins/hello.wasm`, which is useful as a known starting point for directory loading.

**Rust:** create a standalone `cdylib` using `wormation-plugin-sdk` with the `guest` feature. Point the dependency at the matching checkout's SDK and add an empty `[workspace]` if the plugin lives under the checkout and is not a workspace member. `examples/plugins/hello/Cargo.toml` inherits workspace fields; resolve those fields if adapting it to a standalone crate. Use `rustup target add wasm32-unknown-unknown` and `wasm-tools`.

```bash
cargo build --manifest-path my-plugin/Cargo.toml --target wasm32-unknown-unknown --release --target-dir my-plugin/target
wasm-tools component new my-plugin/target/wasm32-unknown-unknown/release/my_plugin.wasm -o my-plugin/plugin.wasm
```

Adjust `my_plugin.wasm` to the actual library artifact name. Cargo's initial output is a core module; pass the converted component to Wormation.

**JavaScript** (Node.js and `@bytecodealliance/jco`):

```bash
just plugin-new javascript my-plugin
jco componentize my-plugin/guest.js --wit crates/plugin-sdk/wit --world-name plugin --disable all -o my-plugin/plugin.wasm
```

**Python** (`componentize-py`):

```bash
just plugin-new python my-plugin
componentize-py -d crates/plugin-sdk/wit -w plugin componentize -p my-plugin --stub-wasi guest -o my-plugin/plugin.wasm
```

The scaffold destination must not exist. Update the generated guest and manifest together before building. Keep the WASI-disabling flags above because the host does not link WASI services. Python's stubbed WASI is suitable for deterministic transforms; do not rely on it for secure randomness.

## Test locally

For the edit/build/run loop on a trusted debug installation, set `WORMATION_PLUGIN_DEV_LINKS=true` in `.env`, start `just dev`, build each project and paste its absolute server path under **Admin settings → Plugins → Development → Linked directories**. Alternatively use `just server plugin link /absolute/project/path --tenant default`. Any number of independent directories with distinct manifest IDs can be linked per tenant. The default component is `plugin.wasm` beside the manifest. Add the `devlink.<id>.<kind>` node once. Edit, run `sh build.sh`, then call `reload_dev_plugin` with `id` over MCP or wait for automatic reload. Run again and check the digest. Failed builds leave the last good build active. Protocol 0.2.0 links auto-approve manifest capabilities and follow the worker’s private-network setting. Protocol 0.3.0 links need an active protocol and an explicit review before linking (`--confirm` on the CLI). Rebuilds within the reviewed access publish automatically; access changes wait for **Review changes** (`list_dev_plugins`, then `review_dev_plugin` only after the administrator agrees). Runs admitted before a rebuild stop with “Development build changed. Start a new run.” Use `just server plugin unlink <id> --tenant default` when done.

The host rejects packages requiring `approval` or `signed-response`. To notify a reviewer, send a link to the Admin UI ending in `/approvals?run={{ $run.id }}` from an expression-enabled message before the built-in Approval node.

Create a fixture `items.json` containing an array of objects and, when needed, a `config.json` with node settings. Run the actual Wormation host and compare its output by port with expected results. Include a case for omitted config or dynamic ports when relevant.

```bash
just server plugin test my-plugin/plugin.wasm --items my-plugin/items.json --config my-plugin/config.json
```

Omit `--config` if the node needs no settings. For multiple exports, pass `--kind acme.format` using the unqualified guest kind. The test accepts a `.wasm` component, a `.wormation-plugin` bundle, or an existing `.rmplugin` bundle and requires no running server or database. It feeds items into `main` and has no HTTP grants or credentials. Verify other input ports, capabilities, and editor behavior in a flow when needed; this CLI check does not validate upload-time signatures or manifest-to-export matching.

## Package and sign

Create or update `manifest.toml` (JSON is also accepted). Keep the package ID stable across versions and use a semantic version. The manifest's `kinds` must match the complete set of guest descriptor kinds exactly. The server supplies the tenant prefix, version, and digest during installation.

```toml
id = "my-plugin"
version = "1.0.0"
kinds = ["acme.format"]
hosts = []
http_credential = false
```

```bash
just server plugin pack --manifest my-plugin/manifest.toml --component my-plugin/plugin.wasm --output my-plugin/my-plugin-1.0.0.wormation-plugin
```

Choose a new output filename if it already exists. When the destination requires signing, add `--signing-key <seed-file>` to `plugin pack`. Use a file containing the hex-encoded 32-byte Ed25519 seed that corresponds to the server's trusted hex public key (`WORMATION_PLUGIN_SIGNING_KEY`). Keep the seed out of source, logs, and the bundle. A signed upload also fails if the destination trusts no signing key. Run `plugin test` on the resulting bundle to exercise its embedded component.

Use the installed `wormation-server` binary where available. For paths containing spaces, invoke the binary or use `cargo run -p wormation-server -- plugin …` with quoted paths; `just server` does not preserve argument quoting.

## Install, upgrade, or diagnose

- For a tenant package, use **Admin settings → Plugins → Upload package**, then **Manage capabilities → Enable** on the uploaded version. Versions start disabled. Requests and approvals apply to every kind in that package version. If one kind must have different permissions, build it as a separate component and package. Request exact HTTPS hostnames in `hosts` (no path, port, or wildcard); saved HTTP credentials require `http_credential = true`, at least one requested host, and tenant approval. Private networks are blocked for tenant packages. Directory plugins use `WORMATION_PLUGIN_HTTP_ALLOW` with entries such as `acme.lookup=api.example.com`.
- Add the node after **Start** in a draft flow, supply representative items and config, execute it, and inspect outputs. Verify installation in the intended tenant. Upload, enable, or change deployment configuration only when installation or deployment is part of the task.
- For an upgrade, bump the manifest version, rebuild, test and pack to a new filename, then upload and enable the new version. Installed versions are immutable. Saved nodes pin the package version and component digest; replace the node in the draft, restore its config and connections, and test before publishing. Keep the old version enabled while dependent flows or nonterminal runs still use it, or while it is needed for rollback.
- If upload fails, compare manifest kinds to the guest descriptors and check the destination signing policy. If loading fails, check component conversion, WIT compatibility, and WASI imports. If the node is absent from the palette, check version enablement and the tenant, or check every server and worker's plugin directory for directory installs. If execution fails, compare actual item arrays, port names, and capability grants with the guest contract.

Report the source, manifest, and artifact paths that apply, the checks actually run and their results, and any setup that blocked verification. For a CLI discrepancy, check `crates/plugin-host/src/cli.rs`; for upload and versioning behavior, check `crates/plugin-host/src/tenant.rs`.
