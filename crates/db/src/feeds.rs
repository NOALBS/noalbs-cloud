use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::Result;

macro_rules! select_linked_feeds {
    ($rows:literal $(, $tail:literal)?) => {
        concat!(
            "WITH feed_rows AS (", $rows, ")
             SELECT feed_rows.*, server.name AS stream_server_name, switcher.name AS switcher_name
             FROM feed_rows
             LEFT JOIN (stream_servers AS server JOIN switchers AS switcher ON switcher.id = server.switcher_id)
                 ON server.id = feed_rows.stream_server_id AND switcher.workspace_id = feed_rows.workspace_id"
            $(, $tail)?
        )
    };
}

#[derive(sqlx::FromRow)]
pub struct Feed {
    pub id: Uuid,
    pub name: String,
    pub protocol: String,
    pub playback_url: String,
    pub encrypted_passphrase: Option<String>,
    pub latency_ms: Option<i32>,
    pub stream_server_id: Option<Uuid>,
    pub stream_server_name: Option<String>,
    pub switcher_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub struct Settings<'a> {
    pub name: &'a str,
    pub protocol: &'a str,
    pub playback_url: &'a str,
    pub encrypted_passphrase: Option<&'a str>,
    pub clear_passphrase: bool,
    pub latency_ms: Option<i32>,
    pub stream_server_id: Option<Uuid>,
}

pub async fn list(pool: &PgPool, workspace: Uuid) -> Result<Vec<Feed>> {
    Ok(sqlx::query_as(select_linked_feeds!(
        "SELECT * FROM feeds WHERE workspace_id = $1",
        " ORDER BY feed_rows.name, feed_rows.id"
    ))
    .bind(workspace)
    .fetch_all(pool)
    .await?)
}

pub async fn get(pool: &PgPool, workspace: Uuid, id: Uuid) -> Result<Option<Feed>> {
    Ok(sqlx::query_as(select_linked_feeds!(
        "SELECT * FROM feeds WHERE workspace_id = $1 AND id = $2"
    ))
    .bind(workspace)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn stream_server(
    pool: &PgPool,
    workspace: Uuid,
    id: Uuid,
) -> Result<Option<crate::stream_servers::StreamServer>> {
    Ok(sqlx::query_as(
        "SELECT stream_servers.* FROM stream_servers JOIN switchers ON switchers.id = switcher_id
         WHERE switchers.workspace_id = $1 AND stream_servers.id = $2
           AND stream_servers.shared_from_feed_id IS NULL",
    )
    .bind(workspace)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn create(pool: &PgPool, workspace: Uuid, s: Settings<'_>) -> Result<Option<Feed>> {
    Ok(sqlx::query_as(select_linked_feeds!(
        "INSERT INTO feeds (workspace_id, name, protocol, playback_url, encrypted_passphrase,
                            latency_ms, stream_server_id)
         SELECT $1, $2, $3, $4, $5, $6, $7 WHERE $7 IS NULL OR EXISTS (
             SELECT 1 FROM stream_servers JOIN switchers ON switchers.id = switcher_id
             WHERE switchers.workspace_id = $1 AND stream_servers.id = $7
               AND stream_servers.shared_from_feed_id IS NULL
         ) RETURNING *"
    ))
    .bind(workspace)
    .bind(s.name)
    .bind(s.protocol)
    .bind(s.playback_url)
    .bind(s.encrypted_passphrase)
    .bind(s.latency_ms)
    .bind(s.stream_server_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn update(
    pool: &PgPool,
    workspace: Uuid,
    id: Uuid,
    s: Settings<'_>,
) -> Result<Option<Feed>> {
    let mut tx = pool.begin().await?;
    let previous: Option<Feed> = sqlx::query_as(select_linked_feeds!(
        "SELECT * FROM feeds WHERE workspace_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(workspace)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(previous) = previous else {
        return Ok(None);
    };
    let saved: Option<Feed> = sqlx::query_as(select_linked_feeds!(
        "UPDATE feeds SET name = $3, protocol = $4, playback_url = $5,
            encrypted_passphrase = CASE WHEN $6 THEN NULL
                                   ELSE COALESCE($7, encrypted_passphrase) END,
            latency_ms = $8, stream_server_id = $9
         WHERE workspace_id = $1 AND id = $2 AND ($9 IS NULL OR EXISTS (
             SELECT 1 FROM stream_servers JOIN switchers ON switchers.id = switcher_id
             WHERE switchers.workspace_id = $1 AND stream_servers.id = $9
               AND stream_servers.shared_from_feed_id IS NULL
         )) RETURNING *"
    ))
    .bind(workspace)
    .bind(id)
    .bind(s.name)
    .bind(s.protocol)
    .bind(s.playback_url)
    .bind(s.clear_passphrase)
    .bind(s.encrypted_passphrase)
    .bind(s.latency_ms)
    .bind(s.stream_server_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(saved) = &saved
        && (saved.playback_url != previous.playback_url
            || saved.encrypted_passphrase != previous.encrypted_passphrase
            || saved.latency_ms != previous.latency_ms)
    {
        crate::feed_shares::queue_playback_update(&mut tx, workspace, &previous).await?;
    }
    tx.commit().await?;
    Ok(saved)
}

pub async fn delete(pool: &PgPool, workspace: Uuid, id: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let owned = sqlx::query("SELECT id FROM feeds WHERE workspace_id = $1 AND id = $2 FOR UPDATE")
        .bind(workspace)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
    if owned {
        crate::feed_shares::queue_feed_deletion(&mut tx, id).await?;
        sqlx::query("DELETE FROM feeds WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(owned)
}
