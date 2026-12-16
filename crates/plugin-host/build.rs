use std::{env, fs, path::PathBuf};

fn main() {
    // Both namespaces have the same 0.2 ABI. Generate the old export lookups
    // from the same contract, sharing the current Rust types and host methods.
    let path = PathBuf::from(wormation_plugin_sdk::WIT_PATH).join("node.wit");
    println!("cargo:rerun-if-changed={}", path.display());
    let wit = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("Cannot read SDK contract {}: {e}", path.display()));
    assert!(
        wit.starts_with("package wormation:node@0.2.0;"),
        "Unexpected SDK namespace or ABI; review legacy bindings before upgrading"
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let extended = PathBuf::from(wormation_plugin_sdk::WIT_V3_PATH).join("node.wit");
    println!("cargo:rerun-if-changed={}", extended.display());
    let extended = fs::read_to_string(extended).expect("read SDK 0.3.0 contract");
    assert!(extended.starts_with("package wormation:node@0.3.0;"));
    fs::write(
        out.join("extended.rs"),
        format!("wasmtime::component::bindgen!({{ inline: {extended:?}, world: \"plugin-v3\" }});"),
    )
    .unwrap();
    fs::write(
        out.join("current.rs"),
        format!("wasmtime::component::bindgen!({{ inline: {wit:?}, world: \"plugin\" }});"),
    )
    .unwrap();
    let wit = wit.replacen(
        "package wormation:node@0.2.0;",
        "package rustmation:node@0.2.0;",
        1,
    );
    fs::write(
        out.join("legacy.rs"),
        format!(
            r#"
        wasmtime::component::bindgen!({{
            inline: {wit:?},
            world: "plugin",
            with: {{
                "rustmation:node/types": crate::wormation::node::types,
                "rustmation:node/host": crate::wormation::node::host,
            }},
        }});
    "#
        ),
    )
    .unwrap();
}
