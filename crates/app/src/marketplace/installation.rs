//! A preview is evidence for one explicit action. Neither confirmation path
//! accepts source metadata from the client or contacts the remote again.
use super::{Release, curated, public_enabled};
use crate::{Error, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wormation_db::{PgPool, Uuid, marketplace as jobs, plugins, team};
use wormation_plugin_host::{
    installer::Package,
    tenant::{Catalog, Manifest},
};

#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq, Eq)]
pub enum Disposition {
    New,
    Linkable,
    Blocked,
    AlreadyLinked,
    Drift,
}

pub struct Comparison {
    pub disposition: Disposition,
    pub installed: Option<plugins::Evidence>,
    pub checks: Vec<(&'static str, Option<&'static str>)>,
    pub conflicts: Vec<Value>,
}

fn changed(old: &Value, next: &Value) -> bool {
    old["transport"] != next["transport"]
        || old["source"] != next["source"]
        || old["instance"]["id"] != next["instance"]["id"]
        || old["instance"]["base_url"] != next["instance"]["base_url"]
        || old["release"]["repository"] != next["release"]["repository"]
        || old["release"]["repository_id"] != next["release"]["repository_id"]
}

fn signing_check(
    p: &Value,
    installed: Option<&str>,
    trusted: Option<&str>,
) -> Option<&'static str> {
    let signer = match (p["signed"].as_bool(), &p["signer"]) {
        (Some(true), Value::String(key))
            if key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit()) =>
        {
            Some(key.as_str())
        }
        (Some(false), Value::Null) => None,
        _ => return Some("Signing evidence unavailable"),
    };
    if signer != installed {
        return Some("Signing identity differs");
    }
    (signer != trusted).then_some("Signature policy changed")
}

fn checks(e: &plugins::Evidence, data: &Value) -> Vec<(&'static str, Option<&'static str>)> {
    let v = &e.row;
    let p = &data["package"];
    let provider = v.kinds.is_empty();
    let empty = json!({});
    vec![
        (
            "Package ID and version",
            (data["release"]["package"] != v.package
                || data["release"]["tag"] != format!("v{}", v.version))
            .then_some("Different package or version"),
        ),
        (
            if provider {
                "Provider contract digest"
            } else {
                "WASM component"
            },
            (!e.component_valid
                || v.digest.len() != 32
                || p["component"] != hex::encode(&v.digest))
            .then_some("Digest differs or stored component is invalid"),
        ),
        (
            "Canonical manifest",
            match e.manifest_hash.as_deref() {
                Some(hash) if hash.len() == 32 => {
                    (p["manifest"] != hex::encode(hash)).then_some("Manifest differs")
                }
                _ => Some("Installed manifest hash unavailable"),
            },
        ),
        (
            if p["signed"] == true {
                "Signing identity"
            } else {
                "Unsigned packages under current policy"
            },
            signing_check(
                p,
                v.signer.as_deref(),
                Manifest::trusted_signer().as_deref(),
            ),
        ),
        (
            "Exports and package icons",
            (p["kinds"] != json!(v.kinds) || p["icon"] != v.icon || p["icons"] != v.icons)
                .then_some("Exports or icons differ"),
        ),
        (
            "Credential definitions and bindings",
            (!e.dependency_valid
                || provider != (p["credential_provider"] == true)
                || p["provider_pin"] != json!(v.provider_pin)
                || p["recipes"] != json!(v.credential_recipes)
                || p["credential"] != v.requests_credential)
                .then_some("Provider, recipes or bindings differ"),
        ),
        (
            "Requested hosts and capabilities",
            (p["hosts"] != json!(v.requested_hosts)
                || p["tenant_hosts"] != v.tenant_hosts
                || p["hosts_from_credentials"] != v.hosts_from_credentials
                || p.get("operations").unwrap_or(&empty) != &json!(v.operation_requests)
                || p.get("lookups").unwrap_or(&empty) != &v.lookups
                || p.get("callbacks").unwrap_or(&empty) != &e.callbacks)
                .then_some("Requests, lookups or callbacks differ"),
        ),
        (
            "Host compatibility",
            v.requires_retired_operation()
                .then_some("Installation requires retired functionality"),
        ),
    ]
}

fn selection(data: &Value) -> Result<Release> {
    let release: Release = serde_json::from_value(data["release"].clone()).map_err(|_| stale())?;
    if super::version(&release.tag).is_none() || release.commit.is_empty() {
        return Err(stale());
    }
    Ok(release)
}

