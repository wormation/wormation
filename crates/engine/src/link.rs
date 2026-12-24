//! Link Out and Link In are the two ends of a long connection. Every pairing is
//! an ordinary edge between their main ports, so scheduling, cycle checks and
//! snapshots need no special case. Only the kinds on both sides are restricted.
use std::collections::HashSet;

use crate::{Edge, FlowDefinition, MAIN_PORT, Node};

pub const OUT_KIND: &str = "core.linkOut";
pub const IN_KIND: &str = "core.linkIn";

pub(crate) fn check_edge(edge: &Edge, from: &Node, to: &Node) -> Result<(), String> {
    let (id, other) = (&from.id, &to.id);
    match (from.kind == OUT_KIND, to.kind == IN_KIND) {
        (true, true) if edge.from_port != MAIN_PORT => Err(format!(
            "Link Out `{id}` can only use its main output. Remove the connection from `{}`.",
            edge.from_port
        )),
        (true, false) => Err(format!(
            "Link Out `{id}` can only connect to a Link In. Connect `{other}` after the Link In instead."
        )),
        (false, true) => Err(format!(
            "Link In `{other}` only accepts a Link Out. Connect `{id}` to a Link Out instead."
        )),
        _ => Ok(()),
    }
}

/// Checks that each endpoint for which `applies` returns true has a peer.
pub(crate) fn check_pairs(
    flow: &FlowDefinition,
    applies: impl Fn(&Node) -> bool,
) -> Result<(), String> {
    let sources: HashSet<_> = flow.edges.iter().map(|edge| edge.from.as_str()).collect();
    let targets: HashSet<_> = flow.edges.iter().map(|edge| edge.to.as_str()).collect();
    for node in flow.nodes.iter().filter(|node| applies(node)) {
        let id = node.id.as_str();
        if node.kind == OUT_KIND && !sources.contains(id) {
            return Err(format!(
                "Link Out `{id}` needs at least one Link In destination."
            ));
        }
        if node.kind == IN_KIND && !targets.contains(id) {
            return Err(format!(
                "Link In `{id}` needs at least one Link Out source."
            ));
        }
    }
    Ok(())
}

