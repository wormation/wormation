//! Keeps `admin-ui/src/lib/node-icons.json` in step with the node descriptors.
//!
//! The Admin UI test `src/lib/icons.test.ts` checks that every icon listed there
//! resolves to a registered glyph. Refresh the file with `just icons`.

use std::path::PathBuf;

use serde_json::{Value, json};
use wormation_nodes::{BuiltinOptions, Registry};

const UPDATE_ENV: &str = "WORMATION_UPDATE_ICON_MANIFEST";

fn manifest_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../admin-ui/src/lib/node-icons.json")
}

#[tokio::test]
async fn icon_manifest_is_current() {
    let mut registry = Registry::with_builtins(&BuiltinOptions {
        enable_shell: true,
        enable_vector_store: true,
        ..Default::default()
    });
    // S3 and SFTP keep the pool for staged files; it never connects here.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/unused")
        .expect("lazy pool");
    let ssh_commands = wormation_integrations::SshCommands::parse(
        br#"[{
        "operation":"service-status",
        "tenantId":"00000000-0000-0000-0000-000000000001",
        "credentialId":"00000000-0000-0000-0000-000000000002",
        "host":"localhost","port":22,"username":"test",
        "fingerprint":"SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "command":"/usr/local/bin/service-status"
    }]"#,
    )
    .unwrap();
    wormation_integrations::register(&mut registry, pool, ssh_commands, &Default::default());

    if let Some(path) = std::env::var_os("WORMATION_DOCS_INVENTORY") {
        let mut descriptors = registry.descriptors();
        for descriptor in &mut descriptors {
            if matches!(descriptor.kind.as_ref(), "core.log" | "core.internal_table") {
                *descriptor = registry
                    .lookup(&descriptor.kind, Some(3))
                    .unwrap()
                    .descriptor();
            } else if matches!(
                descriptor.kind.as_ref(),
                "trigger.webhook"
                    | "core.http"
                    | "core.splitOut"
                    | "core.transformText"
                    | "core.approval"
            ) {
                *descriptor = registry
                    .lookup(&descriptor.kind, Some(2))
                    .unwrap()
                    .descriptor();
            }
        }
        descriptors.sort_by(|a, b| a.kind.cmp(&b.kind));
        std::fs::write(path, serde_json::to_string(&descriptors).unwrap()).unwrap();
    }

    let mut nodes: Vec<Value> = registry
        .descriptors()
        .into_iter()
        .map(|d| json!({"kind": d.kind, "category": d.category, "icon": d.icon}))
        .collect();
    nodes.sort_by(|a, b| a["kind"].as_str().cmp(&b["kind"].as_str()));
    let expected = serde_json::to_string_pretty(&nodes).unwrap() + "\n";

    let path = manifest_path();
    if std::env::var_os(UPDATE_ENV).is_some() {
        std::fs::write(&path, &expected).expect("write manifest");
        return;
    }
    let actual = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        actual == expected,
        "{} is out of date; run `just icons`",
        path.display()
    );
}
