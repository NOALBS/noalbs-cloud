use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    chat::{ChatPlatform, Grant, GrantStatus},
    error::Result,
};

#[derive(sqlx::FromRow)]
pub struct Destination {
    pub id: Uuid,
    pub platform: ChatPlatform,
    pub platform_id: String,
    pub display_name: String,
    pub grant_id: Option<Uuid>,
    pub grant_status: Option<GrantStatus>,
}

pub async fn destinations(pool: &PgPool, switcher_id: Uuid) -> Result<Vec<Destination>> {
    Ok(sqlx::query_as(
        "SELECT c.id, c.platform, c.platform_channel_id AS platform_id, c.display_name,
                g.id AS grant_id, g.status AS grant_status
         FROM switcher_chat_channels l JOIN chat_channels c ON c.id = l.chat_channel_id
         LEFT JOIN stream_info_grants g USING (switcher_id, chat_channel_id)
         WHERE l.switcher_id = $1 ORDER BY c.platform, c.display_name, c.id",
    )
    .bind(switcher_id)
    .fetch_all(pool)
    .await?)
}

pub async fn enable(
    pool: &PgPool,
    switcher_id: Uuid,
    channel_id: Uuid,
    platform: ChatPlatform,
    platform_id: &str,
    grant: Grant<'_>,
    user_id: Uuid,
) -> Result<bool> {
    Ok(sqlx::query(
        "INSERT INTO stream_info_grants
             (switcher_id, chat_channel_id, platform, access_token, refresh_token,
              expires_at, scopes, authorized_by)
         SELECT l.switcher_id, c.id, c.platform, $5, $6, $7, $8, $9
         FROM switcher_chat_channels l JOIN chat_channels c ON c.id = l.chat_channel_id
         WHERE l.switcher_id = $1 AND c.id = $2 AND c.platform = $3 AND c.platform_channel_id = $4
         ON CONFLICT (switcher_id, chat_channel_id) DO UPDATE
         SET access_token = EXCLUDED.access_token, refresh_token = EXCLUDED.refresh_token,
             expires_at = EXCLUDED.expires_at, scopes = EXCLUDED.scopes,
             authorized_by = EXCLUDED.authorized_by, status = 'active'",
    )
    .bind(switcher_id)
    .bind(channel_id)
    .bind(platform)
    .bind(platform_id)
    .bind(grant.access_token)
    .bind(grant.refresh_token)
    .bind(grant.expires_at)
    .bind(grant.scopes)
    .bind(user_id)
    .execute(pool)
    .await?
    .rows_affected()
        != 0)
}

pub async fn enabled_twitch_grants(pool: &PgPool) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM stream_info_grants WHERE platform = 'TWITCH' AND status = 'active'",
    )
    .fetch_all(pool)
    .await?)
}

pub async fn grants_expiring(
    pool: &PgPool,
    before: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM stream_info_grants WHERE platform IN ('KICK', 'YOUTUBE')
         AND status = 'active' AND refresh_token IS NOT NULL AND expires_at < $1",
    )
    .bind(before)
    .fetch_all(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct Preset {
    pub id: Uuid,
    pub name: String,
    pub fields: serde_json::Value,
}

pub async fn presets(pool: &PgPool, switcher_id: Uuid) -> Result<Vec<Preset>> {
    Ok(sqlx::query_as(
        "SELECT id, name, fields FROM stream_info_presets WHERE switcher_id = $1 ORDER BY name, id",
    )
    .bind(switcher_id)
    .fetch_all(pool)
    .await?)
}

pub async fn save_preset(
    pool: &PgPool,
    switcher_id: Uuid,
    id: Option<Uuid>,
    name: &str,
    fields: serde_json::Value,
) -> Result<Option<Preset>> {
    if let Some(id) = id {
        Ok(sqlx::query_as(
            "UPDATE stream_info_presets SET name = $3, fields = $4 WHERE switcher_id = $1 AND id = $2
             RETURNING id, name, fields",
        ).bind(switcher_id).bind(id).bind(name).bind(fields).fetch_optional(pool).await?)
    } else {
        Ok(Some(
            sqlx::query_as(
                "INSERT INTO stream_info_presets (switcher_id, name, fields) VALUES ($1, $2, $3)
             RETURNING id, name, fields",
            )
            .bind(switcher_id)
            .bind(name)
            .bind(fields)
            .fetch_one(pool)
            .await?,
        ))
    }
}

pub async fn delete_preset(pool: &PgPool, switcher_id: Uuid, id: Uuid) -> Result<bool> {
    Ok(
        sqlx::query("DELETE FROM stream_info_presets WHERE switcher_id = $1 AND id = $2")
            .bind(switcher_id)
            .bind(id)
            .execute(pool)
            .await?
            .rows_affected()
            != 0,
    )
}
