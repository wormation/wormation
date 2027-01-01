//! Compares two versions of a plugin-owned OAuth type for one saved account.
//! Only the routes of its access choice may differ (plan 507).
use super::{Auth, Definition, Permission, Route, valid_permission};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The HTTP access that changes when another version uses the account.
/// A route covers its own path and everything below it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routes {
    /// Stored value of the account's locked access choice.
    pub access: String,
    pub access_label: String,
    /// Target routes that the original contract does not cover.
    pub added: Vec<Route>,
    /// Original routes that the target no longer covers.
    pub removed: Vec<Route>,
}

/// Whether routes can be compared at all. Other types need an exact match.
pub fn eligible(definition: &Definition) -> bool {
    definition.origin.is_some() && definition.auth.selectable_access()
}

/// The reason returned on failure is safe to show and cannot be overridden.
pub fn compare(
    source: &Definition,
    target: &Definition,
    access: Option<&str>,
) -> Result<Routes, &'static str> {
    const UNSUPPORTED: &str = "This authentication method requires an exact match";
    let (Some(before), Some(after)) = (permissions(source), permissions(target)) else {
        return Err(UNSUPPORTED);
    };
    if source.origin.is_none() {
        return Err(UNSUPPORTED);
    }
    let access = access
        .filter(|a| !a.is_empty())
        .ok_or("The saved access level is missing. Create a new credential")?;
    if source.id != target.id || source.origin != target.origin {
        return Err("Credential type or destination changed");
    }
    if choices(before) != choices(after) {
        return Err("Access choices changed. Create a new credential");
    }
    if scopes(before) != scopes(after) {
        return Err(
            "Requested OAuth scopes changed. Create a new credential and authorize it again",
        );
    }
    if fields(source) != fields(target) {
        return Err("Credential fields changed");
    }
    if endpoints(&source.auth) != endpoints(&target.auth) {
        return Err("OAuth endpoints changed");
    }
    if json(&source.auth.lookup()) != json(&target.auth.lookup()) {
        return Err("Field lookup access changed");
    }
    if source.test_path != target.test_path {
        return Err("Connection test path changed");
    }
    if source.expose != target.expose {
        return Err("Connection data passed to the plugin changed");
    }
    // Catch every authentication setting not named above, now or later.
    if json(&without_routes(&source.auth)) != json(&without_routes(&target.auth)) {
        return Err("Authentication settings changed");
    }
    const INCOMPLETE: &str = "The saved access level has no complete contract to compare";
    let select = |definition: &Definition, permissions: &[Permission]| {
        permissions
            .iter()
            .find(|p| p.value == access)
            .filter(|p| valid_permission(&p.scope, &p.routes, definition.test_path.as_deref()))
            .map(|p| p.routes.clone())
            .ok_or(INCOMPLETE)
    };
    let before = select(source, before)?;
    let after = select(target, after)?;
    Ok(Routes {
        access: access.to_owned(),
        access_label: label(source, access),
        added: uncovered(&after, &before),
        removed: uncovered(&before, &after),
    })
}

fn permissions(definition: &Definition) -> Option<&[Permission]> {
    match &definition.auth {
        Auth::OAuth2AuthorizationCode { permissions, .. } if !permissions.is_empty() => {
            Some(permissions)
        }
        _ => None,
    }
}

