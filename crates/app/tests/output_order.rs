use serde_json::json;
use wormation_app::bundles::{Workflow, bundle, canonical_json, decode};
use wormation_app::flows::{Patch, apply};
use wormation_engine::{Edge, FlowDefinition};

fn split() -> FlowDefinition {
    serde_json::from_value(json!({
        "nodes": [
            {"id":"s","type":"core.if"},
            {"id":"a","type":"core.noop"},
            {"id":"b","type":"core.noop"},
            {"id":"x","type":"trigger.start"}
        ],
        "edges": [
            {"from":"s","from_port":"true","to":"a"},
            {"from":"x","to":"s"},
            {"from":"s","from_port":"false","to":"b"}
        ]
    }))
    .unwrap()
}

fn reorder(graph: &mut FlowDefinition, targets: &[&str]) -> wormation_app::Result<()> {
    let edit: Patch = serde_json::from_value(json!({
        "op":"reorder_outputs","node":"s","targets":targets
    }))
    .unwrap();
    apply(&mut String::new(), graph, vec![edit]).map(drop)
}

#[test]
fn changes_only_the_source_slots_and_keeps_ports() {
    let mut graph = split();
    let mut expected = graph.clone();
    expected.edges.swap(0, 2);
    reorder(&mut graph, &["a", "b"]).unwrap();
    assert_eq!(graph, expected);
    assert_eq!(graph.execution_order().unwrap()[2].id, "a");
    reorder(&mut graph, &["b", "a"]).unwrap();
    assert_eq!(graph, split());
}

#[test]
fn bundle_round_trip_preserves_reordered_connections() {
    let mut definition = split();
    reorder(&mut definition, &["a", "b"]).unwrap();
    let flow = Workflow {
        key: wormation_db::Uuid::new_v4(),
        name: "Split".into(),
        definition,
        settings: Default::default(),
        credentials: vec![],
        skills: Default::default(),
    };
    let export = bundle(vec![flow], Default::default());
    let restored = decode(&canonical_json(&export).unwrap()).unwrap();
    assert_eq!(restored.flows[0].definition, export.flows[0].definition);
}

#[test]
fn rejects_invalid_permutations_and_input_reordering_before_writing() {
    let mut graph = split();
    for targets in [&["a"][..], &["a", "a"], &["a", "x"], &["b", "a", "x"]] {
        assert!(reorder(&mut graph, targets).is_err());
        assert_eq!(graph, split());
    }
    graph.edges[1].to = "a".into();
    let before = graph.clone();
    let error = reorder(&mut graph, &["a", "b"]).unwrap_err();
    assert!(error.to_string().contains("a · main"));
    assert_eq!(graph, before);
    graph.edges.push(Edge::new("s", "a").ports("false", "main"));
    assert!(reorder(&mut graph, &["a", "b", "a"]).is_err());
}

#[test]
fn loop_body_stays_in_place() {
    let mut graph = split();
    graph.nodes[0].kind = wormation_engine::LOOP_KIND.into();
    graph.edges[1] = Edge::new("s", "x").ports("body", "main");
    let mut expected = graph.clone();
    expected.edges.swap(0, 2);
    reorder(&mut graph, &["a", "b"]).unwrap();
    assert_eq!(graph, expected);
}
