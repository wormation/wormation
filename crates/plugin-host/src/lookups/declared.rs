use super::{Choice, DENIED, Page, PgPool, Resolved, UNAVAILABLE, Url, Uuid, Value};
use crate::lookup_schema::parents;
use serde_json::json;
use wormation_credentials::{Redactor, plugin::SERVICE_PATH_FIELD};
use wormation_db::{plugin_choices::Work, plugins};

/// Attach dependency metadata to the same fields used by the editor and MCP.
pub(crate) fn describe(schema: &mut Value) {
    let Some(routes) = schema["lookups"].as_object() else {
        return;
    };
    let mut metadata = json!({});
    let mut variants = json!({});
    for (name, d) in routes {
        let Some(parents) = parents(d) else { continue };
        let info = Value::Array(
            parents
                .iter()
                .map(|(key, optional)| {
                    let label = schema["fields"]
                        .as_array()
                        .and_then(|fields| fields.iter().find(|f| f["name"] == *key))
                        .and_then(|f| f["label"].as_str())
                        .unwrap_or(key);
                    json!({"name":key,"label":label,"optional":optional})
                })
                .collect(),
        );
        if let Some(target) = d["target"].as_str() {
            let entry = json!({"when":d["when"],"parents":info,"connection":d["connection"]});
            if let Some(list) = variants[target].as_array_mut() {
                list.push(entry);
            } else {
                variants[target] = json!([entry]);
            }
        } else {
            metadata[name] = info;
        }
    }
    for field in schema["fields"].as_array_mut().into_iter().flatten() {
        if let Some(info) = field["name"].as_str().and_then(|name| variants.get(name)) {
            field["lookup"] = json!("declared");
            field["lookupVariants"] = info.clone();
        }
        if let Some(info) = field["name"].as_str().and_then(|name| metadata.get(name)) {
            field["lookup"] = json!("declared");
            field["lookupParents"] = info.clone();
        }
    }
}

pub(super) fn literal(s: &str) -> bool {
    s.len() <= 512
        && !matches!(s.trim(), "." | "..")
        && !s.contains("{{")
        && !s.chars().any(char::is_control)
}

pub(super) fn validate_parents(d: &Value, values: &Value) -> Option<()> {
    let expected = parents(d)?;
    for (name, allowed) in d["when"].as_object().into_iter().flatten() {
        if !allowed.as_array()?.contains(&values[name]) {
            return None;
        }
    }
    if let Some(scope) = d["scope"].as_str()
        && d.get("inherit").is_none()
        && values[scope].as_str().is_some_and(|v| !v.trim().is_empty())
    {
        return None;
    }
    for (k, v) in values.as_object()? {
        if !expected.contains_key(k) || !literal(v.as_str()?) {
            return None;
        }
    }
    expected
        .iter()
        .all(|(k, optional)| *optional || values[k].as_str().is_some_and(|s| !s.trim().is_empty()))
        .then_some(())
}

