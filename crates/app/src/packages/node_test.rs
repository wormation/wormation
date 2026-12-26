use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use wormation_db::{
    PgPool, Uuid, environments as store_env, flows as store,
    internal_tables::{Access, Authority},
    packages as db, queue,
    retention::FlowTimezone,
    versions,
};
use wormation_engine::{FlowDefinition, Node, NodeCatalog};
use wormation_nodes::Registry;
use wormation_triggers::subflow;

use super::{
    MemberTest, check_references, format, load_draft, load_members, require_environment,
    validate_test_items,
};
use crate::{Error, Result, bundles, flows};

pub enum NodeInput<'a> {
    Load {
        items: Vec<Value>,
        environment: &'a str,
    },
    Reuse(Uuid),
}

pub struct NodeTest<'a> {
    pub package: &'a str,
    pub member: MemberTest<'a>,
    pub timezone: Option<FlowTimezone>,
    pub definition: FlowDefinition,
    pub target_node: &'a str,
    pub input: NodeInput<'a>,
    pub actor: Option<Uuid>,
    pub trace_detail: bool,
    pub table_access: Access,
}

// Use the original local flow IDs for comparison. Each installation gets new
// IDs, so comparing the worker's rewritten graphs would reject valid reuse.
fn upstream_key(
    definition: &FlowDefinition,
    target: &str,
    helpers: &BTreeSet<Uuid>,
    rows: &BTreeMap<Uuid, &versions::Portable>,
    root: &versions::Portable,
) -> String {
    let ancestors = definition.run_scope(target, true);
    let nodes: BTreeMap<_, _> = definition
        .nodes
        .iter()
        .filter(|node| ancestors.contains(node.id.as_str()))
        .map(|node| {
            (
                &node.id,
                (
                    &node.kind,
                    node.disabled,
                    &node.config,
                    &node.settings,
                    &node.pin_data,
                ),
            )
        })
        .collect();
    let edges: Vec<_> = definition
        .edges
        .iter()
        .filter(|edge| edge.to == target || ancestors.contains(edge.to.as_str()))
        .collect();
    let versions: Vec<_> = helpers
        .iter()
        .map(|id| (id, rows[id].version, rows[id].settings.timezone))
        .collect();
    format::hash(&json!([nodes, edges, versions, root.settings]).to_string())
}

fn helpers<'a>(
    rows: &BTreeMap<Uuid, &versions::Portable>,
    root: Uuid,
    nodes: impl IntoIterator<Item = &'a Node>,
) -> Result<BTreeSet<Uuid>> {
    let mut pending: Vec<_> = nodes
        .into_iter()
        .filter_map(format::helper_target)
        .collect();
    let mut captured = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if id == root {
            return Err(Error::Invalid("This path calls the member being edited. Use Test flow to test recursive member calls.".into()));
        }
        if captured.insert(id) {
            let row = rows.get(&id).ok_or_else(|| {
                Error::Invalid("select a fixed Execute Flow target inside this package".into())
            })?;
            pending.extend(
                row.definition
                    .nodes
                    .iter()
                    .filter_map(format::helper_target),
            );
        }
    }
    Ok(captured)
}

struct Snapshot<'a> {
    tenant: Uuid,
    request: &'a NodeTest<'a>,
    ids: BTreeMap<Uuid, Uuid>,
    release: Uuid,
}

