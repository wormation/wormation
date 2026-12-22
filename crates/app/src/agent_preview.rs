use crate::{Error, Result, runs::Start};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wormation_db::{PgPool, Uuid, ai, workers};
use wormation_engine::FlowDefinition;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub preview_id: Uuid,
    pub message: Option<String>,
    #[serde(default)]
    pub draft_skills: Vec<String>,
}

pub async fn supported(pool: &PgPool) -> Result<bool> {
    Ok(workers::supports(pool, wormation_engine::AGENT_PREVIEW_CAPABILITY).await?)
}

pub(crate) async fn prepare(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    start: &Start<'_>,
    options: Options,
) -> Result<(FlowDefinition, Value)> {
    let node = start
        .target_node
        .and_then(|id| start.draft?.node(id))
        .filter(|n| n.kind == "ai.agent" && !n.disabled)
        .ok_or_else(|| Error::Invalid("Preview requires an enabled AI Agent in a draft".into()))?;
    if start.trigger_node.is_some()
        || start.stop_before_target
        || start.pinned_input
        || start.reuse_run.is_some()
        || start.historical.is_some()
        || !start.breakpoint_nodes.is_empty()
        || !start.input.is_object()
        || options.preview_id.is_nil()
        || options
            .message
            .as_ref()
            .is_some_and(|s| s.trim().is_empty() || s.len() > 32768)
        || options.draft_skills.len() > 8
    {
        return Err(Error::Invalid("Preview requires one input object, a preview ID and optionally a message up to 32 KiB and eight draft skills".into()));
    }
    if !supported(pool).await? {
        return Err(Error::Conflict(
            "Upgrade all online workers before using agent preview",
        ));
    }
    // Never execute upstream nodes, even if a caller submits the entire canvas.
    let mut target = node.clone();
    target.settings = Default::default();
    target.pin_data.clear();
    let root = if node.id == "preview_input" {
        "preview_start"
    } else {
        "preview_input"
    };
    let trigger = serde_json::from_value(json!({"id":root,"type":"trigger.start","config":{}}))
        .map_err(|_| Error::Invalid("invalid preview trigger".into()))?;
    let graph = FlowDefinition {
        nodes: vec![trigger, target],
        edges: vec![wormation_engine::Edge::new(root, &node.id)],
    };
    let mut skills = node.config["skills"].clone();
    if let Some(text) = skills.as_str() {
        skills = serde_json::from_str(text).unwrap_or_default();
    }
    let mut drafts = json!({});
    let mut offered = Vec::new();
    for pin in skills.as_array().into_iter().flatten().take(8) {
        let id = pin["id"]
            .as_str()
            .ok_or_else(|| Error::Invalid("invalid skill ID".into()))?;
        let revision: Uuid = id
            .parse()
            .map_err(|_| Error::Invalid("invalid skill ID".into()))?;
        let draft = options.draft_skills.iter().any(|key| key == id);
        let aliases: Vec<_> = pin["bindings"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.keys().cloned())
            .collect();
        let mut skill:Value=sqlx::query_scalar("SELECT jsonb_build_object('id',p.id,'name',s.name,'revision',s.revision,
                'description',s.description,'instructions',s.instructions)
            FROM agent_skills p JOIN agent_skills s ON s.tenant_id=p.tenant_id AND s.name=p.name
              AND s.revision=CASE WHEN $3 THEN 0 ELSE p.revision END
            WHERE p.tenant_id=$1 AND p.id=$2 AND p.revision>0 AND s.aliases @> $4 AND s.aliases <@ $4")
            .bind(tenant).bind(revision).bind(draft).bind(aliases).fetch_optional(pool).await?
            .ok_or(Error::Conflict("Skill missing or required tools do not match its bindings"))?;
        if draft {
            drafts[id] = skill.clone()
        }
        if let Some(object) = skill.as_object_mut() {
            object.remove("instructions");
        }
        offered.push(skill);
    }
    if options
        .draft_skills
        .iter()
        .any(|id| drafts.get(id).is_none())
    {
        return Err(Error::Invalid(
            "Try draft requires an attached published revision".into(),
        ));
    }
    Ok((
        graph,
        json!({"actor":actor,"id":options.preview_id,"message":options.message,"drafts":drafts,"offered":offered}),
    ))
}

