//! Descriptor checks shared with the Rust forms helper. No guest or network access.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn only(v: &Value, keys: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str())))
}

fn key(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !matches!(s, "credential" | "constructor" | "prototype" | "__proto__")
}

fn literal(s: &str) -> bool {
    !s.contains("{{") && !s.chars().any(|c| c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

fn pointer(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() <= 256
            && literal(s)
            && (s.is_empty() || s.starts_with('/'))
            && s.split('~')
                .skip(1)
                .all(|part| part.starts_with(['0', '1']))
    })
}

// Require a canonical DNS name. Numeric final labels can be interpreted as IPs.
fn public_host(host: &str) -> bool {
    host.len() <= 253
        && host
            .rsplit_once('.')
            .is_some_and(|(_, tld)| tld.len() >= 2 && tld.bytes().all(|c| c.is_ascii_lowercase()))
        && host.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

fn parameter(name: &str, seen: &BTreeSet<String>) -> bool {
    let mut parts = name.split('[');
    let atom = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    };
    name.len() <= 64
        && atom(parts.next().unwrap())
        && parts
            .enumerate()
            .all(|(i, part)| i < 8 && part.strip_suffix(']').is_some_and(atom))
        && !seen.iter().any(|other| {
            other == name
                || other.strip_prefix(name).is_some_and(|s| s.starts_with('['))
                || name.strip_prefix(other).is_some_and(|s| s.starts_with('['))
        })
}

/// The connection types a scoped route applies to: one ID or a list of
/// distinct IDs that share the route.
pub(crate) fn connections(d: &Value) -> Option<Vec<&str>> {
    let ids = match &d["connection"] {
        Value::Array(list) if (2..=16).contains(&list.len()) => {
            list.iter().map(Value::as_str).collect::<Option<Vec<_>>>()?
        }
        value => vec![value.as_str()?],
    };
    let distinct = ids.iter().collect::<BTreeSet<_>>().len() == ids.len();
    (distinct && ids.iter().all(|id| key(id))).then_some(ids)
}

/// Return each parent and whether it may be omitted. A required use wins.
pub(crate) fn parents(d: &Value) -> Option<BTreeMap<String, bool>> {
    if !only(
        d,
        &[
            "path",
            "query",
            "search",
            "page",
            "items",
            "within",
            "label",
            "value",
            "detail",
            "target",
            "connection",
            "when",
            "scope",
            "inherit",
            "publicHost",
            "mapValues",
            "bodyMiB",
        ],
    ) || !pointer(&d["items"])
        || !pointer(&d["value"])
        || d.get("detail").is_some_and(|v| !pointer(v))
        || !d["label"]
            .as_array()
            .is_some_and(|a| (1..=2).contains(&a.len()) && a.iter().all(pointer))
    {
        return None;
    }
    if let Some(host) = d.get("publicHost") {
        if !public_host(host.as_str()?)
            || ["target", "page", "search", "within"]
                .iter()
                .any(|k| d.get(k).is_some())
            || d.get("mapValues").is_some_and(|v| v != true)
            || d.get("bodyMiB")
                .is_some_and(|v| v != 2 && !(v == 10 && d["mapValues"] == true))
        {
            return None;
        }
        if d["mapValues"] == true {
            let name = d["items"].as_str()?.strip_prefix('/')?;
            if name.is_empty() || name.contains(['/', '~']) {
                return None;
            }
        }
    } else if d.get("mapValues").is_some() || d.get("bodyMiB").is_some() {
        return None;
    }
    let mut result = BTreeMap::new();
    let path = d["path"].as_str()?;
    if path.len() > 256 || !path.starts_with('/') || path.contains("..") {
        return None;
    }
    for segment in path[1..].split('/') {
        if let Some(name) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            result.insert(name.to_owned(), false);
        } else if segment.is_empty()
            || segment == "."
            || !segment
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.~".contains(&c))
        {
            return None;
        }
    }
    if d.get("target").is_some() {
        if !key(d["target"].as_str()?) {
            return None;
        }
        connections(d)?;
        let selectors = d["when"].as_object()?;
        if selectors.is_empty() {
            return None;
        }
        for (k, options) in selectors {
            let values = options.as_array()?;
            if values.is_empty()
                || !values.iter().all(|v| {
                    v.as_str()
                        .is_some_and(|s| !s.trim().is_empty() && literal(s))
                })
            {
                return None;
            }
            result.insert(k.clone(), false);
        }
        if let Some(scope) = d.get("scope") {
            let k = scope.as_str()?;
            let count = path.split('/').filter(|s| *s == format!("{{{k}}}")).count();
            if selectors.contains_key(k)
                || count > 1
                || (count == 1) != d.get("inherit").is_some()
                || d.get("inherit")
                    .is_some_and(|v| !v.as_str().is_some_and(key))
            {
                return None;
            }
            result.insert(k.to_owned(), true);
        } else if d.get("inherit").is_some() {
            return None;
        }
    } else if ["connection", "when", "scope", "inherit"]
        .iter()
        .any(|k| d.get(k).is_some())
    {
        return None;
    }
    let mut params = BTreeSet::new();
    let mut add = |name: &str| {
        parameter(name, &params) && params.insert(name.to_owned()) && params.len() <= 8
    };
    if let Some(query) = d.get("query") {
        for (name, spec) in query.as_object()? {
            if !add(name) {
                return None;
            }
            if only(spec, &["value"]) {
                if !literal(spec["value"].as_str()?) {
                    return None;
                }
            } else if only(spec, &["a1Header"]) {
                result.insert(spec["a1Header"].as_str()?.to_owned(), false);
            } else if only(spec, &["field", "optional"]) {
                let optional = match spec.get("optional") {
                    Some(v) => v.as_bool()?,
                    None => false,
                };
                let name = spec["field"].as_str()?.to_owned();
                *result.entry(name).or_insert(true) &= optional;
            } else {
                return None;
            }
        }
    }
    if let Some(search) = d.get("search")
        && !add(search.as_str()?)
    {
        return None;
    }
    if let Some(page) = d.get("page") {
        if only(page, &["param", "size"]) {
            if !add(page["param"].as_str()?) {
                return None;
            }
            if let Some(size) = page.get("size")
                && !add(size.as_str()?)
            {
                return None;
            }
        } else if !only(page, &["cursor", "next"])
            || !add(page["cursor"].as_str()?)
            || !pointer(&page["next"])
        {
            return None;
        }
    }
    if let Some(within) = d.get("within") {
        if !only(within, &["match", "field", "items"])
            || !pointer(&within["match"])
            || !pointer(&within["items"])
        {
            return None;
        }
        result.insert(within["field"].as_str()?.to_owned(), false);
    }
    (result.len() <= 4 && result.keys().all(|k| key(k))).then_some(result)
}