impl Snapshot<'_> {
    async fn write_member(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        registry: &Registry,
        source: &versions::Portable,
        definition: &mut FlowDefinition,
    ) -> Result<()> {
        let mut settings = source.settings.0.clone();
        if settings.error_flow_id.is_some() {
            return Err(Error::Invalid(
                "remove the error-flow reference from the package member".into(),
            ));
        }
        settings.folder.clear();
        settings.environment = None;
        for node in &mut definition.nodes {
            format::validate_local_node(registry, &source.name, node)?;
            if let Some(target) = format::helper_target(node) {
                node.config["flowId"] = json!(self.ids[&target]);
            }
        }
        check_references(tx, self.tenant, definition).await?;
        let access = crate::internal_tables::require_author(definition, self.request.table_access)?;
        if let Some(problem) = crate::internal_tables::diagnostics_in(tx, self.tenant, definition)
            .await?
            .into_iter()
            .next()
        {
            return Err(Error::Invalid(problem));
        }
        let prepared = flows::prepare(registry, &source.name, definition, Some(&settings))?;
        let id = self.ids[&source.id];
        store::save_in(
            tx,
            self.tenant,
            store::Save {
                id: None,
                name: &source.name,
                definition,
                enabled: false,
                settings: Some(&settings),
                credentials: &prepared.credentials,
                registrations: &[],
            },
            &versions::Edit {
                actor: self.request.actor,
                table_authority: Authority {
                    access,
                    actor: self.request.actor,
                },
                message: "Test package member node",
                ..Default::default()
            },
            Some((id, id)),
        )
        .await?
        .ok_or(Error::Conflict(
            "could not create the package member test snapshot",
        ))?;
        db::own(
            tx,
            self.tenant,
            id,
            self.request.package,
            Some(self.release),
            source.portable_id,
        )
        .await?;
        Ok(())
    }
}

