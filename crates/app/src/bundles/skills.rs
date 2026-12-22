//! Portable skill references are scoped to a file. Only published content travels.
use super::{BTreeMap, BTreeSet, Deserialize, Serialize, Uuid, Value, Workflow};
use crate::{Error, Result, agent_library};
use sqlx::{PgConnection, Postgres, Transaction, types::Json};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Portable {
    pub name: String,
    pub revision: i32,
    pub description: String,
    pub instructions: String,
    pub aliases: Vec<String>,
    pub purposes: BTreeMap<String, String>,
}

pub fn included(flows: &[Workflow]) -> bool {
    flows.iter().any(|f| !f.skills.is_empty())
}

fn pins(flow: &mut Workflow, mut rewrite: impl FnMut(&str) -> Result<String>) -> Result<()> {
    for node in flow
        .definition
        .nodes
        .iter_mut()
        .filter(|n| n.kind == "ai.agent")
    {
        let Some(raw) = node.config.get_mut("skills") else {
            continue;
        };
        if raw.is_null() || raw.as_str().is_some_and(|s| s.trim().is_empty()) {
            continue;
        }
        let text = raw.is_string();
        if let Some(s) = raw.as_str() {
            *raw =
                serde_json::from_str(s).map_err(|_| Error::Invalid("Invalid skill list".into()))?;
        }
        let list = raw
            .as_array_mut()
            .filter(|v| v.len() <= 8)
            .ok_or_else(|| Error::Invalid("Expected up to eight skill pins".into()))?;
        for pin in list {
            let id = pin["id"]
                .as_str()
                .ok_or_else(|| Error::Invalid("Missing skill pin".into()))?;
            pin["id"] = Value::String(rewrite(id)?);
        }
        if text {
            *raw = Value::String(raw.to_string())
        }
    }
    Ok(())
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn portable_skill_choices_are_atomic_across_tenants(pool: wormation_db::PgPool) {
    use serde_json::json;
    use wormation_db::DEFAULT_TENANT_ID as source;
    let dest: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('destination','Destination') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let actor = Uuid::new_v4();
    let draft = agent_library::save(
        &pool,
        source,
        actor,
        agent_library::Request {
            name: "support".into(),
            description: "Check tickets".into(),
            instructions: "Check status".into(),
            aliases: vec!["find".into()],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let published =
        agent_library::publish(&pool, source, actor, "support", &draft.id.to_string(), None)
            .await
            .unwrap();
    let folder = agent_library::folders::save(&pool, source, None, None, Some("Private shelf"))
        .await
        .unwrap();
    agent_library::folders::move_skill(&pool, source, "support", "", Some(folder.id))
        .await
        .unwrap();
    let mut bundle = super::decode(include_str!(
        "../../../../examples/agent-skills/order-support.json"
    ))
    .unwrap();
    let pins = json!([{"id":published.id,"bindings":{"find":"lookup"}}]);
    bundle.flows[0].definition.nodes[1].config["skills"] = pins.clone();
    attach(
        &mut pool.acquire().await.unwrap(),
        source,
        &mut bundle.flows,
    )
    .await
    .unwrap();
    let wire = super::canonical_json(&super::bundle(bundle.flows, Default::default())).unwrap();
    assert!(!wire.contains(&published.id.to_string()) && !wire.contains(&source.to_string()));
    assert!(!wire.contains(&folder.id.to_string()) && !wire.contains("Private shelf"));
    let mut decoded = super::decode(&wire).unwrap();
    assert_eq!(decoded.format, super::WITH_SKILLS);
    decoded.format = 1;
    assert!(super::decode(&super::canonical_json(&decoded).unwrap()).is_err());
    let original = decoded.flows;
    let choices = |name: &str| BTreeMap::from([("support@1".into(), name.to_owned())]);
    let mut tx = pool.begin().await.unwrap();
    let mut copy = original.clone();
    assert!(
        resolve(
            &mut tx,
            dest,
            Some(actor),
            &mut copy,
            Some(&BTreeMap::new())
        )
        .await
        .is_err()
    );
    tx.rollback().await.unwrap();
    for (i, selection) in ["create:support", "create:support", "create:second"]
        .into_iter()
        .enumerate()
    {
        let mut copy = original.clone();
        if i == 2 {
            copy[0].skills.get_mut("support@1").unwrap().instructions = "Changed".into()
        }
        let mut tx = pool.begin().await.unwrap();
        resolve(
            &mut tx,
            dest,
            Some(actor),
            &mut copy,
            Some(&choices(selection)),
        )
        .await
        .unwrap();
        let local = &copy[0].definition.nodes[1].config["skills"][0];
        assert_ne!(local["id"], published.id.to_string());
        assert_eq!(local["bindings"], pins[0]["bindings"]);
        let rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_skills WHERE tenant_id=$1 AND revision>0",
        )
        .bind(dest)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(rows, if i == 2 { 2 } else { 1 });
        tx.commit().await.unwrap();
    }
    let mut conflict = original;
    conflict[0]
        .skills
        .get_mut("support@1")
        .unwrap()
        .instructions = "Other text".into();
    let local = agent_library::history(&pool, dest, "support", "", 0)
        .await
        .unwrap()
        .0[1]
        .id;
    let mut tx = pool.begin().await.unwrap();
    assert!(
        resolve(
            &mut tx,
            dest,
            Some(actor),
            &mut conflict.clone(),
            Some(&choices("create:support"))
        )
        .await
        .is_err()
    );
    tx.rollback().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    resolve(
        &mut tx,
        dest,
        Some(actor),
        &mut conflict,
        Some(&choices(&format!("reuse:{local}"))),
    )
    .await
    .unwrap();
    assert_eq!(
        conflict[0].definition.nodes[1].config["skills"][0]["id"],
        local.to_string()
    );
}

pub async fn attach(db: &mut PgConnection, tenant: Uuid, flows: &mut [Workflow]) -> Result<()> {
    let mut ids = BTreeSet::new();
    for flow in &mut *flows {
        pins(flow, |id| {
            ids.insert(
                id.parse::<Uuid>()
                    .map_err(|_| Error::Invalid("Invalid skill revision".into()))?,
            );
            Ok(id.into())
        })?;
    }
    if ids.is_empty() {
        return Ok(());
    }
    let rows: Vec<(Uuid, Json<Portable>)> = sqlx::query_as(
        "SELECT id,jsonb_build_object('name',name,'revision',revision,
        'description',description,'instructions',instructions,'aliases',aliases,'purposes',purposes)
        FROM agent_skills WHERE tenant_id=$1 AND id=ANY($2) AND revision>0",
    )
    .bind(tenant)
    .bind(ids.into_iter().collect::<Vec<_>>())
    .fetch_all(db)
    .await?;
    let rows: BTreeMap<_, _> = rows.into_iter().collect();
    let mut bytes = 0;
    for flow in flows {
        let mut skills = BTreeMap::new();
        pins(flow, |id| {
            let skill = id
                .parse::<Uuid>()
                .ok()
                .and_then(|id| rows.get(&id))
                .ok_or(Error::NotFound("published skill"))?;
            let key = format!("{}@{}", skill.name, skill.revision);
            if skills.insert(key.clone(), skill.0.clone()).is_none() {
                bytes += skill.instructions.len() + skill.description.len();
                if bytes > super::MAX_BYTES {
                    return Err(Error::Invalid("Skill bundle exceeds 2 MiB".into()));
                }
            }
            Ok(key)
        })?;
        flow.skills = skills;
    }
    Ok(())
}

/// File imports require a choice for each skill. Internal package publication and
/// Git pull can only resolve identical content already present in the tenant.
pub async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    actor: Option<Uuid>,
    flows: &mut [Workflow],
    choices: Option<&BTreeMap<String, String>>,
) -> Result<()> {
    let mut catalogue = BTreeMap::new();
    for flow in &mut *flows {
        if flow.skills.is_empty() {
            continue;
        }
        let mut used = BTreeSet::new();
        pins(flow, |key| {
            used.insert(key.to_owned());
            Ok(key.into())
        })?;
        if !used.iter().eq(flow.skills.keys()) {
            return Err(Error::Invalid("Skill pins do not match the bundle".into()));
        }
        for (key, skill) in std::mem::take(&mut flow.skills) {
            if key != format!("{}@{}", skill.name, skill.revision)
                || skill.revision < 1
                || catalogue.get(&key).is_some_and(|prev| prev != &skill)
            {
                return Err(Error::Invalid("Conflicting skill references".into()));
            }
            catalogue.insert(key, skill);
        }
    }
    if choices.is_some_and(|map| !map.keys().eq(catalogue.keys())) {
        return Err(Error::Invalid(
            "Review each bundled skill before importing".into(),
        ));
    }
    if catalogue.is_empty() {
        return Ok(());
    }
    let mut resolved = BTreeMap::new();
    for (key, skill) in catalogue {
        let mut req = agent_library::Request {
            name: skill.name,
            description: skill.description,
            instructions: skill.instructions,
            aliases: skill.aliases,
            purposes: skill.purposes.into_iter().collect(),
            ..Default::default()
        };
        agent_library::validate(&mut req)?;
        let purposes = Json(&req.purposes);
        let identical:Option<Uuid>=sqlx::query_scalar("SELECT id FROM agent_skills WHERE tenant_id=$1 AND name=$2
            AND revision>0 AND description=$3 AND instructions=$4 AND aliases=$5 AND purposes=$6 ORDER BY revision DESC LIMIT 1")
            .bind(tenant).bind(&req.name).bind(&req.description).bind(&req.instructions).bind(&req.aliases).bind(purposes)
            .fetch_optional(&mut **tx).await?;
        let choice = choices.map(|map| map[&key].as_str());
        let id = if let Some(id) = identical {
            id
        } else if let Some(id) = choice
            .and_then(|v| v.strip_prefix("reuse:"))
            .and_then(|v| v.parse::<Uuid>().ok())
        {
            sqlx::query_scalar("SELECT id FROM agent_skills WHERE tenant_id=$1 AND id=$2 AND revision>0 AND name=$3 AND aliases=$4")
                .bind(tenant).bind(id).bind(&req.name).bind(&req.aliases).fetch_optional(&mut **tx).await?
                .ok_or(Error::Conflict("Choose a published revision with matching tool aliases"))?
        } else if let Some(name) = choice
            .and_then(|v| v.strip_prefix("create:"))
            .filter(|v| agent_library::valid_name(v))
        {
            let rows:Vec<(Uuid,i32)>=sqlx::query_as("INSERT INTO agent_skills(tenant_id,name,revision,description,instructions,aliases,actor,purposes)
                SELECT $1,$2,r,$3,$4,$5,$6,$7 FROM generate_series(0,1) r ON CONFLICT DO NOTHING RETURNING id,revision")
                .bind(tenant).bind(name).bind(&req.description).bind(&req.instructions).bind(req.aliases)
                .bind(actor.map_or_else(||"import".into(),|a|a.to_string())).bind(purposes).fetch_all(&mut **tx).await?;
            if rows.len() != 2 {
                return Err(Error::Conflict(
                    "Skill name in use. Choose another name or an existing revision.",
                ));
            }
            rows.into_iter()
                .find(|row| row.1 == 1)
                .ok_or(Error::NotFound("imported revision"))?
                .0
        } else {
            return Err(Error::Invalid(format!(
                "Review {key}: choose an existing revision or a new skill name"
            )));
        };
        resolved.insert(key, id.to_string());
    }
    for flow in flows {
        pins(flow, |key| {
            resolved
                .get(key)
                .cloned()
                .ok_or_else(|| Error::Invalid("Unknown bundled skill".into()))
        })?;
    }
    Ok(())
}
