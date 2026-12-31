use super::{Contact, Graph, PAGE_SIZE, Query, Route};
use std::collections::{HashMap, HashSet};

// Keep boundaries even for filtered systems. Otherwise hiding B could turn
// A -> B -> C into a fictitious A -> C route.
struct Wiring<'a> {
    outgoing: HashMap<&'a str, Vec<&'a str>>,
    boundaries: HashSet<&'a str>,
    targets: HashMap<&'a str, &'a Contact>,
}

impl<'a> Wiring<'a> {
    fn adjacent(&self, source: &'a Contact) -> impl Iterator<Item = &'a Contact> + '_ {
        let mut pending = vec![source.node_id.as_str()];
        let mut seen = HashSet::new();
        std::iter::from_fn(move || {
            while let Some(id) = pending.pop() {
                if !seen.insert(id) {
                    continue;
                }
                if id != source.node_id && self.boundaries.contains(id) {
                    if let Some(target) = self.targets.get(id) {
                        return Some(*target);
                    }
                    continue;
                }
                if let Some(next) = self.outgoing.get(id) {
                    pending.extend(next.iter().rev().copied());
                }
            }
            None
        })
    }
}

impl Graph {
    pub(super) fn filter_and_route(
        &mut self,
        query: &Query,
        search: &str,
        name_matches: bool,
        offset: usize,
    ) {
        let visible = |c: &Contact| {
            (!query.plugins_only || c.plugin.is_some())
                && (name_matches
                    || c.system_name.to_lowercase().contains(search)
                    || c.connection_name.to_lowercase().contains(search)
                    || (!c.resource_key.is_empty()
                        && c.resource_name.to_lowercase().contains(search))
                    || c.plugin.as_ref().is_some_and(|p| {
                        p.export_name.to_lowercase().contains(search)
                            || p.package.to_lowercase().contains(search)
                    }))
        };
        let focus = &query.system_key;
        if !query.include_routes {
            self.contacts
                .retain(|c| visible(c) && (focus.is_empty() || &c.system_key == focus));
            return;
        }

        let mut wiring = Wiring {
            outgoing: HashMap::new(),
            boundaries: HashSet::new(),
            targets: HashMap::new(),
        };
        for wire in &self.wires {
            wiring
                .outgoing
                .entry(&wire.from)
                .or_default()
                .push(&wire.to);
        }
        let mut sources = Vec::new();
        for c in &self.contacts {
            if !c.routed() {
                continue;
            }
            wiring.boundaries.insert(&c.node_id);
            if !visible(c) {
                continue;
            }
            // HTTP has two roles on one step: arrive at the request, leave
            // from the possible response. Never multiply the pair by roles.
            if c.role != "response" {
                wiring.targets.insert(&c.node_id, c);
            }
            if c.role != "request" {
                sources.push(c);
            }
        }
        let pairs = || {
            sources.iter().flat_map(|&from| {
                wiring.adjacent(from).filter_map(move |to| {
                    (focus.is_empty() || &from.system_key == focus || &to.system_key == focus)
                        .then_some((from, to))
                })
            })
        };
        // Focus needs the full set of endpoint IDs before paging contacts.
        // Store only IDs, even when a merge fans out to many destinations.
        let mut neighbors = HashSet::new();
        if !focus.is_empty() {
            for (from, to) in pairs() {
                neighbors.insert(from.node_id.clone());
                neighbors.insert(to.node_id.clone());
            }
        }
        let keep = |c: &Contact| {
            visible(c)
                && (focus.is_empty()
                    || &c.system_key == focus
                    || (c.routed() && neighbors.contains(&c.node_id)))
        };
        let detail = !query.flow_id.is_empty();
        let before = self.contacts.iter().filter(|c| keep(c)).count()
            + if detail {
                self.steps.len() + self.wires.len()
            } else {
                0
            };
        if before <= offset + PAGE_SIZE {
            self.routes = pairs()
                .skip(offset.saturating_sub(before))
                .take(PAGE_SIZE + 1 - before.saturating_sub(offset))
                .map(|(from, to)| Route {
                    from_node_id: from.node_id.clone(),
                    from_role: from.role,
                    to_node_id: to.node_id.clone(),
                    to_role: to.role,
                    directed: matches!(from.role, "read" | "event" | "response")
                        && matches!(to.role, "write" | "request"),
                })
                .collect();
        }
        self.contacts.retain(keep);
        if !detail {
            self.wires.clear();
        }
    }
}
