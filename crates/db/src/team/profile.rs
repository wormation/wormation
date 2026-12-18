use super::{audit, lock_roles};
use crate::{PgPool, Result, Uuid, appearance::Logo};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub struct Profile {
    pub timezone: Option<wormation_expr::Tz>,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) tags: Vec<String>,
    // None preserves the current icon; Some(None) clears it.
    pub(super) icon: Option<Option<String>>,
}

impl Profile {
    pub fn validate(
        name: &str,
        description: &str,
        tags: &[String],
        icon: Option<Option<String>>,
    ) -> std::result::Result<Self, &'static str> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control) {
            return Err("provide a tenant name of 1–120 characters");
        }
        let description = description.replace("\r\n", "\n");
        let description = description.trim();
        if description.chars().count() > 500
            || description
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        {
            return Err("provide a description of up to 500 characters without control characters");
        }
        let mut normalized = Vec::new();
        for tag in tags {
            let tag = tag
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
            if tag.is_empty()
                || tag.len() > 32
                || !tag
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_. ".contains(&c))
            {
                return Err(
                    "tags must contain 1–32 letters, digits, spaces, dots, underscores or hyphens",
                );
            }
            if !normalized.contains(&tag) {
                normalized.push(tag);
            }
            if normalized.len() > 8 {
                return Err("at most eight tags are allowed");
            }
        }
        if let Some(Some(id)) = &icon
            && !crate::resource_icons::contains(id)
        {
            return Err("choose a known tenant icon");
        }
        Ok(Self {
            timezone: None,
            name: name.into(),
            description: description.into(),
            tags: normalized,
            icon,
        })
    }
}

pub async fn update_profile(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    profile: Profile,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    if !matches!(
        lock_roles(&mut tx, tenant, actor).await?.as_deref(),
        Some("owner" | "admin")
    ) {
        return Ok(false);
    }
    let changed = sqlx::query(
        "UPDATE tenants SET name = $2, description = $3, tags = $4,
          icon = CASE WHEN $5 THEN $6 ELSE icon END, timezone = coalesce($7, timezone), updated_at = now()
         WHERE id = $1 AND (name <> $2 OR description <> $3 OR tags <> $4 OR ($5 AND icon IS DISTINCT FROM $6) OR timezone <> $7)"
    ).bind(tenant).bind(profile.name).bind(profile.description).bind(profile.tags)
        .bind(profile.icon.is_some()).bind(profile.icon.flatten()).bind(profile.timezone.map(|tz| tz.name())).execute(&mut *tx).await?;
    if changed.rows_affected() > 0 {
        if profile.timezone.is_some() {
            // Wake only open editors. The normal watch heartbeat also covers
            // reconnects and viewers whose presence lease has not started yet.
            sqlx::query(
                "SELECT pg_notify('flow_watch', tenant_id::text || ':' || flow_id::text)
                 FROM (SELECT DISTINCT tenant_id, flow_id FROM flow_presence
                       WHERE tenant_id=$1 AND expires_at > now()) viewers",
            )
            .bind(tenant)
            .execute(&mut *tx)
            .await?;
        }
        audit(
            &mut *tx,
            tenant,
            Some(actor),
            "tenant.profile_update",
            Some(tenant),
            &Value::Null,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

#[derive(sqlx::FromRow)]
pub struct TenantLogo {
    pub data: Vec<u8>,
    pub mime_type: String,
    pub version: String,
}

pub async fn tenant_logo(pool: &PgPool, tenant: Uuid, actor: Uuid) -> Result<Option<TenantLogo>> {
    Ok(sqlx::query_as(
        "SELECT data, mime_type, left(encode(sha256, 'hex'), 16) AS version
         FROM tenant_logos WHERE tenant_id = $1 AND
         (EXISTS (SELECT 1 FROM users WHERE id = $2 AND super_admin)
          OR EXISTS (SELECT 1 FROM memberships WHERE tenant_id = $1 AND user_id = $2))",
    )
    .bind(tenant)
    .bind(actor)
    .fetch_optional(pool)
    .await?)
}

pub async fn set_tenant_logo(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    logo: Option<&Logo>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    if !matches!(
        lock_roles(&mut tx, tenant, actor).await?.as_deref(),
        Some("owner" | "admin")
    ) {
        return Ok(false);
    }
    let changed = if let Some(logo) = logo {
        sqlx::query(
            "INSERT INTO tenant_logos (tenant_id, mime_type, data, sha256) VALUES ($1,$2,$3,$4)
             ON CONFLICT (tenant_id) DO UPDATE SET mime_type = EXCLUDED.mime_type,
             data = EXCLUDED.data, sha256 = EXCLUDED.sha256, updated_at = now()
             WHERE tenant_logos.sha256 <> EXCLUDED.sha256",
        )
        .bind(tenant)
        .bind(&logo.mime_type)
        .bind(&logo.data)
        .bind(Sha256::digest(&logo.data).to_vec())
        .execute(&mut *tx)
        .await?
    } else {
        sqlx::query("DELETE FROM tenant_logos WHERE tenant_id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await?
    };
    if changed.rows_affected() > 0 {
        sqlx::query("UPDATE tenants SET updated_at = now() WHERE id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await?;
        audit(
            &mut *tx,
            tenant,
            Some(actor),
            "tenant.logo_update",
            Some(tenant),
            &Value::Null,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_bounds_profile_fields() {
        let tags = [" Sales   US ".into(), "sales us".into()];
        let p = Profile::validate(
            &"中".repeat(120),
            " a\r\nb ",
            &tags,
            Some(Some("emoji:👩‍💻".into())),
        )
        .unwrap();
        assert_eq!(p.tags, ["sales us"]);
        assert_eq!(p.description, "a\nb");
        assert!(Profile::validate(" ", "", &[], None).is_err());
        assert!(Profile::validate("a", &"x".repeat(501), &[], None).is_err());
        assert!(Profile::validate("a", "", &[], Some(Some("invalid-icon".into()))).is_err());
        for tag in ["".into(), "a".repeat(33), "foo!".into()] {
            assert!(Profile::validate("a", "", &[tag], None).is_err());
        }
        assert!(
            Profile::validate(
                "a",
                "",
                &(0..9).map(|i| i.to_string()).collect::<Vec<_>>(),
                None
            )
            .is_err()
        );
    }
}
