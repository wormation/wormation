//! Plans 313 and 371: the access of a development link, stored with each build.
use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::tenant::Manifest;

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
    let mut policy = json!({
        "protocol": manifest.protocol,
        "kinds": manifest.execution,
        "hosts": manifest.hosts,
        "extraHosts": extra_hosts.iter().collect::<BTreeSet<_>>(),
        "tenantHosts": manifest.tenant_hosts,
        "hostsFromCredentials": manifest.hosts_from_credentials,
        "httpCredential": manifest.http_credential,
        "credentialTypes": types,
        "credentialBindings": bindings,
    });
    // Only added when present, so existing reviews stay valid.
    if manifest.credential_provider {
        policy["provider"] = json!(true);
    } else if let Some(pin) = &manifest.requires_provider {
        policy["provider"] = json!(pin);
    }
    policy
}

/// The access a project would be linked with.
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

#[test]
fn cosmetic_edits_keep_the_policy_and_access_changes_do_not() {
    let manifest = |extra: Value| -> Manifest {
        let mut base = json!({
            "id":"capacities","version":"1.0.0","protocol":"0.3.0",
            "kinds":["capacities.read"],"hosts":["api.capacities.io"],
            "execution":{"capacities.read":{"automatic_retry":false,"requires":["http"]}}
        });
        for (key, value) in extra.as_object().unwrap() {
            base[key] = value.clone();
        }
        serde_json::from_value(base).unwrap()
    };
    let base = canonical(&manifest(json!({})), &[]);
    assert_eq!(
        base,
        canonical(&manifest(json!({"version":"9.9.9","icon":"notebook"})), &[])
    );
    for access in [
        json!({"hosts":["other.example"]}),
        json!({"requires_provider":"p@1.0.0#00"}),
        json!({"execution":{"capacities.read":{"automatic_retry":true,"requires":["http"]}}}),
    ] {
        assert_ne!(base, canonical(&manifest(access), &[]));
    }
}