pub async fn compare(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    data: &Value,
    lock: bool,
) -> Result<Comparison> {
    let release = selection(data)?;
    let installed =
        plugins::evidence(db, tenant, &release.package, &release.tag[1..], lock).await?;
    let conflicts = plugins::origins(db, tenant, &release.package)
        .await?
        .into_iter()
        .filter(|old| changed(old, data))
        .collect();
    let checks = installed
        .as_ref()
        .map(|e| checks(e, data))
        .unwrap_or_default();
    let passed = checks.iter().all(|(_, failure)| failure.is_none());
    let disposition = match installed.as_ref() {
        None => Disposition::New,
        Some(e) => match &e.row.provenance {
            Some(old)
                if changed(old, data)
                    || old["release"] != data["release"]
                    || old["bundle"] != data["bundle"] =>
            {
                Disposition::Drift
            }
            _ if !passed => Disposition::Blocked,
            Some(_) => Disposition::AlreadyLinked,
            None => Disposition::Linkable,
        },
    };
    Ok(Comparison {
        disposition,
        installed,
        checks,
        conflicts,
    })
}

fn stale() -> Error {
    Error::Conflict("Source or preview missing, changed or expired. Refresh versions.")
}

pub struct Confirmation {
    pub tx: sqlx::Transaction<'static, sqlx::Postgres>,
    pub package: Package,
    pub release: Release,
    pub data: Value,
}

#[derive(Clone, Copy)]
pub struct Selection {
    pub tenant: Uuid,
    pub actor: Uuid,
    pub preview: Uuid,
    pub accept_source_change: bool,
}

impl Selection {
    pub async fn confirm(self, pool: &PgPool, catalog: &Catalog) -> Result<Confirmation> {
        let Self {
            tenant,
            actor,
            preview,
            accept_source_change,
        } = self;
        let (mut data, bytes) = jobs::staged(pool, tenant, actor, preview)
            .await?
            .ok_or(Error::NotFound("Current preview (refresh versions)"))?;
        let hash = Sha256::digest(&bytes);
        let release = selection(&data)?;
        if (data["transport"] != "git" && !public_enabled()) || data["bundle"] != hex::encode(hash)
        {
            return Err(stale());
        }
        let package = Package::from_bundle(catalog, &bytes, &release.package, &release.tag)
            .await
            .map_err(|_| {
                Error::Conflict("Signature policy or validation changed; preview again")
            })?;
        package
            .check_protocol(pool)
            .await
            .map_err(|_| Error::Conflict("Plugin protocol unavailable; preview again"))?;
        if package.summary() != data["package"] {
            return Err(stale());
        }
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT id FROM tenants WHERE id=$1 FOR NO KEY UPDATE")
            .bind(tenant)
            .execute(&mut *tx)
            .await?;
        if !jobs::consume(
            &mut tx,
            tenant,
            actor,
            preview,
            &data,
            hash.as_slice(),
            curated::enabled(),
        )
        .await?
        {
            return Err(stale());
        }
        if let Some(fields) = data.as_object_mut() {
            fields.remove("quota");
        }
        if !accept_source_change
            && plugins::origins(&mut tx, tenant, &release.package)
                .await?
                .iter()
                .any(|old| changed(old, &data))
        {
            return Err(Error::Conflict(
                "Confirm the package source change explicitly",
            ));
        }
        Ok(Confirmation {
            tx,
            package,
            release,
            data,
        })
    }

    pub async fn link(
        self,
        pool: &PgPool,
        catalog: &Catalog,
        expected: Uuid,
    ) -> Result<plugins::Version> {
        let Confirmation {
            mut tx,
            data,
            release,
            ..
        } = self.confirm(pool, catalog).await?;
        let comparison = compare(&mut tx, self.tenant, &data, true).await?;
        if comparison.disposition != Disposition::Linkable
            || comparison
                .installed
                .is_none_or(|e| e.row.installation != expected)
        {
            return Err(Error::Conflict(
                "Installation changed or verification failed. Refresh and verify again.",
            ));
        }
        let row = plugins::link_source(&mut tx, self.tenant, expected, &data)
            .await?
            .ok_or_else(stale)?;
        // A registered Git release carries a private clone URL. Audit its registration UUID only.
        let repository = (data["transport"] != "git").then_some(&release.repository);
        team::audit(&mut *tx, self.tenant, Some(self.actor), "plugin.source.link", Some(expected),
            &json!({"previous":"manual", "package":release.package, "tag":release.tag,
                "transport":data["transport"], "instance":data["instance"]["id"], "source":data["source"],
                "repository":repository, "repository_id":release.repository_id, "commit":release.commit,
                "release_id":release.release_id, "asset_id":release.asset_id, "bundle":data["bundle"],
                "component":data["package"]["component"], "manifest":data["package"]["manifest"],
                "accepted_source_change":self.accept_source_change})).await?;
        tx.commit().await?;
        Ok(row)
    }
}