/// A pairing whose Link In leads back to its Link Out.
pub(crate) fn pair_on_cycle(flow: &FlowDefinition) -> Option<&Edge> {
    let is = |id: &str, kind: &str| flow.node(id).is_some_and(|node| node.kind == kind);
    flow.edges.iter().find(|edge| {
        is(&edge.from, OUT_KIND)
            && is(&edge.to, IN_KIND)
            && flow.path_to(&edge.from).contains(edge.to.as_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LOOP_KIND, NodeCatalog, ValidationError};

    struct Catalog;
    impl NodeCatalog for Catalog {
        fn check(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn is_trigger(&self, kind: &str) -> bool {
            kind == "start"
        }
        fn input_ports(&self, node: &Node) -> Vec<String> {
            match node.kind.as_str() {
                "start" => vec![],
                "merge" => vec!["input1".into(), "input2".into()],
                _ => vec![MAIN_PORT.into()],
            }
        }
        fn declared_output_ports(&self, node: &Node) -> Vec<String> {
            match node.kind.as_str() {
                "if" => vec!["true".into(), "false".into()],
                LOOP_KIND => vec![MAIN_PORT.into(), "body".into()],
                _ => vec![MAIN_PORT.into()],
            }
        }
    }

    fn flow(nodes: &[(&str, &str)], edges: &[(&str, &str)]) -> FlowDefinition {
        let split = |end: &str| {
            let (id, port) = end.split_once('.').unwrap_or((end, MAIN_PORT));
            (id.to_owned(), port.to_owned())
        };
        FlowDefinition {
            nodes: nodes
                .iter()
                .map(|(id, kind)| {
                    serde_json::from_value(serde_json::json!({"id": id, "type": kind})).unwrap()
                })
                .collect(),
            edges: edges
                .iter()
                .map(|(from, to)| {
                    let ((from, from_port), (to, to_port)) = (split(from), split(to));
                    Edge::new(from, to).ports(&from_port, &to_port)
                })
                .collect(),
        }
    }

    const NODES: &[(&str, &str)] = &[
        ("s", "start"),
        ("out", OUT_KIND),
        ("in", IN_KIND),
        ("log", "noop"),
    ];

    fn problem(flow: &FlowDefinition) -> String {
        match flow.validate(&Catalog).unwrap_err() {
            ValidationError::Link(reason) => reason,
            other => panic!("expected a link problem, got {other}"),
        }
    }

    #[test]
    fn pairs_accept_ordinary_wires_only_on_their_visible_sides() {
        let valid = flow(NODES, &[("s", "out"), ("out", "in"), ("in", "log")]);
        valid.validate(&Catalog).unwrap();

        for (edges, expected) in [
            (
                vec![("s", "out"), ("out", "log")],
                "Link Out `out` can only connect to a Link In",
            ),
            (
                vec![("s", "in"), ("in", "log")],
                "Link In `in` only accepts a Link Out",
            ),
            (
                vec![("s", "out")],
                "Link Out `out` needs at least one Link In destination.",
            ),
            (
                vec![("s", "out"), ("out", "in"), ("out", "in")],
                "duplicate connection",
            ),
        ] {
            let error = flow(NODES, &edges)
                .validate(&Catalog)
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
        let lonely = flow(&[("s", "start"), ("in", IN_KIND)], &[]);
        assert_eq!(
            problem(&lonely),
            "Link In `in` needs at least one Link Out source."
        );
    }

    #[test]
    fn error_outputs_do_not_open_a_second_route() {
        let mut graph = flow(NODES, &[("s", "out"), ("out", "in"), ("out.error", "in")]);
        graph.nodes[1].settings.on_error = crate::OnError::ErrorOutput;
        assert!(problem(&graph).contains("can only use its main output"));
    }

    #[test]
    fn a_cycle_through_a_hidden_pair_names_both_ends() {
        let graph = flow(
            NODES,
            &[("s", "out"), ("out", "in"), ("in", "log"), ("log", "out")],
        );
        let reason = problem(&graph);
        assert!(
            reason.contains("`out`") && reason.contains("`in`"),
            "{reason}"
        );
        // The pair only leads into this cycle.
        let after = flow(
            &[NODES, &[("x", "noop")]].concat(),
            &[
                ("s", "out"),
                ("out", "in"),
                ("in", "log"),
                ("log", "x"),
                ("x", "log"),
            ],
        );
        assert_eq!(
            after.validate(&Catalog).unwrap_err(),
            ValidationError::Cycle
        );
    }

    #[test]
    fn partial_runs_check_only_the_pairs_they_use() {
        let graph = flow(NODES, &[("s", "out")]);
        assert!(graph.validate(&Catalog).is_err());
        graph.validate_through(&Catalog, "out").unwrap();
        graph.validate_before(&Catalog, "out").unwrap();

        let mut wrong = flow(NODES, &[("s", "log")]);
        wrong.validate_through(&Catalog, "log").unwrap();
        wrong.edges.push(Edge::new("in", "log"));
        assert!(wrong.validate_through(&Catalog, "log").is_err());
    }

    #[test]
    fn loop_bodies_allow_a_pair_in_their_private_chain() {
        let nodes = &[NODES, &[("loop", LOOP_KIND), ("done", "noop")]].concat();
        let chain = [
            ("s", "loop"),
            ("loop.body", "out"),
            ("out", "in"),
            ("in", "log"),
            ("loop", "done"),
        ];
        let valid = flow(nodes, &chain);
        valid.validate(&Catalog).unwrap();
        assert_eq!(valid.loop_bodies().unwrap()["loop"].len(), 3);

        let nodes = &[nodes.as_slice(), &[("in2", IN_KIND), ("out2", OUT_KIND)]].concat();
        // A second destination, and a source outside the body.
        for extra in [
            vec![("s", "out2"), ("out2", "in2"), ("out", "in2")],
            vec![("s", "out2"), ("out2", "in2"), ("out2", "in")],
        ] {
            let error = flow(nodes, &[chain.as_slice(), &extra].concat())
                .validate(&Catalog)
                .unwrap_err()
                .to_string();
            assert!(error.contains("private main-port chain"), "{error}");
        }
    }
}
