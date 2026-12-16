use super::{auth, db_err, pb};
use crate::api::parse_id;
use tonic::{Request, Status};
use wormation_db::{
    PgPool, Uuid,
    plugin_network::{self, Change, Rule},
};

fn admin<T>(req: &Request<T>) -> Result<Uuid, Status> {
    let principal = auth::principal(req)?;
    principal
        .user_id
        .filter(|_| auth::installation_admin(principal))
        .ok_or_else(|| Status::permission_denied("installation administrator required"))
}

fn message(rule: Rule) -> pb::PluginNetworkRule {
    pb::PluginNetworkRule {
        cidr: rule.cidr,
        description: rule.description,
        enabled: rule.enabled,
        revision: rule.revision.to_string(),
    }
}

pub(super) async fn list(
    pool: &PgPool,
    req: Request<pb::ListPluginNetworkRulesRequest>,
) -> Result<pb::ListPluginNetworkRulesResponse, Status> {
    admin(&req)?;
    let tenant = parse_id(&req.get_ref().tenant_id)?;
    let rules = plugin_network::list(pool, tenant)
        .await
        .map_err(db_err)?
        .into_iter()
        .map(message)
        .collect();
    Ok(pb::ListPluginNetworkRulesResponse { rules })
}

fn changed(result: wormation_db::Result<Change>) -> Result<Rule, Status> {
    match result {
        Ok(Change::Saved(row)) => Ok(row),
        Ok(Change::Full) => Err(Status::resource_exhausted(
            "Enable up to 32 ranges per tenant.",
        )),
        Ok(Change::Conflict) => Err(Status::aborted(
            "Range already exists or was changed. Reload the list.",
        )),
        Err(e) if e.is_unique_violation() => {
            Err(Status::already_exists("This range already exists."))
        }
        Err(e) => Err(db_err(e)),
    }
}

pub(super) async fn save(
    pool: &PgPool,
    req: Request<pb::SavePluginNetworkRuleRequest>,
) -> Result<pb::SavePluginNetworkRuleResponse, Status> {
    let actor = admin(&req)?;
    let input = req.into_inner();
    let tenant = parse_id(&input.tenant_id)?;
    let data = input
        .rule
        .ok_or_else(|| Status::invalid_argument("rule required"))?;
    let revision = (!data.revision.is_empty())
        .then(|| parse_id(&data.revision))
        .transpose()?;
    let description = data.description.trim();
    if description.chars().count() > 200 || description.chars().any(char::is_control) {
        return Err(Status::invalid_argument(
            "Use a single line of up to 200 characters.",
        ));
    }
    let cidr = wormation_nodes::HttpOptions::normalize_plugin_range(&data.cidr)
        .map_err(Status::invalid_argument)?;
    let row = Rule {
        cidr,
        description: description.to_owned(),
        enabled: data.enabled,
        revision: Uuid::nil(),
    };
    let rule = message(changed(
        plugin_network::change(pool, tenant, actor, revision, Some(&row)).await,
    )?);
    Ok(pb::SavePluginNetworkRuleResponse { rule: Some(rule) })
}

pub(super) async fn delete(
    pool: &PgPool,
    req: Request<pb::DeletePluginNetworkRuleRequest>,
) -> Result<pb::DeletePluginNetworkRuleResponse, Status> {
    let actor = admin(&req)?;
    let input = req.into_inner();
    changed(
        plugin_network::change(
            pool,
            parse_id(&input.tenant_id)?,
            actor,
            Some(parse_id(&input.revision)?),
            None,
        )
        .await,
    )?;
    Ok(pb::DeletePluginNetworkRuleResponse {})
}