pub(super) async fn connection(
    pool: &PgPool,
    tenant: Uuid,
    task: &Work,
    source: &Resolved,
    hosts: &mut Vec<String>,
) -> Result<Option<Resolved>, &'static str> {
    let Some(id) = &task.recipe else {
        if task
            .declaration
            .as_ref()
            .is_some_and(|d| d.get("connection").is_some())
        {
            return Err(DENIED);
        }
        if task.declaration.is_some()
            && !matches!(
                source.kind.as_str(),
                "httpBearer" | "httpHeader" | "httpBasic"
            )
        {
            return Err(DENIED);
        }
        return Ok(None);
    };
    if !source.kind.starts_with("plugin:") {
        return Err(DENIED);
    }
    let grant = if task.dev {
        plugins::granted_dev_recipe(pool, tenant, task.installation, id).await
    } else {
        plugins::granted_recipe(pool, tenant, id).await
    }
    .map_err(|_| UNAVAILABLE)?
    .ok_or(DENIED)?;
    let definition = &grant.recipe.definition;
    let mut http = definition
        .http(source, grant.destinations())
        .map_err(|_| DENIED)?;
    let base = definition.service_path(source).map_err(|_| DENIED)?;
    if let Some(d) = &task.declaration
        && let Some(connection) = d["connection"].as_str()
    {
        if definition.id != connection {
            return Err(DENIED);
        }
        if let Some(k) = d["inherit"].as_str() {
            if !definition.fields.iter().any(|f| f.name == k && !f.secret) {
                return Err(DENIED);
            }
            if let Some(value) = source.public.get(k) {
                http.public.insert("lookupScope".into(), value.clone());
            }
        }
    }
    if !base.is_empty() {
        http.public.insert(SERVICE_PATH_FIELD.into(), base.into());
    }
    if grant.hosts_from_credentials && definition.credential_origin() {
        let origin = Url::parse(&http.public["origin"]).map_err(|_| DENIED)?;
        if origin.port().is_none() {
            hosts.push(origin.host_str().ok_or(DENIED)?.to_owned());
        }
    }
    Ok(Some(http))
}

pub(super) fn url(d: &Value, task: &Work, auth: &Resolved) -> Option<Url> {
    let mut url = Url::parse(auth.public.get("origin")?).ok()?;
    if url.scheme() != "https" || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    if let Some(base) = auth.public.get(SERVICE_PATH_FIELD) {
        url.set_path(base);
    }
    {
        let mut path = url.path_segments_mut().ok()?;
        path.pop_if_empty();
        for segment in d["path"].as_str()?.strip_prefix('/')?.split('/') {
            if let Some(key) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                if d["scope"] == key {
                    let requested = task.parents[key].as_str().unwrap_or_default().trim();
                    if requested == "/" {
                        continue;
                    }
                    let value = if requested.is_empty() {
                        auth.public.get("lookupScope").map_or("", |v| v.trim())
                    } else {
                        requested
                    };
                    if value.is_empty() {
                        continue;
                    }
                    if value.len() > 512
                        || !value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        return None;
                    }
                    path.push(value);
                    continue;
                }
                let value = task.parents[key].as_str()?;
                if !literal(value)
                    || value.contains(['\\', ';', '%'])
                    || value.split('/').any(|p| matches!(p, "." | ".."))
                {
                    return None;
                }
                path.push(value);
            } else {
                path.push(segment);
            }
        }
    }
    for (key, spec) in d["query"].as_object().into_iter().flatten() {
        let value = if let Some(v) = spec["value"].as_str() {
            v
        } else {
            let value = task.parents[spec["field"].as_str()?]
                .as_str()
                .unwrap_or_default();
            if value.trim().is_empty() && spec["optional"] == true {
                continue;
            }
            value
        };
        url.query_pairs_mut().append_pair(key, value);
    }
    if let Some(name) = d["search"].as_str()
        && !task.search.is_empty()
    {
        url.query_pairs_mut().append_pair(name, &task.search);
    }
    let page = &d["page"];
    if let Some(param) = page["param"].as_str() {
        url.query_pairs_mut()
            .append_pair(param, &task.page.to_string());
        if let Some(size) = page["size"].as_str() {
            url.query_pairs_mut().append_pair(size, "25");
        }
    } else if let Some(cursor) = &task.cursor {
        url.query_pairs_mut()
            .append_pair(page["cursor"].as_str()?, cursor);
    }
    Some(url)
}

fn scalar(row: &Value, ptr: &Value) -> Option<String> {
    match row.pointer(ptr.as_str()?)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
        _ => None,
    }
}

