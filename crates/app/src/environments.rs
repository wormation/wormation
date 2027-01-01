use serde_json::Value;
use wormation_db::{
    PgPool, Uuid,
    environments::{self, Variable},
};

use crate::{Error, Result};
pub use wormation_db::environments::Access;

pub const DEFAULT: &str = "default";

#[derive(serde::Serialize)]
pub struct Environment {
    pub name: String,
    pub registered: bool,
    pub protected: bool,
    pub can_write: bool,
}

fn can_write(access: Access, protected: Option<bool>) -> bool {
    match access {
        Access::Admin => true,
        Access::Editor => protected == Some(false),
        Access::ReadOnly => false,
    }
}

pub async fn catalog(pool: &PgPool, tenant: Uuid, access: Access) -> Result<Vec<Environment>> {
    Ok(environments::catalog(pool, tenant)
        .await?
        .into_iter()
        .map(|row| Environment {
            name: row.name,
            registered: row.protected.is_some(),
            protected: row.protected.unwrap_or(false),
            can_write: can_write(access, row.protected),
        })
        .collect())
}

pub async fn list(pool: &PgPool, tenant: Uuid) -> Result<Vec<String>> {
    Ok(environments::catalog(pool, tenant)
        .await?
        .into_iter()
        .map(|row| row.name)
        .collect())
}

pub async fn create(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    name: &str,
    protected: bool,
) -> Result<()> {
    validate_name(name)?;
    let mut tx = pool.begin().await.map_err(wormation_db::DbError::from)?;
    environments::lock(&mut tx, tenant).await?;
    if name == DEFAULT || !environments::register(&mut tx, tenant, name, protected).await? {
        return Err(Error::AlreadyExists("this environment already exists"));
    }
    wormation_db::team::audit(
        &mut *tx,
        tenant,
        actor,
        "environment.create",
        None,
        &serde_json::json!({ "environment": name, "protected": protected }),
    )
    .await?;
    tx.commit().await.map_err(wormation_db::DbError::from)?;
    Ok(())
}

pub async fn set_protection(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    name: &str,
    protected: bool,
) -> Result<()> {
    validate_name(name)?;
    let mut tx = pool.begin().await?;
    environments::lock(&mut tx, tenant).await?;
    if !environments::set_protection(&mut tx, tenant, name, protected).await? {
        return Err(Error::NotFound("registered environment"));
    }
    wormation_db::team::audit(
        &mut *tx,
        tenant,
        actor,
        "environment.protection_change",
        None,
        &serde_json::json!({"environment": name, "protected": protected}),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn list_variables(
    pool: &PgPool,
    tenant: Uuid,
    environment: Option<&str>,
) -> Result<Vec<Variable>> {
    if let Some(environment) = environment {
        validate_name(environment)?;
    }
    Ok(environments::list(pool, tenant, environment).await?)
}

pub fn validate_name(name: &str) -> Result<()> {
    let mut bytes = name.bytes();
    if name.len() > 64
        || !bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        || !bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(Error::Invalid("use a name of up to 64 letters, digits, underscores or hyphens, starting with a letter or underscore".into()));
    }
    Ok(())
}

pub fn validate_variable(variable: &Variable) -> Result<()> {
    validate_name(&variable.environment)?;
    validate_name(&variable.name)?;
    if variable.value.0.to_string().len() > 4096 {
        return Err(Error::Invalid(
            "a variable is limited to 4 KiB of JSON".into(),
        ));
    }
    Ok(())
}

pub enum VariableChange {
    Upsert,
    Create,
    Remove,
}

impl VariableChange {
    pub fn from_flags(remove: bool, create_only: bool) -> Result<Self> {
        match (remove, create_only) {
            (true, true) => Err(Error::Invalid("cannot create and remove a variable".into())),
            (true, false) => Ok(Self::Remove),
            (false, true) => Ok(Self::Create),
            (false, false) => Ok(Self::Upsert),
        }
    }

    pub fn parse_value(&self, value_json: &str) -> Result<Value> {
        if matches!(self, Self::Remove) {
            return Ok(Value::Null);
        }
        if value_json.len() > 4096 {
            return Err(Error::Invalid(
                "a variable is limited to 4 KiB of JSON".into(),
            ));
        }
        serde_json::from_str(value_json)
            .map_err(|_| Error::Invalid("variable must be valid JSON".into()))
    }
}

pub async fn change(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    access: Access,
    variable: Variable,
    mode: VariableChange,
) -> Result<()> {
    validate_variable(&variable)?;
    let mut tx = pool.begin().await.map_err(wormation_db::DbError::from)?;
    environments::lock(&mut tx, tenant).await?;
    // Read after acquiring the lock: a concurrent protection change may have
    // committed while this request waited. Draft references are not grants.
    let protected = environments::protection(&mut tx, tenant, &variable.environment).await?;
    if !can_write(access, protected) {
        return Err(Error::Permission(
            "Variable changes require an unprotected, registered environment or tenant admin access.",
        ));
    }
    if matches!(mode, VariableChange::Create)
        && environments::contains(&mut tx, tenant, &variable).await?
    {
        return Err(Error::AlreadyExists("this variable already exists"));
    }
    let remove = matches!(mode, VariableChange::Remove);
    if !remove && protected.is_none() {
        // Preserve the admin upsert contract for older clients.
        environments::register(&mut tx, tenant, &variable.environment, false).await?;
    }
    let changed = environments::change(&mut tx, tenant, &variable, remove).await?;
    if !changed && !remove {
        return Err(Error::Conflict(
            "this environment already has 128 variables",
        ));
    }
    if changed {
        wormation_db::team::audit(&mut *tx, tenant, actor, "environment.variable_change", None,
            &serde_json::json!({"environment":variable.environment,"name":variable.name,"removed":remove})).await?;
    }
    tx.commit().await.map_err(wormation_db::DbError::from)?;
    Ok(())
}

pub async fn values(pool: &PgPool, tenant: Uuid, environment: Option<&str>) -> Result<Value> {
    let name = environment.unwrap_or(DEFAULT);
    validate_name(name)?;
    Ok(environments::values(pool, tenant, name).await?.0)
}