#[derive(Serialize)]
pub struct State {
    pub status: String,
    pub error: String,
    pub pending: Option<Value>,
    pub steps: Vec<Value>,
    pub total: u32,
    pub offered: Value,
}

pub async fn state(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    run: Uuid,
    offset: u32,
) -> Result<State> {
    #[derive(sqlx::FromRow)]
    struct Row {
        status: String,
        error: String,
        stop_node: String,
        pending: Option<Value>,
        offered: Value,
    }
    let row=sqlx::query_as::<_,Row>("SELECT status::text,coalesce(error,'') AS error,stop_node,agent_preview->'offered' AS offered,
        CASE WHEN status='waiting' AND breakpoint_pause_id IS NOT NULL AND breakpoint_expires_at>now() THEN
        preview_pending || jsonb_build_object('pause_id',breakpoint_pause_id,'expires_at',breakpoint_expires_at) END AS pending
        FROM runs WHERE tenant_id=$1 AND id=$2 AND agent_preview->>'actor'=$3 AND created_at>now()-interval '24 hours'")
        .bind(tenant).bind(run).bind(actor.to_string()).fetch_optional(pool).await?.ok_or(Error::NotFound("preview"))?;
    let (steps, total) =
        ai::trace(pool, tenant, run, &row.stop_node, 20, i64::from(offset)).await?;
    Ok(State {
        status: row.status,
        error: row.error,
        pending: row.pending,
        offered: row.offered,
        steps: steps
            .into_iter()
            .map(|s| json!(s.step.0.without_provider_state()))
            .collect(),
        total: total as u32,
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub run_id: Uuid,
    pub pause_id: Uuid,
    pub step: u32,
    pub call_id: String,
    /// run, sample, or stop.
    pub action: String,
    pub sample: Option<Value>,
}

pub async fn decide(pool: &PgPool, tenant: Uuid, actor: Uuid, d: Decision) -> Result<()> {
    if !matches!(d.action.as_str(), "run" | "sample" | "stop")
        || (d.action == "sample") != d.sample.is_some()
        || d.sample
            .as_ref()
            .is_some_and(|s| s.to_string().len() > 16000)
    {
        return Err(Error::Invalid(
            "Choose run, stop, or sample with a reply up to 16000 bytes".into(),
        ));
    }
    if d.action != "stop" && !supported(pool).await? {
        return Err(Error::Conflict("Preview workers unavailable"));
    }
    let result=sqlx::query("UPDATE runs SET
        status=CASE WHEN $7 THEN 'cancelled'::run_status ELSE 'queued'::run_status END,
        finished_at=CASE WHEN $7 THEN now() END,run_after=now(),
        breakpoint_continues=breakpoint_continues+1,breakpoint_pause_id=NULL,breakpoint_node=NULL,breakpoint_expires_at=NULL,
        preview_wait_ms=coalesce(preview_wait_ms,0)+greatest(0,(extract(epoch FROM clock_timestamp()-(preview_pending->>'since')::timestamptz)*1000)::bigint),
        preview_decision=$8,preview_pending=NULL
        WHERE tenant_id=$1 AND id=$2 AND agent_preview->>'actor'=$3 AND status='waiting' AND NOT cancel_requested
        AND breakpoint_pause_id=$4 AND breakpoint_expires_at>clock_timestamp() AND preview_pending->>'step'=$5 AND preview_pending->>'call_id'=$6")
        .bind(tenant).bind(d.run_id).bind(actor.to_string()).bind(d.pause_id).bind(d.step.to_string()).bind(&d.call_id)
        .bind(d.action=="stop").bind(json!({"step":d.step,"call_id":d.call_id,"action":d.action,"sample":d.sample}))
        .execute(pool).await?;
    if result.rows_affected() != 1 {
        return Err(Error::Conflict(
            "Preview decision unavailable, expired or already used",
        ));
    }
    Ok(())
}
