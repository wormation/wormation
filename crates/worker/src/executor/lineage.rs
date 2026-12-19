use std::collections::{BTreeMap, BTreeSet};

use wormation_engine::Edge;
use wormation_expr::{ItemLineage, ItemOrigin};
use wormation_nodes::{ItemError, ItemParents, PortItems, PortParents};

use super::Execution;

pub(super) type InputLineage = BTreeMap<String, Vec<ItemLineage>>;

impl Execution<'_> {
    pub(super) async fn input_lineage(
        &self,
        edges: &[&Edge],
    ) -> wormation_db::Result<InputLineage> {
        if self.linked_sources.is_empty() {
            return Ok(InputLineage::new());
        }
        let mut inputs = InputLineage::new();
        let ports =
            wormation_db::lineage::input_ports(self.pool, self.tenant, self.claim.id, edges)
                .await?;
        for port in ports {
            let mut rows = port.lineage.map(|value| value.0).unwrap_or_default();
            rows.resize_with(
                usize::try_from(port.item_count).unwrap_or_default(),
                ItemLineage::new,
            );
            if self.linked_sources.contains(&port.node) {
                for (index, row) in rows.iter_mut().enumerate() {
                    row.insert(
                        port.node.clone(),
                        Some(ItemOrigin(port.port.clone(), index)),
                    );
                }
            }
            inputs.entry(port.target).or_default().extend(rows);
        }
        Ok(inputs)
    }
}

pub(super) fn referenced_ports<'a>(
    rows: &'a [ItemLineage],
    references: &BTreeSet<String>,
) -> BTreeSet<(&'a str, &'a str)> {
    if references.is_empty() {
        return BTreeSet::new();
    }
    rows.iter()
        .flatten()
        .filter_map(|(node, origin)| {
            let origin = origin.as_ref()?;
            references
                .contains(node)
                .then_some((node.as_str(), origin.0.as_str()))
        })
        .collect()
}

/// Collected errors are appended after successes. A node may omit ancestry
/// for its successes, so leave those positions empty instead of shifting links.
pub(super) fn append_errors(
    parents: &mut PortParents,
    port: &str,
    output: &PortItems,
    errors: &[ItemError],
) {
    if errors.iter().all(|error| error.origin.is_none()) {
        return;
    }
    let rows = parents.entry(port.into()).or_default();
    let unknown = || ItemParents::Many(Box::default());
    rows.resize_with(output.get(port).map_or(0, Vec::len), unknown);
    rows.extend(
        errors
            .iter()
            .map(|error| error.origin.map_or_else(unknown, ItemParents::One)),
    );
}

pub(super) fn serialize(
    inputs: &InputLineage,
    input_ports: &[String],
    outputs: &PortItems,
    parents: PortParents,
    max_bytes: usize,
) -> anyhow::Result<BTreeMap<String, String>> {
    if parents.is_empty() || inputs.values().flatten().all(ItemLineage::is_empty) {
        return Ok(BTreeMap::new());
    }
    let origin = |(port, index): (usize, usize)| {
        input_ports
            .get(port)
            .and_then(|port| inputs.get(port))
            .and_then(|rows| rows.get(index))
    };
    let mut encoded = BTreeMap::new();
    let mut used = 0;
    let empty = ItemLineage::new();
    for (port, parents) in parents {
        let Some(items) = outputs.get(&port) else {
            continue;
        };
        let mut json = Vec::new();
        json.push(b'[');
        let mut nonempty = false;
        for index in 0..items.len() {
            if index != 0 {
                json.push(b',');
            }
            let mut origins = parents
                .get(index)
                .into_iter()
                .flat_map(|parents| parents.as_slice())
                .filter_map(|item| origin(*item))
                .filter(|row| !row.is_empty());
            let first = origins.next().unwrap_or(&empty);
            let merged;
            let row = if let Some(second) = origins.next() {
                let mut combined = first.clone();
                merge(&mut combined, second);
                for further in origins {
                    merge(&mut combined, further);
                }
                merged = combined;
                &merged
            } else {
                first
            };
            nonempty |= !row.is_empty();
            serde_json::to_writer(&mut json, row)?;
            anyhow::ensure!(
                used + json.len() < max_bytes,
                "item ancestry exceeds the node output limit"
            );
        }
        if nonempty {
            json.push(b']');
            used += json.len();
            encoded.insert(port, String::from_utf8(json)?);
        }
    }
    Ok(encoded)
}

fn merge(row: &mut ItemLineage, other: &ItemLineage) {
    for (node, item) in other {
        row.entry(node.clone())
            .and_modify(|stored| {
                if stored != item {
                    *stored = None;
                }
            })
            .or_insert_with(|| item.clone());
    }
}
