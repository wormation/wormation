use std::{collections::BTreeSet, sync::Arc};

use async_trait::async_trait;
use serde_json::{Value, json};
use wormation_credentials::Resolved;
use wormation_expr::{Scope as ItemScope, render_string, render_value};
use wormation_nodes::{
    CredentialField, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, Registry,
};

mod ber;
mod client;
mod filter;
#[cfg(test)]
mod tests;

use client::{Budget, Client, Failure, Found, MAX_ENTRIES, Scope, Search};

const DEFAULT_FILTER: &str = "(objectClass=*)";
const SUMMARY: &str = "summary";

struct Ldap;

pub fn register(registry: &mut Registry) {
    registry.register(Arc::new(Ldap));
}

pub async fn test(credential: &Resolved) -> Result<(), String> {
    Client::connect(credential, &super::tls_client())
        .await?
        .close()
        .await;
    Ok(())
}

fn scope(config: &Value) -> Result<Scope, String> {
    match config["scope"].as_str().unwrap_or("subtree") {
        "subtree" => Ok(Scope::Subtree),
        "oneLevel" => Ok(Scope::OneLevel),
        "base" => Ok(Scope::Base),
        _ => Err("choose a search scope".into()),
    }
}

fn attributes(config: &Value) -> Result<Vec<String>, String> {
    let names: Vec<String> = config["attributes"]
        .as_str()
        .unwrap_or_default()
        .split([',', '\n', ' '])
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    if names.is_empty() || names.len() > 200 {
        return Err("enter 1 to 200 attributes to return, or * for all".into());
    }
    match names
        .iter()
        .find(|name| !matches!(name.as_str(), "*" | "+") && !filter::is_attribute(name))
    {
        Some(name) => Err(format!("`{name}` is not a valid attribute name")),
        None => Ok(names),
    }
}

fn limit(config: &Value) -> Result<usize, String> {
    match &config["limit"] {
        Value::Null => Ok(100),
        value => value
            .as_u64()
            .or_else(|| {
                value
                    .as_f64()
                    .filter(|n| n.fract() == 0.0)
                    .map(|n| n as u64)
            })
            .map(|limit| limit as usize)
            .filter(|limit| (1..=MAX_ENTRIES).contains(limit))
            .ok_or_else(|| "the limit must be between 1 and 10,000".into()),
    }
}

/// Every name in the filter needs one value, and every value must be used.
fn check_names<'a>(
    used: &BTreeSet<String>,
    given: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    let mut missing = used.clone();
    for name in given {
        if !filter::is_name(name) {
            return Err(format!("`{name}` is not a valid filter value name"));
        }
        if !missing.remove(name) {
            return Err(format!("the filter does not use the value `{name}`"));
        }
    }
    missing
        .first()
        .map_or(Ok(()), |name| Err(filter::missing(name)))
}

fn filter_values(config: &Value, scope: &ItemScope<'_>) -> Result<Vec<(String, String)>, String> {
    let rendered =
        render_value(&config["filterValues"], scope).map_err(|error| error.to_string())?;
    super::name_values(&rendered, "filter values")?
        .into_iter()
        .map(|(name, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(true) => "TRUE".into(),
                Value::Bool(false) => "FALSE".into(),
                _ => {
                    return Err(format!(
                        "filter value `{name}` must be text, a number or true/false"
                    ));
                }
            };
            // `(cn=:name*)` with an empty name would match every entry.
            if text.is_empty() {
                return Err(format!("filter value `{name}` is empty"));
            }
            Ok((name.to_owned(), text))
        })
        .collect()
}

async fn search(
    client: &mut Client,
    credential: &Resolved,
    config: &Value,
    scope: &ItemScope<'_>,
    budget: &mut Budget,
) -> Result<Found, Failure> {
    let prepared = (|| {
        let base = render_string(config["baseDn"].as_str().unwrap_or_default(), scope)
            .map_err(|error| error.to_string())?;
        let base = [
            base.trim(),
            credential
                .public
                .get("baseDn")
                .map_or("", |base| base.trim()),
        ]
        .into_iter()
        .find(|base| !base.is_empty())
        .ok_or("enter a Base DN, here or in the credential")?
        .to_owned();
        let values = filter_values(config, scope)?;
        let text = config["filter"]
            .as_str()
            .filter(|text| !text.trim().is_empty());
        let names = values.iter().map(|(name, _)| name.as_str());
        let text = text.unwrap_or(DEFAULT_FILTER);
        check_names(&filter::compile(text, None)?.1, names)?;
        let (filter, _) = filter::compile(text, Some(&values.into_iter().collect()))?;
        Ok((base, filter))
    })();
    let (base, filter) = prepared.map_err(Failure::Refused)?;
    let search = Search {
        base: &base,
        scope: self::scope(config).map_err(Failure::Refused)?,
        filter: &filter,
        attributes: &attributes(config).map_err(Failure::Refused)?,
        limit: limit(config).map_err(Failure::Refused)?,
    };
    let found = client.search(&search, budget).await?;
    if found.entries.is_empty() && config["onEmpty"] == "error" {
        return Err(Failure::Refused("no entry matches the search".into()));
    }
    Ok(found)
}

