//! Packaging and local runtime checks need no database or running server.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::Subcommand;
use ed25519_dalek::{Signer, SigningKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use wormation_credentials::NoCredentials;
use wormation_nodes::{NodeContext, NodeResult, PortItems, Registry, RunInfo};

use crate::{
    Limits, Runtime, read_component,
    tenant::{MAX_MANIFEST, Manifest},
};

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Link a project on a development server.
    #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
    Link {
        path: String,
        #[arg(long)]
        tenant: String,
        #[arg(long, default_value = "plugin.wasm")]
        component_path: String,
        #[arg(long)]
        host: Vec<String>,
        /// Confirm the reviewed access of a protocol 0.3.0 project. Run once
        /// without it to print the access and the confirmation to pass.
        #[arg(long)]
        confirm: Option<String>,
    },
    #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
    Unlink {
        package: String,
        #[arg(long)]
        tenant: String,
    },
    /// Bundle a manifest and a component into a .wormation-plugin file.
    Pack {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        component: Option<PathBuf>,
        /// Inline the exact data-only provider contract in a consumer.
        #[arg(long)]
        provider_manifest: Option<PathBuf>,
        #[arg(long)]
        output: PathBuf,
        /// File containing a hex Ed25519 seed.
        #[arg(long)]
        signing_key: Option<PathBuf>,
    },
    /// Run a .wasm component or .wormation-plugin bundle locally against a JSON item array.
    Test {
        file: PathBuf,
        #[arg(long)]
        items: PathBuf,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        kind: Option<String>,
    },
}

#[derive(Serialize)]
struct Bundle {
    manifest: Manifest,
    component: String,
}

pub fn decode_bundle(bytes: &[u8]) -> Result<(Manifest, Vec<u8>)> {
    ensure!(
        bytes.len() <= 33 * 1024 * 1024,
        "plugin bundle exceeds 33 MiB"
    );
    ensure!(
        !bytes.starts_with(b"version https://git-lfs.github.com/spec/"),
        "publish the actual bundle, not a Git LFS pointer"
    );
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WireBundle<'a> {
        #[serde(borrow)]
        manifest: &'a serde_json::value::RawValue,
        component: String,
    }
    let bundle: WireBundle = serde_json::from_slice(bytes).context("invalid plugin bundle")?;
    ensure!(
        bundle.manifest.get().len() <= MAX_MANIFEST,
        "plugin manifest exceeds {} KiB",
        MAX_MANIFEST / 1024
    );
    ensure!(
        bundle.component.len() <= 32 * 1024 * 1024,
        "component exceeds 24 MiB"
    );
    let component = STANDARD.decode(bundle.component)?;
    let manifest: Manifest = serde_json::from_str(bundle.manifest.get())?;
    ensure!(
        component.is_empty() == manifest.credential_provider && component.len() <= 24 * 1024 * 1024,
        "only data-only providers have an empty component; limit 24 MiB"
    );
    Ok((manifest, component))
}

