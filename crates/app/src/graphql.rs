use crate::{Error, Result};
use wormation_db::{PgPool, Uuid, graphql, graphql::Kind};

pub async fn begin(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    kind: Kind,
    endpoint: &str,
    credential: Option<Uuid>,
) -> Result<Uuid> {
    let endpoint = endpoint.trim_end_matches('/');
    if endpoint.len() > 4096
        || endpoint.contains("{{")
        || !url::Url::parse(endpoint).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && (kind == Kind::Graphql || url.path() == "/")
        })
    {
        return Err(Error::Invalid(
            match kind {
                Kind::Graphql => {
                    "Use an HTTP(S) endpoint without credentials, query, expressions or fragment"
                }
                Kind::Grpc => "Use an http:// or https:// server URL without a path, credentials or expressions",
            }
            .into(),
        ));
    }
    if let Some(credential) = credential {
        wormation_db::credentials::get(pool, wormation_credentials::Address { tenant, credential })
            .await?
            .filter(|c| wormation_nodes::HTTP_CREDENTIALS.contains(&c.kind.as_str()))
            .ok_or(Error::NotFound("HTTP credential"))?;
    }
    graphql::enqueue(pool, tenant, actor, kind, endpoint, credential)
        .await?
        .ok_or(Error::NotFound("HTTP credential"))
}

pub async fn get(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    kind: Kind,
    id: Uuid,
) -> Result<graphql::Page> {
    graphql::get(pool, tenant, actor, kind, id)
        .await?
        .ok_or(Error::NotFound(
            "schema job (expired or credential changed)",
        ))
}