pub async fn test_member_node(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    request: NodeTest<'_>,
) -> Result<Uuid> {
    let root_id = request.member.flow_id;
    let trigger_id = request.member.trigger_node;
    let target_id = request.target_node;
    let definition = &request.definition;
    let stop_before = matches!(request.input, NodeInput::Load { .. });
    definition
        .execution_order()
        .map_err(|error| Error::Invalid(error.to_string()))?;
    let target = definition
        .node(target_id)
        .filter(|node| !registry.is_trigger(&node.kind) && node.kind != "core.note")
        .ok_or_else(|| Error::Invalid("select a connected non-trigger node".into()))?;
    let trigger = definition
        .node(trigger_id)
        .filter(|node| node.kind == subflow::KIND && !node.disabled)
        .ok_or_else(|| Error::Invalid("select an enabled upstream Sub-flow trigger".into()))?;
    let ancestors = definition.run_scope(target_id, true);
    if !ancestors.contains(trigger_id) {
        return Err(Error::Invalid(
            "select a Sub-flow trigger that reaches this node".into(),
        ));
    }
    let contract = subflow::Trigger::parse(&trigger.config)
        .map_err(|error| Error::Invalid(error.to_string()))?;

    let mut tx = pool.begin().await?;
    let (_, draft, _) = load_draft(&mut tx, tenant, request.package).await?;
    let mut rows = load_members(&mut tx, tenant, request.package).await?;
    // Include the effective zone in the reuse key, even when only a private
    // upstream helper inherits. Keep the saved package draft untouched.
    let tenant_zone = super::inherited_zone(
        &mut tx,
        tenant,
        rows.iter()
            .map(|row| row.settings.timezone)
            .chain([request.timezone]),
    )
    .await?;
    for row in &mut rows {
        if row.id == root_id {
            row.settings.timezone = request.timezone.or(row.settings.timezone);
        }
        if row.settings.timezone == Some(FlowTimezone::Tenant) {
            row.settings.timezone = tenant_zone;
        }
    }
    let rows: BTreeMap<_, _> = rows.iter().map(|row| (row.id, row)).collect();
    let root = rows
        .get(&root_id)
        .ok_or(Error::NotFound("package draft member"))?;
    let upstream_nodes = || {
        definition
            .nodes
            .iter()
            .filter(|node| ancestors.contains(node.id.as_str()))
    };
    let upstream_helpers = helpers(&rows, root_id, upstream_nodes())?;
    let key = upstream_key(definition, target_id, &upstream_helpers, &rows, root);
    let run_target = db::NodeTestTarget {
        package: request.package,
        member: root_id,
        node: target_id,
        trigger: trigger_id,
        upstream: &key,
    };
    let mut snapshot_definition = FlowDefinition {
        nodes: upstream_nodes()
            .chain((!stop_before).then_some(target))
            .cloned()
            .collect(),
        edges: definition
            .edges
            .iter()
            .filter(|edge| {
                ancestors.contains(edge.to.as_str()) || (!stop_before && edge.to == target_id)
            })
            .cloned()
            .collect(),
    };
    let captured = if stop_before {
        upstream_helpers.clone()
    } else {
        helpers(&rows, root_id, &snapshot_definition.nodes)?
    };
    let size = captured
        .iter()
        .map(|id| &rows[id].definition.0)
        .chain([definition])
        .try_fold(0, |size, graph| {
            serde_json::to_vec(graph).map(|bytes| size + bytes.len())
        })
        .map_err(wormation_db::DbError::from)?;
    if captured.len() >= 50 || size > bundles::MAX_BYTES {
        return Err(Error::Invalid(
            "package node test exceeds 50 flows or 2 MiB".into(),
        ));
    }
    let (environment, items, source) = match &request.input {
        NodeInput::Load { items, environment } => {
            definition
                .validate_before(registry, target_id)
                .map_err(|error| Error::Invalid(error.to_string()))?;
            validate_test_items(items, &contract.input_schema)?;
            (environment.to_string(), json!(items), None)
        }
        NodeInput::Reuse(id) => {
            if upstream_nodes()
                .chain(
                    upstream_helpers
                        .iter()
                        .flat_map(|id| rows[id].definition.nodes.iter()),
                )
                .any(|node| node.kind == wormation_engine::APPROVAL_KIND)
            {
                return Err(Error::Conflict(
                    "upstream approvals cannot be reused; use Test flow to test this path",
                ));
            }
            let source = db::node_test_source(&mut tx, tenant, *id, &run_target).await?
                .ok_or(Error::Conflict("the upstream graph, private helper, time zone, trigger or input run changed; use Load input"))?;
            (
                source.environment,
                source.input.0,
                Some((*id, source.variables.0)),
            )
        }
    };
    store_env::lock(&mut tx, tenant).await?;
    require_environment(&mut tx, tenant, &environment, &draft.variables).await?;
    let variables: Vec<_> = draft.variables.into_iter().collect();
    let release = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO flow_package_releases
            (tenant_id, id, name, version, digest, major, minor, patch, summary, artifact, environment, variables, is_test)
         VALUES ($1, $2, $3, $4, $5, 0, 0, 0, '{}', '', $6, $7, true)",
    )
    .bind(tenant).bind(release).bind(request.package).bind(format!("test/{release}"))
    .bind(&key).bind(&environment).bind(variables).execute(&mut *tx).await?;
    let snapshot = Snapshot {
        tenant,
        request: &request,
        ids: captured
            .iter()
            .copied()
            .chain([root_id])
            .map(|id| (id, Uuid::new_v4()))
            .collect(),
        release,
    };
    for id in captured {
        let helper = rows[&id];
        let mut definition = helper.definition.0.clone();
        // As with whole-member tests, helper drafts run as package members.
        // Canvas pins apply only to the member currently being edited.
        for node in &mut definition.nodes {
            node.pin_data.clear();
        }
        snapshot
            .write_member(&mut tx, registry, helper, &mut definition)
            .await?;
    }
    snapshot
        .write_member(&mut tx, registry, root, &mut snapshot_definition)
        .await?;
    if stop_before {
        // Keep the open node and its incoming ports in the run for input reads
        // and expression previews, even when its parameters are incomplete.
        snapshot_definition.nodes.push(target.clone());
        snapshot_definition
            .edges
            .extend(definition.incoming(target_id).cloned());
    }
    let (run, captured_variables) = db::enqueue_node_test(
        &mut tx,
        tenant,
        db::NodeTestRun {
            target: run_target,
            snapshot_flow: snapshot.ids[&root_id],
            input: &items,
            definition: &snapshot_definition,
            stop_before,
            trace_detail: request.trace_detail,
            table_authority: Authority {
                access: request.table_access,
                actor: request.actor,
            },
        },
    )
    .await?;
    if let Some((source, previous_variables)) = source {
        if previous_variables != captured_variables.0 {
            return Err(Error::Conflict(
                "environment variables changed; use Load input",
            ));
        }
        let upstream: Vec<_> = ancestors.into_iter().collect();
        if queue::copy_completed(&mut tx, tenant, run, source, Some(&upstream), false).await?
            != upstream.len() as u64
        {
            return Err(Error::Conflict(
                "the source run did not finish all upstream nodes; use Load input",
            ));
        }
    }
    tx.commit().await?;
    Ok(run)
}