impl Ldap {
    async fn execute_with(
        &self,
        mut ctx: NodeContext<'_>,
        tls: Arc<rustls::ClientConfig>,
    ) -> Result<NodeResult, NodeError> {
        self.check_config(ctx.config).map_err(NodeError::Config)?;
        let items = ctx.take_main();
        let mut main = Vec::new();
        let mut summary = Vec::new();
        let mut errors = Vec::new();
        let mut sources = ctx.output_sources();
        if !items.is_empty() {
            let credential = super::credential(&ctx, "ldap").await?;
            let connect = async || {
                Client::connect(&credential, &tls)
                    .await
                    .map_err(|error| credential.secrets.redact(&error))
            };
            let mut client = Some(connect().await.map_err(NodeError::Execution)?);
            let mut unreachable = false;
            let mut budget = Budget {
                entries: MAX_ENTRIES,
                bytes: 8 * 1024 * 1024,
            };
            let scope = ctx.scope();
            for (index, item) in items.iter().enumerate() {
                // Searches change nothing, so reconnecting after a timeout is safe. Try it once.
                if client.is_none() && !unreachable {
                    client = connect().await.ok();
                    unreachable = client.is_none();
                }
                let result = match &mut client {
                    Some(client) => {
                        let scope = scope.item(item, &items, index);
                        search(client, &credential, ctx.config, &scope, &mut budget).await
                    }
                    None => Err(Failure::Refused(
                        "not attempted, because the LDAP server could not be reached again".into(),
                    )),
                };
                match result {
                    Ok(found) => {
                        summary.push(json!({
                            "returned": found.entries.len(),
                            "truncated": found.truncated,
                            "skippedReferrals": found.referrals,
                        }));
                        sources.record(SUMMARY, (0, index), None);
                        for entry in found.entries {
                            main.push(entry.output());
                            sources.record("main", (0, index), None);
                        }
                    }
                    Err(error) => {
                        if matches!(error, Failure::Lost(_)) {
                            client = None;
                        }
                        let error = credential.secrets.redact(&error.message());
                        ctx.item_error(&mut errors, index, item, error)?;
                    }
                }
            }
            if let Some(client) = client {
                client.close().await;
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([("main".into(), main), (SUMMARY.into(), summary)]),
            errors,
        ))
    }
}

#[async_trait]
impl Node for Ldap {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: "integration.ldap".into(),
            display_name: "LDAP Search".into(),
            category: "Integrations".into(),
            description:
                "Find people, groups and devices in an LDAP directory or Active Directory.".into(),
            icon: "contact-round".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into(), SUMMARY.into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"credential","label":"LDAP credential","type":"credential","required":true},
                {"name":"baseDn","label":"Base DN","type":"string","expression":true,"placeholder":"ou=people,dc=example,dc=com",
                 "description":"Leave blank to use the credential's base DN."},
                {"name":"scope","label":"Scope","type":"select","default":"subtree","runtimeExpression":false,
                 "options":[{"value":"subtree","label":"Base and everything below"},{"value":"oneLevel","label":"One level below the base"},
                            {"value":"base","label":"Only the base entry"}]},
                {"name":"filter","label":"Filter","type":"text","default":DEFAULT_FILTER,"runtimeExpression":false,
                 "placeholder":"(&(objectClass=person)(mail=:mail))",
                 "description":"Write :name for a value from your data and set it under Filter values."},
                {"name":"filterValues","label":"Filter values","type":"keyValue","expression":true,
                 "description":"Values match literally. Characters such as * and ) have no special meaning."},
                {"name":"attributes","label":"Attributes","type":"text","required":true,"runtimeExpression":false,"placeholder":"cn, mail, memberOf",
                 "description":"Separate names with commas. Use * for all regular attributes and + for operational ones."},
                {"name":"limit","label":"Limit per input item","type":"number","default":100},
                {"name":"onEmpty","label":"If nothing matches","type":"select","default":"none","runtimeExpression":false,
                 "options":[{"value":"none","label":"Return no item"},{"value":"error","label":"Fail the item"}]}
            ]}),
            credentials: &[CredentialField {
                field: "credential",
                types: &["ldap"],
                required: true,
            }],
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        scope(config)?;
        attributes(config)?;
        if !config["limit"].is_string() {
            limit(config)?;
        }
        let text = config["filter"]
            .as_str()
            .filter(|text| !text.trim().is_empty());
        let (_, used) = filter::compile(text.unwrap_or(DEFAULT_FILTER), None)?;
        if config["filterValues"].is_string() {
            return Ok(()); // An expression supplies the names when the node runs.
        }
        check_names(
            &used,
            super::name_values(&config["filterValues"], "filter values")?
                .into_iter()
                .map(|row| row.0),
        )
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        self.execute_with(ctx, super::tls_client()).await
    }
}
