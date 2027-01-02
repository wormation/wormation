use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::{Value, json};
use wormation_db::versions::Version;
use wormation_engine::{Edge, FlowDefinition};

#[derive(serde::Serialize)]
pub struct SchedulePreview {
    pub node_id: String,
    pub timezone: String,
    pub next_at: Option<String>,
}

/// Use the scheduler's own occurrence calculation, then show the wall time
/// and offset that will apply at the next tick (including DST changes).
pub fn schedules<'a>(
    nodes: impl Iterator<Item = &'a wormation_engine::Node>,
    zone: chrono_tz::Tz,
    now: chrono::DateTime<chrono::Utc>,
) -> crate::Result<Vec<SchedulePreview>> {
    let mut schedules = Vec::new();
    for node in nodes.filter(|node| node.kind == wormation_triggers::CRON && !node.disabled) {
        let mut cron = wormation_triggers::Cron::parse(&node.config)
            .map_err(|e| crate::Error::Invalid(e.to_string()))?;
        let timezone = cron
            .timezone
            .get_or_insert_with(|| zone.name().into())
            .clone();
        let local: chrono_tz::Tz = timezone
            .parse()
            .map_err(|_| crate::Error::Invalid("invalid schedule time zone".into()))?;
        let next = cron
            .next_after(now)
            .map_err(|e| crate::Error::Invalid(e.to_string()))?;
        schedules.push(SchedulePreview {
            node_id: node.id.clone(),
            timezone,
            next_at: next.map(|dt| dt.with_timezone(&local).to_rfc3339()),
        });
    }
    Ok(schedules)
}

pub struct Field {
    pub name: String,
    pub before: String,
    pub after: String,
}

#[derive(Default)]
pub struct Diff {
    pub added_nodes: Vec<String>,
    pub removed_nodes: Vec<String>,
    pub changed_nodes: BTreeMap<String, Vec<Field>>,
    pub added_edges: Vec<Edge>,
    pub removed_edges: Vec<Edge>,
    pub fields: Vec<Field>,
    pub edge_order_changed: bool,
    pub node_order_changed: bool,
}

fn display(value: Option<&Value>) -> String {
    value.map_or_else(String::new, |value| {
        let text = value.to_string();
        if text.len() > 4096 {
            format!("{}…", &text[..text.floor_char_boundary(4096)])
        } else {
            text
        }
    })
}

fn fields(prefix: &str, before: &Value, after: &Value) -> Vec<Field> {
    if let (Some(a), Some(b)) = (before.as_object(), after.as_object()) {
        let keys: BTreeSet<_> = a.keys().chain(b.keys()).collect();
        keys.into_iter()
            .filter_map(|key| {
                let (left, right) = (a.get(key), b.get(key));
                (left != right).then(|| Field {
                    name: format!("{prefix}{key}"),
                    before: display(left),
                    after: display(right),
                })
            })
            .collect()
    } else if before != after {
        vec![Field {
            name: prefix.trim_end_matches('.').into(),
            before: display(Some(before)),
            after: display(Some(after)),
        }]
    } else {
        Vec::new()
    }
}

