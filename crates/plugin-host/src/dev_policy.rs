//! Plan 313: the reviewed permission set of a protocol 0.3 development link.
//!
//! Always compiled: the publishing server and every worker that executes a
//! linked build apply the same allowlist. Filesystem access stays in `dev`.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::extended::Policy;
use crate::tenant::Manifest;

/// Capabilities a linked 0.3 build may use. Everything else, including
/// requirements unknown to this host, needs an installed package.
pub const ALLOWED: &[&str] = &[
    "clock",
    "expressions",
    "batch",
    "http",
    "required-http-credential",
    "http-body-10m",
    "paged-reads",
    "extended-pages",
    "random-hex",
    crate::choices::REQUIREMENT,
    // Approved by the trust review. Core checks the link at each delivery.
    wormation_triggers::callback::REQUIREMENT,
];

const UPLOAD: &str = "Use Upload package to install it as a tenant package";

pub(crate) fn allowed(requirement: &str) -> bool {
    ALLOWED.contains(&requirement)
}

/// Reject the entire candidate if any exported kind needs installed-only access.
pub(crate) fn check(manifest: &Manifest) -> Result<()> {
    if manifest.credential_provider || manifest.requires_provider.is_some() {
        bail!("credential providers and their consumers need an installed package. {UPLOAD}");
    }
    check_policies(&manifest.execution)?;
    for d in &manifest.credential_types {
        use wormation_credentials::plugin::Auth;
        if matches!(d.auth, Auth::Approval { .. }) {
            bail!(
                "credential type `{}` uses approvals, which need an installed package. {UPLOAD}",
                d.id
            );
        }
        if d.requires_consent() {
            bail!(
                "credential type `{}` uses delegated OAuth, which needs an installed package. {UPLOAD}",
                d.id
            );
        }
    }
    Ok(())
}

pub(crate) fn check_policies(policies: &BTreeMap<String, Policy>) -> Result<()> {
    for (kind, policy) in policies {
        if let Some(denied) = policy.requires.iter().find(|r| !allowed(r)) {
            bail!("{kind} requires `{denied}`, which a development link cannot use. {UPLOAD}");
        }
    }
    Ok(())
}

/// Canonical policy. Cosmetic manifest fields and the package version are
/// excluded, so routine rebuilds compare equal.
pub fn canonical(manifest: &Manifest, extra_hosts: &[String]) -> Value {
    let mut types = manifest
        .credential_types
        .iter()
        .map(|d| serde_json::to_value(d).expect("serializable credential type"))
        .collect::<Vec<_>>();
    types.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    let mut bindings = manifest
        .credential_bindings
        .iter()
        .map(|b| {
            let kinds = b.kinds.iter().collect::<BTreeSet<_>>();
            json!({"type": b.local_id, "kinds": kinds, "required": b.required})
        })
        .collect::<Vec<_>>();
    bindings.sort_by_key(|b| b.to_string());
    json!({
        "protocol": manifest.protocol,
        "kinds": manifest.execution,
        "hosts": manifest.hosts,
        "extraHosts": extra_hosts.iter().collect::<BTreeSet<_>>(),
        "tenantHosts": manifest.tenant_hosts,
        "hostsFromCredentials": manifest.hosts_from_credentials,
        "httpCredential": manifest.http_credential,
        "credentialTypes": types,
        "credentialBindings": bindings,
    })
}