#[test]
fn reject_oversized_raw_manifest_and_pointers() {
    let padded = format!(
        r#"{{"manifest":{{"id":"a","version":"1.0.0","kinds":["a.b"]{}}},"component":"YQ=="}}"#,
        " ".repeat(MAX_MANIFEST)
    );
    assert!(
        decode_bundle(padded.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("96 KiB")
    );
    assert!(decode_bundle(b"version https://git-lfs.github.com/spec/v1\n").is_err());
}

/// `plugin test` decodes bundles with this function, so a packed bundle with
/// icons must decode to the same manifest and component bytes.
#[test]
fn bundles_with_icons_decode_for_local_tests() {
    let icon = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10" fill="#4c26b7"/></svg>"##;
    let manifest: Manifest = toml::from_str(&format!(
        "id = \"logo\"\nversion = \"1.0.0\"\nkinds = [\"logo.app\"]\nicon = \"plugin:logo\"\n[icons]\nlogo = '{icon}'\n"
    ))
    .unwrap();
    manifest.validate().unwrap();
    let bytes = serde_json::to_vec(&Bundle {
        manifest,
        component: STANDARD.encode(b"\0asm"),
    })
    .unwrap();
    let (decoded, component) = decode_bundle(&bytes).unwrap();
    assert_eq!(component, b"\0asm");
    assert_eq!(decoded.icon.as_deref(), Some("plugin:logo"));
    assert!(decoded.icons["logo"].contains("#4c26b7"));
    decoded.validate().unwrap();
}

pub async fn run(command: &Command) -> Result<()> {
    match command {
        #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
        Command::Link { .. } | Command::Unlink { .. } => {
            anyhow::bail!("development links require Postgres")
        }
        Command::Pack {
            manifest,
            component,
            provider_manifest,
            output,
            signing_key,
        } => pack(
            manifest,
            component.as_deref(),
            provider_manifest.as_deref(),
            output,
            signing_key.as_deref(),
        ),
        Command::Test {
            file,
            items,
            config,
            kind,
        } => test(file, items, config.as_deref(), kind.as_deref()).await,
    }
}

fn read_manifest(manifest: &Path) -> Result<Manifest> {
    let base = manifest.parent().unwrap_or(Path::new("."));
    let text = std::fs::read_to_string(manifest)?;
    let mut manifest: Manifest = if manifest.extension().is_some_and(|ext| ext == "toml") {
        toml::from_str(&text).context("read manifest TOML")?
    } else {
        serde_json::from_str(&text).context("read manifest JSON")?
    };
    manifest.inline_icons(base)?;
    Ok(manifest)
}

fn pack(
    manifest: &Path,
    component: Option<&Path>,
    provider: Option<&Path>,
    output: &Path,
    key: Option<&Path>,
) -> Result<()> {
    let mut manifest = read_manifest(manifest)?;
    if let Some(path) = provider {
        manifest.resolve_provider(read_manifest(path)?)?;
    }
    manifest.validate()?;
    let (bytes, digest) = if manifest.credential_provider {
        ensure!(
            component.is_none(),
            "omit --component for a data-only provider"
        );
        eprintln!("Credential provider: {}", manifest.provider_pin().unwrap());
        (Vec::new(), manifest.contract_digest())
    } else {
        let bytes = read_component(component.context("node plugins require --component")?)?;
        let runtime = Runtime::new(Limits::default(), Default::default(), None)?;
        manifest.validate_component(&runtime.compile(&bytes)?)?;
        let digest = Sha256::digest(&bytes).into();
        (bytes, digest)
    };
    if let Some(key) = key {
        let seed: [u8; 32] = hex::decode(std::fs::read_to_string(key)?.trim())?
            .try_into()
            .map_err(|_| anyhow::anyhow!("expected a 32-byte Ed25519 seed"))?;
        manifest.signature = None;
        let signature = SigningKey::from_bytes(&seed).sign(&manifest.signing_message(digest)?);
        manifest.signature = Some(hex::encode(signature.to_bytes()));
    }
    ensure!(
        serde_json::to_vec(&manifest)?.len() <= MAX_MANIFEST,
        "plugin manifest exceeds {} KiB",
        MAX_MANIFEST / 1024
    );
    let output_bytes = serde_json::to_vec(&Bundle {
        manifest,
        component: STANDARD.encode(bytes),
    })?;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(output)?;
    file.write_all(&output_bytes)?;
    println!("Wrote {}", output.display());
    Ok(())
}

async fn test(file: &Path, items: &Path, config: Option<&Path>, kind: Option<&str>) -> Result<()> {
    let bytes = match file.extension().and_then(|ext| ext.to_str()) {
        Some("wormation-plugin" | "rmplugin") => decode_bundle(&std::fs::read(file)?)?.1,
        _ => read_component(file)?,
    };
    let runtime = Runtime::new(Limits::default(), Default::default(), None)?;
    let mut registry = Registry::default();
    runtime.register_component(&mut registry, &bytes, &BTreeMap::new())?;
    let descriptors = registry.descriptors();
    let kind = match (kind, descriptors.as_slice()) {
        (Some(kind), _) => kind,
        (None, [descriptor]) => descriptor.kind.as_ref(),
        _ => anyhow::bail!("specify --kind for a component that exports several nodes"),
    };
    let node = registry
        .get(kind)
        .with_context(|| format!("unknown kind `{kind}`"))?;
    let values: Vec<Value> = serde_json::from_slice(&std::fs::read(items)?)?;
    ensure!(
        values.iter().all(Value::is_object),
        "input items must be JSON objects"
    );
    let config = match config {
        Some(path) => serde_json::from_slice(&std::fs::read(path)?)?,
        None => json!({}),
    };
    let output = node
        .execute(NodeContext {
            node_id: "local",
            config: &config,
            inputs: PortItems::from([("main".into(), values)]),
            run: RunInfo {
                timezone: Default::default(),
                tenant_id: None,
                run_id: "local-test",
                manual: true,
                input: &Value::Null,
                variables: &Value::Null,
            },
            resumed: false,
            credentials: &NoCredentials,
            collect_item_errors: false,
            cancellation: CancellationToken::new(),
            node_outputs: None,
            lineage: None,
            ai: None,
        })
        .await?;
    match output {
        NodeResult::Output(ports) => println!("{}", serde_json::to_string_pretty(&ports)?),
        NodeResult::Suspend { until } => println!("{}", json!({"resumeAt": until})),
        _ => anyhow::bail!("unsupported plugin result"),
    }
    Ok(())
}