fn clean(s: &str, redactors: &[Redactor<'_>]) -> bool {
    !s.trim().is_empty() && !s.contains('\0') && redactors.iter().all(|r| r.redact(s) == s)
}

fn choice(row: &Value, d: &Value, redactors: &[Redactor<'_>]) -> Option<Choice> {
    let text = |ptr: &Value| {
        let mut s = scalar(row, ptr)?;
        s.retain(|c| !c.is_control() && !matches!(c,'\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'));
        clean(&s, redactors).then_some(s)
    };
    let value = scalar(row, &d["value"])?;
    if value.len() > 512
        || value.contains("{{")
        || value.chars().any(char::is_control)
        || !clean(&value, redactors)
    {
        return None;
    }
    Some(Choice {
        label: d["label"].as_array()?.iter().find_map(text)?,
        detail: text(&d["detail"]).unwrap_or_default(),
        value,
    })
}

pub(super) fn project(
    d: &Value,
    task: &Work,
    body: &[u8],
    redactors: &[Redactor<'_>],
) -> Option<(Page, Option<String>)> {
    let json: Value = serde_json::from_slice(body).ok()?;
    let mut rows = json.pointer(d["items"].as_str()?)?.as_array()?;
    if let Some(w) = d.get("within") {
        let wanted = task.parents[w["field"].as_str()?].as_str()?;
        let Some(row) = rows
            .iter()
            .find(|row| scalar(row, &w["match"]).as_deref() == Some(wanted))
        else {
            return Some((Page::default(), None));
        };
        rows = row.pointer(w["items"].as_str()?)?.as_array()?;
    }
    let mut page = Page::default();
    let limit = if d.get("page").is_some() { 25 } else { 100 };
    let search = task.search.to_lowercase();
    // Reserve room for the envelope, continuation and jsonb's whitespace.
    let mut remaining = 32768usize - 192;
    for row in rows {
        let Some(ch) = choice(row, d, redactors) else {
            page.skipped += 1;
            continue;
        };
        if d.get("search").is_none()
            && !search.is_empty()
            && !ch.label.to_lowercase().contains(&search)
            && !ch.detail.to_lowercase().contains(&search)
        {
            continue;
        }
        let size = serde_json::to_vec(&ch).ok()?.len() + 10;
        if page.choices.len() >= limit || size > remaining {
            page.truncated = true;
            continue;
        }
        remaining -= size;
        page.choices.push(ch);
    }
    let cursor = scalar(&json, &d["page"]["next"])
        .filter(|s| s.len() <= 2048 && clean(s, redactors) && !s.chars().any(char::is_control));
    if cursor.is_some() || (d["page"].get("param").is_some() && rows.len() >= 25) {
        page.continuation = Some(Uuid::new_v4());
    }
    Some((page, cursor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lookups::requirements;

    fn task() -> Work {
        Work {
            installation: Uuid::nil(),
            declaration: None,
            dev: false,
            recipe: None,
            profile: "id".into(),
            parent: None,
            parents: json!({"scope":"a/b","group":"β"}),
            search: String::new(),
            cursor: None,
            page: 1,
        }
    }

    #[test]
    fn validation_and_discovery() {
        let cases: Value =
            serde_json::from_str(include_str!("../../fixtures/declared-lookups.json")).unwrap();
        let form = |route: &Value| json!({"fields":cases["fields"],"lookups":{"id":route}});
        let valid = &cases["valid"][0];
        let mut policy = ["http".to_owned()].into();
        assert!(requirements(&form(valid), &mut Default::default()).is_err());
        for d in cases["valid"].as_array().unwrap() {
            requirements(&form(d), &mut policy).unwrap();
        }
        assert!(policy.contains("choices:id"));
        let mut schema = form(valid);
        describe(&mut schema);
        assert_eq!(
            schema["fields"][5]["lookupParents"],
            json!([
                {"name":"group","label":"Group","optional":true},
                {"name":"scope","label":"Scope","optional":false}
            ])
        );
        for change in cases["invalidOverrides"].as_array().unwrap() {
            let mut d = valid.clone();
            d.as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            assert!(requirements(&form(&d), &mut policy).is_err(), "{change}");
        }
        for field in ["missing", "scope", "group"] {
            let bad = json!({"fields":cases["fields"],"lookups":{(field):valid}});
            assert!(requirements(&bad, &mut policy).is_err());
        }
        let mut schema = form(valid);
        schema["fields"][5]["lookup"] = json!("projects");
        assert!(requirements(&schema, &mut policy).is_err());
        let mut schema = form(valid);
        schema["protectedHttp"] = json!({});
        assert!(requirements(&schema, &mut policy).is_err());
        let mut schema = form(valid);
        schema["lookups"]["id"]["detail"] = json!(format!("/{}", "é".repeat(128)));
        assert!(requirements(&schema, &mut policy).is_err());
        let mut schema = form(valid);
        schema["lookups"]["id"]["path"] = json!("/a/{scope}/{group}/{b}/{c}/{d}");
        assert!(parents(&schema["lookups"]["id"]).is_none());
    }

    #[test]
    fn scoped_routes_bind_selection_and_page_to_the_service_path() {
        let cases: Value =
            serde_json::from_str(include_str!("../../fixtures/declared-lookups.json")).unwrap();
        let paas = &cases["valid"][1];
        let saas = &cases["valid"][2];
        let mut schema = json!({"fields":cases["fields"],"lookups":{"shop":paas,"instance":saas}});
        let mut grants = ["http".to_owned()].into();
        requirements(&schema, &mut grants).unwrap();
        assert!(grants.contains("choices:shop") && grants.contains("choices:instance"));
        let mut conflict = schema.clone();
        conflict["lookups"]["other"] = paas.clone();
        assert!(requirements(&conflict, &mut grants).is_err());
        describe(&mut schema);
        assert_eq!(
            schema["fields"][5]["lookupVariants"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let auth = Resolved {
            kind: "httpBearer".into(),
            secrets: Default::default(),
            public: [
                ("origin".into(), "https://service.example".into()),
                (SERVICE_PATH_FIELD.into(), "/base".into()),
                ("lookupScope".into(), "default".into()),
            ]
            .into(),
        };
        let mut job = task();
        job.page = 2;
        job.parents = json!({"group":"all"});
        assert!(validate_parents(paas, &job.parents).is_some());
        assert_eq!(
            url(paas, &job, &auth).unwrap().as_str(),
            "https://service.example/base/rest/default/V1/products?searchCriteria%5BcurrentPage%5D=2&searchCriteria%5BpageSize%5D=25"
        );
        assert_eq!(url(saas, &job, &auth).unwrap().path(), "/base/V1/products");
        for (code, expected) in [
            ("/", "/base/rest/V1/products"),
            ("all", "/base/rest/all/V1/products"),
            ("de", "/base/rest/de/V1/products"),
        ] {
            job.parents["scope"] = json!(code);
            assert!(validate_parents(saas, &job.parents).is_none());
            assert_eq!(url(paas, &job, &auth).unwrap().path(), expected);
        }
        for bad in ["../path", "%2f", "store/view", "{sku}", "a?b"] {
            job.parents["scope"] = json!(bad);
            assert!(url(paas, &job, &auth).is_none());
        }
        assert!(validate_parents(paas, &json!({"group":"other"})).is_none());
    }

    #[test]
    fn route_is_below_the_service_and_parameters_are_encoded_once() {
        let auth = Resolved {
            kind: "httpBearer".into(),
            secrets: Default::default(),
            public: [
                ("origin".into(), "https://service.example".into()),
                (SERVICE_PATH_FIELD.into(), "/base".into()),
            ]
            .into(),
        };
        let d = json!({"path":"/api/{scope}/list","query":{"filter":{"field":"group","optional":true}},
            "search":"q","page":{"param":"page","size":"limit"},"items":"","label":[""],"value":""});
        let mut job = task();
        job.search = "&next=2".into();
        assert_eq!(
            url(&d, &job, &auth).unwrap().as_str(),
            "https://service.example/base/api/a%2Fb/list?filter=%CE%B2&q=%26next%3D2&page=1&limit=25"
        );
        job.parents = json!({"scope":"?x=1"});
        assert_eq!(
            url(&d, &job, &auth).unwrap().as_str(),
            "https://service.example/base/api/%3Fx=1/list?q=%26next%3D2&page=1&limit=25"
        );
        for values in [
            json!({}),
            json!({"scope":"."}),
            json!({"scope":".."}),
            json!({"scope":"{{x}}"}),
            json!({"scope":"ok","extra":"!"}),
        ] {
            assert!(validate_parents(&d, &values).is_none());
        }
        job.parents = json!({"scope":"../escape"});
        assert!(url(&d, &job, &auth).is_none());
        job.cursor = Some("private&next".into());
        assert_eq!(
            url(
                &json!({"path":"/list","page":{"cursor":"after","next":"/next"}}),
                &job,
                &auth
            )
            .unwrap()
            .query(),
            Some("after=private%26next")
        );
    }

    #[test]
    fn projection_skips_bad_rows_and_keeps_cursors_private() {
        let d = json!({"items":"/groups","within":{"field":"group","match":"/key","items":"/rows"},
            "label":["/title","/slug"],"value":"/id","detail":"/locale","page":{"cursor":"after","next":"/next"}});
        let body = json!({"groups":[{"key":"β","rows":[
            {"title":"","slug":"<b>\u{202e}Hello\n","id":42,"locale":"en"},
            {"title":"bad","id":"{{x}}"},{"title":"bad","id":"line\nbreak"},{"title":"bad","id":1.5},
            {"title":"secret","id":"no"},{"id":"only"},{"title":"big","id":"x".repeat(513)}
        ]}],"next":"upstream-token"});
        let secrets = wormation_credentials::SecretFields::default();
        let (page, cursor) = project(
            &d,
            &task(),
            body.to_string().as_bytes(),
            &[secrets.redactor(&["secret"])],
        )
        .unwrap();
        assert_eq!(page.skipped, 6);
        assert_eq!(page.choices[0].label, "<b>Hello");
        assert_eq!(page.choices[0].detail, "en");
        assert_eq!(page.choices[0].value, "42");
        assert!(page.continuation.is_some());
        assert_eq!(cursor.as_deref(), Some("upstream-token"));
        assert!(
            !serde_json::to_string(&page)
                .unwrap()
                .contains("upstream-token")
        );
        assert!(project(&d, &task(), b"{}", &[]).is_none());
        assert!(
            project(&d, &task(), br#"{"groups":[]}"#, &[])
                .unwrap()
                .0
                .choices
                .is_empty()
        );
    }

    #[test]
    fn limits_and_local_search_apply_after_projection() {
        let mut d = json!({"items":"","label":["/title"],"value":"/id","detail":"/detail"});
        let rows: Vec<_> = (0..105)
            .map(|i| json!({"title":"item","id":i,"detail":format!("row {i}")}))
            .collect();
        let body = serde_json::to_vec(&rows).unwrap();
        let (page, _) = project(&d, &task(), &body, &[]).unwrap();
        assert!(page.truncated && page.continuation.is_none());
        assert_eq!(page.choices.len(), 100);
        let mut job = task();
        job.search = "ROW 104".into();
        let (page, _) = project(&d, &job, &body, &[]).unwrap();
        assert_eq!(page.choices[0].value, "104");
        assert!(!page.truncated);
        d["page"] = json!({"param":"p"});
        let (page, _) =
            project(&d, &task(), &serde_json::to_vec(&rows[..25]).unwrap(), &[]).unwrap();
        assert!(page.continuation.is_some());
        assert_eq!(page.choices.len(), 25);
        assert!(
            project(&d, &task(), b"[]", &[])
                .unwrap()
                .0
                .choices
                .is_empty()
        );
    }
}