pub(crate) fn validate(schema: &Value) -> Result<(), String> {
    let fields = schema["fields"].as_array().map_or(&[][..], Vec::as_slice);
    let profiles = fields.iter().filter(|f| f.get("lookup").is_some()).count();
    if profiles > 16 {
        return Err("lookups: too many profiles".into());
    }
    let Some(declared) = schema.get("lookups") else {
        return Ok(());
    };
    let declared = declared.as_object().ok_or("lookups: expected an object")?;
    if let Some(host) = declared.values().find_map(|d| d.get("publicHost"))
        && (profiles != 0
            || declared.values().any(|d| {
                d.get("publicHost") != Some(host)
                    || (d["bodyMiB"] == 10 && schema["httpBodyMiB"] != 10)
            }))
    {
        return Err(
            "lookups: public choices require one fixed host and an approved body budget".into(),
        );
    }
    if profiles + declared.len() > 16
        || schema.get("protectedHttp").is_some()
        || schema.to_string().len() > 32768
    {
        return Err("lookups: invalid form or too many lookups".into());
    }
    let index = |name: &str| {
        let mut matches = fields.iter().enumerate().filter(|(_, f)| f["name"] == name);
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    };
    let mut prior = Vec::<(&str, &Value)>::new();
    for (name, d) in declared {
        let invalid = || format!("lookups.{name}: invalid declaration, target or parent");
        let target = d["target"].as_str().unwrap_or(name);
        let (i, field) = index(target).ok_or_else(invalid)?;
        if !key(name)
            || !(field["type"] == "string"
                || (field["type"] == "keyValue"
                    && field["widget"] == "columnMapping"
                    && field["expression"] == true
                    && field["templateKeyValues"] == true))
            || field.get("lookup").is_some()
            || field.get("lookupParent").is_some()
        {
            return Err(invalid());
        }
        for parent in parents(d).ok_or_else(invalid)?.keys() {
            let (j, f) = index(parent).ok_or_else(invalid)?;
            if j >= i || !matches!(f["type"].as_str(), Some("string" | "select")) {
                return Err(invalid());
            }
            if let Some(options) = d["when"][parent].as_array()
                && (f["type"] != "select"
                    || !options.iter().all(|v| {
                        f["options"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|o| o["value"] == *v))
                    }))
            {
                return Err(invalid());
            }
            if d["scope"] == *parent && f["type"] != "string" {
                return Err(invalid());
            }
        }
        for &(t, old) in &prior {
            if t != target {
                continue;
            }
            let disjoint = d["when"].as_object().is_some_and(|when| {
                when.iter().any(|(k, values)| {
                    old["when"][k]
                        .as_array()
                        .is_some_and(|a| values.as_array().unwrap().iter().all(|v| !a.contains(v)))
                })
            });
            let shared = connections(d).is_some_and(|ids| {
                connections(old).is_some_and(|old| ids.iter().any(|id| old.contains(id)))
            });
            if old.get("target").is_none() || d.get("target").is_none() || (shared && !disjoint) {
                return Err(invalid());
            }
        }
        prior.push((target, d));
    }
    Ok(())
}
