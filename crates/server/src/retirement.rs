use crate::{Cli, server_registry};
use anyhow::{Context, ensure};
use serde_json::json;
use std::collections::BTreeMap;
use wormation_app::native_retirement as inventory;
use wormation_db::Uuid;
use wormation_nodes::Registry;

#[cfg(test)]
mod tests;

#[derive(Default)]
struct Summary {
    tenants: u64,
    documents: u64,
    blockers: u64,
    incomplete: u64,
}

fn validate(registry: &Registry, check: &[String]) -> anyhow::Result<()> {
    inventory::require_native_support(registry)?;
    for key in check {
        let (kind, version) = key
            .split_once('@')
            .context("expected integration.kind@version")?;
        let version = version.parse::<u32>()?;
        ensure!(
            inventory::candidate(registry, kind, version) && key == &format!("{kind}@{version}"),
            "unknown retirement candidate"
        );
    }
    Ok(())
}

async fn scan(
    cli: &Cli,
    slug: Option<&str>,
    json: bool,
    check: &[String],
) -> anyhow::Result<Summary> {
    let url = cli
        .database_url
        .as_deref()
        .context("missing DATABASE_URL")?;
    let pool = wormation_db::connect(url, 1).await?;
    let registry = server_registry(&pool, &cli.serve).await?;
    validate(&registry, check)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut summary = Summary::default();
    let mut last: Option<Uuid> = None;
    while let Some((id, tenant)) = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, slug FROM tenants WHERE ($1::text IS NULL OR slug=$1)
         AND ($2::uuid IS NULL OR id>$2) ORDER BY id LIMIT 1",
    )
    .bind(slug)
    .bind(last)
    .fetch_optional(&mut *tx)
    .await?
    {
        last = Some(id);
        summary.tenants += 1;
        let mut cursor = String::new();
        let mut counts = BTreeMap::new();
        let mut documents = 0;
        loop {
            let page = inventory::page(&mut tx, &registry, id, &cursor).await?;
            documents += u64::from(page.documents);
            for row in page.references {
                let selected = row.status == "blocked"
                    && (check.is_empty()
                        || check.iter().any(|key| {
                            key == &format!("{}@{}", row.kind, row.behavior.unwrap_or(1))
                        }));
                summary.blockers += u64::from(selected);
                summary.incomplete += u64::from(row.status == "incomplete");
                // Pin digests and unknown versions can have unbounded cardinality.
                // Stream their details, keeping only fixed-size buckets in memory.
                let native = (row.status == "blocked")
                    .then(|| (row.kind.clone(), row.behavior.unwrap_or(1), row.implicit));
                *counts
                    .entry((row.source.clone(), row.status, native))
                    .or_insert(0_u64) += 1;
                if json {
                    println!(
                        "{}",
                        json!({"event":"reference","tenant":tenant,"selected":selected,"reference":row})
                    );
                } else {
                    println!(
                        "{tenant} {} {} revision={} member={} node={} {} {}{} {}{}: {}",
                        row.source,
                        row.object_id,
                        row.revision,
                        row.member.map(|m| m.to_string()).unwrap_or_default(),
                        row.node_id,
                        row.kind,
                        row.behavior.map(|v| format!("v{v}")).unwrap_or_default(),
                        if row.implicit { " (implicit)" } else { "" },
                        row.status,
                        if selected { " [selected]" } else { "" },
                        row.action
                    );
                }
            }
            cursor = page.next_cursor;
            if cursor.is_empty() {
                break;
            }
        }
        summary.documents += documents;
        if json {
            let counts: Vec<_> = counts
                .into_iter()
                .map(|((source, status, native), uses)| {
                    let mut count = json!({"source":source,"status":status,"uses":uses});
                    if let Some((kind, behavior, implicit)) = native {
                        count["kind"] = json!(kind);
                        count["behavior"] = json!(behavior);
                        count["implicit"] = json!(implicit);
                    }
                    count
                })
                .collect();
            println!(
                "{}",
                json!({"event":"tenant","tenant":tenant,"documents":documents,"counts":counts})
            );
        } else {
            println!("tenant={tenant} documents={documents}");
            for ((source, status, native), uses) in counts {
                if let Some((kind, behavior, implicit)) = native {
                    let pin = if implicit { "implicit" } else { "explicit" };
                    println!("  {source}\t{kind}@{behavior} {pin}\t{uses}");
                } else {
                    println!("  {source}\t{status}\t{uses}");
                }
            }
        }
    }
    ensure!(summary.tenants > 0, "no matching tenant");
    tx.commit().await?;
    Ok(summary)
}

pub async fn run(cli: &Cli, slug: Option<&str>, json: bool, check: &[String]) -> i32 {
    let summary = match scan(cli, slug, json, check).await {
        Ok(result) => result,
        Err(_) => {
            eprintln!(
                "Inventory incomplete. Check database access, schema, tenant, registry and explicit integration.kind@version candidates."
            );
            Summary {
                incomplete: 1,
                ..Default::default()
            }
        }
    };
    let Summary {
        tenants,
        documents,
        blockers,
        incomplete,
    } = summary;
    let (status, code) = if incomplete > 0 {
        ("incomplete", 3)
    } else if blockers > 0 {
        ("blocked", 2)
    } else {
        ("clear", 0)
    };
    if json {
        println!(
            "{}",
            json!({"event":"result","status":status,"tenants":tenants,"documents":documents,
            "blockers":blockers,"incomplete":incomplete,"candidates":check,"all_tenants":slug.is_none()})
        );
    } else {
        println!(
            "{status}: tenants={tenants} documents={documents} blockers={blockers} incomplete={incomplete}"
        );
    }
    if check.is_empty() && code == 2 {
        0
    } else {
        code
    }
}
