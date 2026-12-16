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

The test installs the compiled guest and its manifest, checks denial before
grants, streams a binary file through the run store, then reserves a pair of
approval actions and exercises the decision and resume paths. HTTP transport
is intercepted after credential application. For the two integration pilots
build both sibling plugins and set `WORMATION_PILOT_DIR="$PWD/../_plugins"`
when running `just test-db`.

Run `python3 crates/plugin-host/fixtures/private_tls.py` separately from
`just test-db` (both use the same SQLx database). The installed Postiz guest
must pass private IP, port, account and service path checks before the test
transport connects to a temporary loopback HTTPS server. The server verifies
that a lost reply never triggers a retry and that redirects are not followed.
To exercise the LAN interface itself, pass its local RFC1918 IPv4 address as
the only argument. This binds the fixture on that interface instead.