pub fn compare(before: Option<&Version>, after: &Version, include_pins: bool) -> Diff {
    let empty = FlowDefinition::default();
    let old = before.map_or(&empty, |version| &version.definition.0);
    let new = &after.definition.0;
    let old_nodes: BTreeMap<_, _> = old.nodes.iter().map(|node| (&node.id, node)).collect();
    let new_nodes: BTreeMap<_, _> = new.nodes.iter().map(|node| (&node.id, node)).collect();
    let mut diff = Diff::default();
    for (id, node) in &new_nodes {
        let Some(old) = old_nodes.get(id) else {
            diff.added_nodes.push((*id).clone());
            continue;
        };
        let presentation = |node: &wormation_engine::Node| {
            let mut value = json!({"name":node.name,"type":node.kind,"disabled":node.disabled,"settings":node.settings,"position":node.position});
            value["behaviorVersion"] = json!(node.behavior_version);
            if include_pins {
                value["pinData"] = json!(node.pin_data);
            }
            value
        };
        let mut changes = fields("", &presentation(old), &presentation(node));
        if old.description != node.description {
            let mode = |n: &wormation_engine::Node| {
                n.description
                    .as_ref()
                    .map_or_else(|| "none".into(), |d| d.display.clone())
            };
            let before = mode(old);
            let mut after = mode(node);
            if before == after {
                after.push_str(" (text changed)");
            }
            changes.push(Field {
                name: "description".into(),
                before,
                after,
            });
        }
        changes.extend(fields("config.", &old.config, &node.config));
        if !changes.is_empty() {
            diff.changed_nodes.insert((*id).clone(), changes);
        }
    }
    diff.removed_nodes = old_nodes
        .keys()
        .filter(|id| !new_nodes.contains_key(*id))
        .map(|id| (*id).clone())
        .collect();
    let old_edges: HashSet<_> = old.edges.iter().collect();
    let new_edges: HashSet<_> = new.edges.iter().collect();
    diff.added_edges = new
        .edges
        .iter()
        .filter(|edge| !old_edges.contains(edge))
        .cloned()
        .collect();
    diff.removed_edges = old
        .edges
        .iter()
        .filter(|edge| !new_edges.contains(edge))
        .cloned()
        .collect();
    diff.edge_order_changed = !old
        .edges
        .iter()
        .filter(|edge| new_edges.contains(edge))
        .eq(new.edges.iter().filter(|edge| old_edges.contains(edge)));
    diff.node_order_changed = !old
        .nodes
        .iter()
        .filter(|node| new_nodes.contains_key(&node.id))
        .map(|node| &node.id)
        .eq(new
            .nodes
            .iter()
            .filter(|node| old_nodes.contains_key(&node.id))
            .map(|node| &node.id));
    let description =
        |version: &Version| json!({"name":version.entry.name,"settings":version.settings.0});
    let previous = before.map_or_else(|| json!({}), description);
    let next = description(after);
    diff.fields = fields("settings.", &previous["settings"], &next["settings"]);
    if previous["name"] != next["name"] {
        diff.fields.insert(
            0,
            Field {
                name: "name".into(),
                before: display(previous.get("name")),
                after: display(next.get("name")),
            },
        );
    }
    diff
}

#[cfg(test)]
mod tests {
    use sqlx::types::Json;
    use wormation_db::versions::Entry;

    use super::*;

    fn version(number: i64, document: Value) -> Version {
        Version {
            entry: Entry {
                version: number,
                name: "Fixture".into(),
                author_id: None,
                message: String::new(),
                created_at: chrono::Utc::now(),
            },
            definition: Json(serde_json::from_value(document).unwrap()),
            settings: Json(Default::default()),
            published_timezone: None,
        }
    }

    #[test]
    fn description_diff_omits_prose() {
        let documented = |text: &str, display: &str| {
            version(
                1,
                json!({
                    "nodes": [{"id":"a","type":"core.noop","description":{"text":text,"display":display}}]
                }),
            )
        };
        let before = documented("private note", "hidden");
        for after in [
            documented("private note", "hover"),
            documented("private edit", "hidden"),
        ] {
            let diff = compare(Some(&before), &after, false);
            let field = &diff.changed_nodes["a"][0];
            assert_eq!(field.name, "description");
            assert_ne!(field.before, field.after);
            assert!(!field.before.contains("private") && !field.after.contains("private"));
        }
    }

    #[test]
    fn compares_by_node_identity_and_retains_semantic_order_changes() {
        let before = version(
            1,
            json!({
                "nodes": [
                    {"id":"start","type":"trigger.manual"},
                    {"id":"set","type":"core.set","config":{"b":2,"a":1},"pinData":{"main":[{"id":1}]}},
                    {"id":"end","type":"core.noop"}
                ],
                "edges":[{"from":"start","to":"set"},{"from":"set","to":"end"}]
            }),
        );
        let after = version(
            2,
            json!({
                "nodes":[
                    {"id":"set","type":"core.set","disabled":true,"config":{"a":1,"b":3}},
                    {"id":"start","type":"trigger.manual"},
                    {"id":"next","type":"core.noop"},
                    {"id":"end","type":"core.noop"}
                ],
                "edges":[{"from":"set","to":"end"},{"from":"start","to":"set"},{"from":"end","to":"next"}]
            }),
        );
        let diff = compare(Some(&before), &after, false);
        assert_eq!(diff.added_nodes, ["next"]);
        assert!(
            diff.removed_nodes.is_empty() && diff.edge_order_changed && diff.node_order_changed
        );
        assert_eq!(diff.added_edges[0].to, "next");
        let fields = &diff.changed_nodes["set"];
        assert_eq!(
            fields
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["disabled", "config.b"]
        );
        assert_eq!(
            (&fields[0].before[..], &fields[0].after[..]),
            ("false", "true")
        );
        assert_eq!((&fields[1].before[..], &fields[1].after[..]), ("2", "3"));
        assert!(
            compare(Some(&before), &after, true).changed_nodes["set"]
                .iter()
                .any(|field| field.name == "pinData")
        );
    }
}