fn strings(value: &Value) -> BTreeSet<String> {
    value
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Human-readable differences between two canonical policies.
pub fn changes(old: &Value, new: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let kinds = |v: &Value| v["kinds"].as_object().cloned().unwrap_or_default();
    let (before, after) = (kinds(old), kinds(new));
    for (kind, policy) in &after {
        match before.get(kind) {
            None => out.push(format!("New node kind `{kind}`")),
            Some(previous) if previous != policy => {
                let (was, now) = (strings(&previous["requires"]), strings(&policy["requires"]));
                for added in now.difference(&was) {
                    out.push(format!("`{kind}` now requires `{added}`"));
                }
                for removed in was.difference(&now) {
                    out.push(format!("`{kind}` no longer requires `{removed}`"));
                }
                if previous["automatic_retry"] != policy["automatic_retry"] {
                    out.push(format!(
                        "`{kind}` automatic retry: {}",
                        if policy["automatic_retry"] == true {
                            "on"
                        } else {
                            "off"
                        }
                    ));
                }
            }
            _ => {}
        }
    }
    for kind in before.keys().filter(|k| !after.contains_key(*k)) {
        out.push(format!("Removed node kind `{kind}`"));
    }
    for (field, label) in [("hosts", "Host"), ("extraHosts", "Tenant host")] {
        let (was, now) = (strings(&old[field]), strings(&new[field]));
        for host in now.difference(&was) {
            out.push(format!("{label} added: {host}"));
        }
        for host in was.difference(&now) {
            out.push(format!("{label} removed: {host}"));
        }
    }
    for (field, label) in [
        ("tenantHosts", "Tenant hosts"),
        ("hostsFromCredentials", "Hosts from credentials"),
        ("httpCredential", "Generic HTTP credential"),
    ] {
        if old[field] != new[field] {
            let on = new[field] == true;
            out.push(format!(
                "{label}: {}",
                if on { "allowed" } else { "removed" }
            ));
        }
    }
    let types = |v: &Value| {
        v["credentialTypes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|t| (t["id"].as_str().unwrap_or_default().to_owned(), t.clone()))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default()
    };
    let (was, now) = (types(old), types(new));
    for (id, definition) in &now {
        match was.get(id) {
            None => out.push(format!("New credential type `{id}`")),
            Some(previous) if previous != definition => {
                out.push(format!("Credential type `{id}` changed"))
            }
            _ => {}
        }
    }
    for id in was.keys().filter(|id| !now.contains_key(*id)) {
        out.push(format!("Removed credential type `{id}`"));
    }
    if old["credentialBindings"] != new["credentialBindings"] {
        out.push("Credential bindings changed".into());
    }
    if old["protocol"] != new["protocol"] {
        out.push("Protocol changed".into());
    }
    if out.is_empty() && old != new {
        out.push("Policy changed".into());
    }
    out
}

/// Binds a confirmation to tenant, project, link revision, candidate and policy.
pub fn token(
    tenant: uuid::Uuid,
    root: &str,
    revision: Option<uuid::Uuid>,
    digest: &[u8],
    manifest: &[u8],
    policy: &Value,
) -> String {
    let bytes = serde_json::to_vec(&json!([
        "wormation-dev-link-review-v1",
        tenant,
        root,
        revision,
        hex::encode(digest),
        hex::encode(Sha256::digest(manifest)),
        policy,
    ]))
    .expect("serializable review");
    hex::encode(Sha256::digest(bytes))
}

/// What a check or reload did with the current files.
#[derive(Debug, serde::Serialize)]
pub enum Outcome {
    /// The digest that runs now.
    Published(String),
    /// The project changed its reviewed policy. The last approved build
    /// stays active until an administrator approves the change.
    Review {
        active: String,
        pending: String,
        changes: Vec<String>,
        declined: bool,
    },
}

/// What an administrator reviews before trusting a protocol 0.3.0 project.
#[derive(Debug, serde::Serialize)]
pub struct Preview {
    pub package: String,
    pub version: String,
    pub protocol: String,
    pub digest: String,
    pub kinds: Vec<KindAccess>,
    pub hosts: Vec<String>,
    pub tenant_hosts: Vec<String>,
    pub hosts_from_credentials: bool,
    pub http_credential: bool,
    pub credentials: Vec<CredentialAccess>,
    /// Empty for protocol 0.2 projects, which need no review.
    pub confirmation: String,
}

#[derive(Debug, serde::Serialize)]
pub struct KindAccess {
    pub kind: String,
    pub requires: Vec<String>,
    pub automatic_retry: bool,
}

#[derive(Debug, serde::Serialize)]
pub struct CredentialAccess {
    pub id: String,
    pub label: String,
    pub origin: String,
    pub kinds: Vec<String>,
    pub required: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(extra: Value) -> Manifest {
        let mut base = json!({
            "id":"capacities","version":"1.0.0","protocol":"0.3.0",
            "kinds":["capacities.read"],"hosts":["api.capacities.io"],
            "execution":{"capacities.read":{"automatic_retry":false,"requires":["expressions","batch","http"]}},
            "credential_types":[{"id":"account","label":"Capacities","origin":"https://api.capacities.io",
                "fields":[{"name":"token","label":"API token","secret":true}],
                "auth":{"kind":"bearer","token":"token"}}],
            "credential_bindings":[{"type":"account","kinds":["capacities.read"],"required":true}]
        });
        for (key, value) in extra.as_object().unwrap() {
            base[key] = value.clone();
        }
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn allows_ordinary_http_and_rejects_installed_only_operations() {
        check(&manifest(json!({}))).unwrap();
        let clock = manifest(
            json!({"kinds":["x.clock"],"credential_types":[],"credential_bindings":[],
            "execution":{"x.clock":{"automatic_retry":true,"requires":[]}}}),
        );
        check(&clock).unwrap();
        let trigger = manifest(
            json!({"kinds":["x.event"],"credential_types":[],"credential_bindings":[],
            "execution":{"x.event":{"automatic_retry":false,"requires":["callback-trigger"]}}}),
        );
        check(&trigger).unwrap();
        // Adding it to an existing link needs a new review.
        let (before, after) = (canonical(&clock, &[]), canonical(&trigger, &[]));
        assert_ne!(before, after);
        for denied in [
            "binary-upload",
            "approval",
            "signed-response",
            "github-api",
            "http-alternative",
            "future-capability",
        ] {
            let mixed = manifest(
                json!({"kinds":["x.ok","x.bad"],"credential_types":[],"credential_bindings":[],
                "execution":{"x.ok":{"automatic_retry":true,"requires":["http"]},
                             "x.bad":{"automatic_retry":false,"requires":["http",denied]}}}),
            );
            let error = check(&mixed).unwrap_err().to_string();
            assert!(error.contains("x.bad") && error.contains(denied), "{error}");
            assert!(error.contains("Upload package"), "{error}");
        }
        let consumer = manifest(json!({"requires_provider":"p@1.0.0#00"}));
        assert!(
            check(&consumer)
                .unwrap_err()
                .to_string()
                .contains("Upload package")
        );
    }

    #[test]
    fn cosmetic_edits_keep_the_policy_and_access_changes_do_not() {
        let base = canonical(&manifest(json!({})), &[]);
        let cosmetic = canonical(&manifest(json!({"version":"9.9.9","icon":"notebook"})), &[]);
        assert_eq!(base, cosmetic);
        let host = canonical(
            &manifest(json!({"hosts":["api.capacities.io","other.example"]})),
            &[],
        );
        assert_eq!(changes(&base, &host), ["Host added: other.example"]);
        let retry = canonical(
            &manifest(json!({"execution":{"capacities.read":
            {"automatic_retry":true,"requires":["expressions","batch","http","paged-reads"]}}})),
            &[],
        );
        assert_eq!(
            changes(&base, &retry),
            [
                "`capacities.read` now requires `paged-reads`",
                "`capacities.read` automatic retry: on"
            ]
        );
        assert_ne!(
            token(uuid::Uuid::nil(), "/p", None, &[1; 32], b"m", &base),
            token(
                uuid::Uuid::nil(),
                "/p",
                Some(uuid::Uuid::nil()),
                &[1; 32],
                b"m",
                &base
            )
        );
    }
}