/// Routes are prefixes, so a rule adds nothing only if one other rule covers it.
fn uncovered(routes: &[Route], by: &[Route]) -> Vec<Route> {
    routes
        .iter()
        .filter(|r| !by.iter().any(|b| b.allows(&r.method, &r.path)))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn label(definition: &Definition, access: &str) -> String {
    definition
        .fields
        .iter()
        .filter(|f| f.name == "access")
        .flat_map(|f| &f.options)
        .find(|o| o.value == access)
        .map_or(access, |o| &o.label)
        .to_owned()
}

fn choices(permissions: &[Permission]) -> BTreeSet<&str> {
    permissions.iter().map(|p| p.value.as_str()).collect()
}

fn scopes(permissions: &[Permission]) -> BTreeSet<(&str, &str)> {
    permissions
        .iter()
        .map(|p| (p.value.as_str(), p.scope.as_str()))
        .collect()
}

fn fields(definition: &Definition) -> BTreeSet<(&str, bool, bool, BTreeSet<&str>)> {
    definition
        .fields
        .iter()
        .map(|f| {
            let options = f.options.iter().map(|o| o.value.as_str()).collect();
            (f.name.as_str(), f.secret, f.required, options)
        })
        .collect()
}

fn endpoints(auth: &Auth) -> Option<(&str, &str)> {
    match auth {
        Auth::OAuth2AuthorizationCode {
            authorization_url,
            token_url,
            ..
        } => Some((authorization_url, token_url)),
        _ => None,
    }
}

fn without_routes(auth: &Auth) -> Auth {
    let mut auth = auth.clone();
    if let Auth::OAuth2AuthorizationCode { permissions, .. } = &mut auth {
        for permission in permissions.iter_mut() {
            permission.routes.clear();
        }
        permissions.sort_by(|a, b| a.value.cmp(&b.value));
    }
    auth
}

fn json(value: &impl Serialize) -> serde_json::Value {
    serde_json::to_value(value).expect("serializable plugin definition")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn calendar(edit: Value) -> Value {
        json!({
            "id":"calendar","label":"Google · Calendar","origin":"https://www.googleapis.com",
            "fields":[
                {"name":"access","label":"Access","secret":false,"default":"read","options":[
                    {"value":"read","label":"Read only"},{"value":"edit","label":"Read and write"}]},
                {"name":"client_id","label":"Client ID","secret":false},
                {"name":"client_secret","label":"Client secret","secret":true}],
            "auth":{"kind":"oauth2_authorization_code","client_id":"client_id","client_secret":"client_secret",
                "authorization_url":"https://accounts.google.com/o/oauth2/v2/auth",
                "token_url":"https://oauth2.googleapis.com/token","offline":true,
                "lookup":{"scope":"calendarlist.readonly","path":"/calendar/v3/users/me/calendarList"},
                "permissions":[
                    {"value":"read","scope":"events.readonly","routes":[{"method":"GET","path":"/v3/calendars"}]},
                    {"value":"edit","scope":"events","routes":edit}]}
        })
    }

    fn parse(value: &Value) -> Definition {
        serde_json::from_value(value.clone()).unwrap()
    }

    fn routes(list: &[(&str, &str)]) -> Value {
        list.iter()
            .map(|(method, path)| json!({"method":method,"path":path}))
            .collect()
    }

    fn shown(routes: &[Route]) -> Vec<String> {
        routes
            .iter()
            .map(|r| format!("{} {}", r.method, r.path))
            .collect()
    }

    const C: &str = "/v3/calendars";

    #[test]
    fn reports_only_the_routes_of_the_saved_choice() {
        let old = parse(&calendar(routes(&[("GET", C), ("POST", C), ("PATCH", C)])));
        let new = parse(&calendar(routes(&[
            ("DELETE", C),
            ("PATCH", C),
            ("POST", C),
            ("GET", C),
        ])));
        let read = compare(&old, &new, Some("read")).unwrap();
        assert!(read.added.is_empty() && read.removed.is_empty());
        assert_eq!(read.access_label, "Read only");
        let edit = compare(&old, &new, Some("edit")).unwrap();
        assert_eq!(shown(&edit.added), ["DELETE /v3/calendars"]);
        assert!(edit.removed.is_empty());
        // A rollback to the older contract only restricts the account.
        let back = compare(&new, &old, Some("edit")).unwrap();
        assert!(back.added.is_empty());
        assert_eq!(shown(&back.removed), ["DELETE /v3/calendars"]);
        for missing in [None, Some(""), Some("admin")] {
            assert!(compare(&old, &new, missing).is_err(), "{missing:?}");
        }
    }

    #[test]
    fn compares_prefixes_at_segment_boundaries() {
        let old = parse(&calendar(routes(&[("GET", "/events"), ("POST", "/a/b")])));
        for (target, added, removed) in [
            (
                vec![("GET", "/events/one"), ("POST", "/a/b")],
                vec![],
                vec!["GET /events"],
            ),
            (
                vec![("GET", "/events2"), ("GET", "/events"), ("POST", "/a/b")],
                vec!["GET /events2"],
                vec![],
            ),
            (
                vec![("GET", "/events"), ("POST", "/a")],
                vec!["POST /a"],
                vec![],
            ),
            (
                vec![("POST", "/a/b"), ("GET", "/events"), ("GET", "/events")],
                vec![],
                vec![],
            ),
            (
                vec![("DELETE", "/events"), ("DELETE", "/events")],
                vec!["DELETE /events"],
                vec!["GET /events", "POST /a/b"],
            ),
        ] {
            let result = compare(&old, &parse(&calendar(routes(&target))), Some("edit")).unwrap();
            assert_eq!(shown(&result.added), added, "{target:?}");
            assert_eq!(shown(&result.removed), removed, "{target:?}");
        }
    }

    #[test]
    fn blocks_every_other_contract_change() {
        let base = calendar(routes(&[("GET", C)]));
        let old = parse(&base);
        for (path, value, reason) in [
            ("/id", json!("other"), "destination"),
            ("/origin", json!("https://evil.example"), "destination"),
            ("/origin", Value::Null, "destination"),
            (
                "/auth/permissions/0/scope",
                json!("events.all"),
                "scopes changed",
            ),
            (
                "/auth/permissions/1/scope",
                json!("events.all"),
                "scopes changed",
            ),
            ("/auth/permissions/0/value", json!("list"), "Access choices"),
            (
                "/auth/authorization_url",
                json!("https://evil.example/auth"),
                "endpoints",
            ),
            (
                "/auth/token_url",
                json!("https://evil.example/token"),
                "endpoints",
            ),
            ("/auth/lookup/path", json!("/v3/other"), "lookup"),
            ("/auth/lookup/scope", json!("other"), "lookup"),
            ("/auth/offline", json!(false), "Authentication settings"),
            (
                "/auth/client_id",
                json!("access"),
                "Authentication settings",
            ),
            ("/fields/1/secret", json!(true), "fields"),
            ("/fields/0/options/0/value", json!("list"), "fields"),
            ("/auth/permissions/0/routes", json!([]), "complete contract"),
        ] {
            let mut changed = base.clone();
            *changed.pointer_mut(path).unwrap() = value;
            let error = compare(&old, &parse(&changed), Some("read")).unwrap_err();
            assert!(error.contains(reason), "{path}: {error}");
        }
        for (key, value, reason) in [
            ("test_path", json!("/v3/calendars/me"), "test path"),
            ("expose", json!(true), "Connection data"),
        ] {
            let mut changed = base.clone();
            changed[key] = value;
            let error = compare(&old, &parse(&changed), Some("read")).unwrap_err();
            assert!(error.contains(reason), "{key}: {error}");
        }
        // Labels and defaults are presentation.
        let mut relabeled = base.clone();
        relabeled["label"] = json!("Calendar");
        relabeled["fields"][0]["options"][0]["label"] = json!("Viewer");
        assert!(compare(&old, &parse(&relabeled), Some("read")).is_ok());
        // Other OAuth types keep the exact comparison.
        let mut single = base;
        single["auth"]["permissions"] = json!([]);
        assert!(!eligible(&parse(&single)));
        assert!(compare(&parse(&single), &parse(&single), Some("read")).is_err());
    }
}
