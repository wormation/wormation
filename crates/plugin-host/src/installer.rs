use crate::{
    cli::decode_bundle,
    tenant::{Catalog, MAX_MANIFEST, Manifest, Prepared},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use wormation_db::plugins;

pub struct Package {
    provider_pin: Option<String>,
    pub prepared: Prepared,
    pub signed: bool,
    pub manifest_hash: Vec<u8>,
    component: Arc<[u8]>,
    hosts: Vec<String>,
    /// Validated glyph trees by icon name.
    icons: Value,
}

pub const PROTOCOL_REQUIRED: &str = "Plugin protocol 0.3.0 is inactive. Ask the installation administrator to follow Workers → Update protocol, then retry.";

impl Package {
    pub async fn check_protocol(&self, pool: &wormation_db::PgPool) -> Result<()> {
        if self.prepared.manifest.protocol.is_some()
            || self
                .prepared
                .manifest
                .credential_types
                .iter()
                .any(|d| d.requires_consent())
        {
            ensure!(
                wormation_db::plugin_protocol_v3(pool).await?,
                PROTOCOL_REQUIRED
            );
        }
        Ok(())
    }

    pub async fn prepare(
        catalog: &Catalog,
        manifest: Manifest,
        component: Vec<u8>,
    ) -> Result<Self> {
        manifest.check_new_install()?;
        let canonical = serde_json::to_vec(&manifest)?;
        ensure!(
            canonical.len() <= MAX_MANIFEST,
            "manifest exceeds {} KiB",
            MAX_MANIFEST / 1024
        );
        let signed = manifest.signature.is_some();
        let manifest_hash = Sha256::digest(canonical).to_vec();
        let component: Arc<[u8]> = component.into();
        let prepared = catalog.prepare(manifest, component.clone()).await?;
        let hosts = prepared
            .manifest
            .requested_hosts()
            .iter()
            .cloned()
            .collect();
        let icons = serde_json::to_value(prepared.manifest.glyphs()?)?;
        Ok(Self {
            provider_pin: prepared.manifest.provider_pin(),
            prepared,
            signed,
            manifest_hash,
            component,
            hosts,
            icons,
        })
    }

    pub async fn from_bundle(
        catalog: &Catalog,
        bytes: &[u8],
        package: &str,
        tag: &str,
    ) -> Result<Self> {
        let (manifest, component) = decode_bundle(bytes)?;
        ensure!(
            manifest.id == package && tag.strip_prefix('v') == Some(&manifest.version),
            "package or tag does not match manifest"
        );
        Self::prepare(catalog, manifest, component).await
    }

    pub fn provider(&self) -> plugins::Provider<'_> {
        match self.provider_pin.as_deref() {
            Some(pin) if self.prepared.manifest.credential_provider => {
                plugins::Provider::Contract(pin)
            }
            Some(pin) => plugins::Provider::Consumer(pin),
            None => plugins::Provider::Standalone,
        }
    }

    pub fn operations(&self) -> plugins::Operations {
        self.prepared
            .qualified_kinds
            .iter()
            .zip(&self.prepared.manifest.kinds)
            .filter_map(|(qualified, kind)| {
                let policy = self.prepared.manifest.execution.get(kind)?;
                let operations = policy
                    .operations()
                    .map(str::to_owned)
                    .collect::<std::collections::BTreeSet<_>>();
                (!operations.is_empty()).then(|| (qualified.clone(), operations))
            })
            .collect()
    }

    pub fn summary(&self) -> Value {
        let mut summary = json!({"component":hex::encode(self.prepared.digest),"manifest":hex::encode(&self.manifest_hash),
            "signed":self.signed,"kinds":self.prepared.qualified_kinds,"hosts":self.hosts,
            "recipes":self.prepared.manifest.recipes(&self.prepared.digest),
            "credential":self.prepared.manifest.http_credential,
            "tenant_hosts":self.prepared.manifest.tenant_hosts,
            "hosts_from_credentials":self.prepared.manifest.hosts_from_credentials,
            "icon":self.icon(),"icons":self.icons});
        if let Some(signer) = &self.prepared.signer {
            summary["signer"] = json!(signer);
        }
        if !self.prepared.callback_triggers.is_empty() {
            summary["callbacks"] = json!(self.prepared.callback_triggers);
        }
        if let Some(protocol) = &self.prepared.manifest.protocol {
            summary["protocol"] = json!(protocol);
            summary["execution"] = json!(self.prepared.manifest.execution);
            summary["operations"] = json!(self.operations());
            if self.prepared.lookups != json!({}) {
                summary["lookups"] = self.prepared.lookups.clone();
            }
        }
        if let Some(pin) = &self.provider_pin {
            summary["provider_pin"] = json!(pin);
            summary["credential_provider"] = json!(self.prepared.manifest.credential_provider);
        }
        summary
    }

    pub fn upload(&self) -> plugins::Upload<'_> {
        plugins::Upload {
            recipes: self.prepared.manifest.recipes(&self.prepared.digest),
            package: &self.prepared.manifest.id,
            version: &self.prepared.manifest.version,
            digest: &self.prepared.digest,
            kinds: &self.prepared.qualified_kinds,
            hosts: &self.hosts,
            tenant_hosts: self.prepared.manifest.tenant_hosts,
            hosts_from_credentials: self.prepared.manifest.hosts_from_credentials,
            credential: self.prepared.manifest.http_credential,
            component: &self.component,
            icon: self.icon(),
            icons: self.icons.clone(),
        }
    }

    fn icon(&self) -> &str {
        self.prepared.manifest.icon.as_deref().unwrap_or_default()
    }
}
