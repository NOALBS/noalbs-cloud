use chrono::DateTime;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::error::Result;

/// What the API accepts for a name.
const MAX_NAME_CHARS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "stream_server_kind", rename_all = "UPPERCASE")]
pub enum StreamServerKind {
    Nginx,
    Nms,
    Nimble,
    Sls,
    Belabox,
    Mediamtx,
    Xiu,
    Openirl,
    Openrtmp,
    Rist,
    Irlhosting,
    #[sqlx(rename = "IRLHOSTING_WEBSOCKET")]
    IrlhostingWebsocket,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct StreamServer {
    pub id: Uuid,
    pub switcher_id: Uuid,

    pub name: String,
    pub priority: i32,
    pub enabled: bool,
    pub stats_url: String,
    pub details: serde_json::Value,
    pub kind: StreamServerKind,
    pub shared_from_feed_id: Option<Uuid>,

    pub override_scene_live: Option<Uuid>,
    pub override_scene_low: Option<Uuid>,
    pub override_scene_offline: Option<Uuid>,

    pub created_at: DateTime<chrono::Utc>,
    pub updated_at: DateTime<chrono::Utc>,
}

/// Kind-specific settings, kept in the `details` jsonb column. Which fields a kind
/// uses is up to the kind (see the API's validation and obs-link's fetchers):
/// e.g. SLS reads `publisher`, NGINX `application` + `key`, MediaMTX `username` +
/// password. Secrets are stored encrypted with `common::crypto::DataKey`
/// (`encrypt_to_string`) and never returned by the API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    /// Stream ID / publisher name on SRT servers (SLS, IRLHosting); the feed on
    /// IRLHosting WebSocket.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// RTMP application (NGINX, NMS, Nimble, Xiu, IRLHosting).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    /// RTMP stream key (NGINX, NMS, Nimble, Xiu, IRLHosting).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Nimble's SRT listener ID, usually `ip:port`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listener_id: Option<String>,
    /// Basic-auth username (MediaMTX, NMS).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Basic-auth password, encrypted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encrypted_password: Option<String>,
    /// SLS API key (sent as `Authorization`) or IRLHosting WebSocket token (sent
    /// as `?token=`), encrypted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encrypted_api_key: Option<String>,
}

impl Details {
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).expect("details serialize to JSON")
    }
}

impl StreamServer {
    /// The typed `details`; unknown or malformed values read as empty.
    pub fn details(&self) -> Details {
        serde_json::from_value(self.details.clone()).unwrap_or_default()
    }
}

#[tracing::instrument(skip(pool))]
pub async fn create(
    pool: &PgPool,
    switcher_id: Uuid,
    name: &str,
    kind: StreamServerKind,
) -> Result<StreamServer> {
    let stream_server = sqlx::query_as::<_, StreamServer>(
        "
        INSERT INTO stream_servers (
            switcher_id,
            name,
            kind
        )
        VALUES ($1, $2, $3)
        RETURNING *
        ",
    )
    .bind(switcher_id)
    .bind(name)
    .bind(kind)
    .fetch_one(pool)
    .await?;

    Ok(stream_server)
}

pub struct UpdateStreamServer<'a> {
    pub name: Option<&'a str>,
    pub priority: Option<i32>,
    pub enabled: Option<bool>,
    pub stats_url: Option<&'a str>,
    pub details: Option<serde_json::Value>,
    pub override_scene_live: Option<Uuid>,
    pub override_scene_low: Option<Uuid>,
    pub override_scene_offline: Option<Uuid>,
}

/// Leaves out the stats URL and `details` (stream key, publisher, username).
impl std::fmt::Debug for UpdateStreamServer<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted = |set: bool| set.then_some("[redacted]");
        f.debug_struct("UpdateStreamServer")
            .field("name", &self.name)
            .field("priority", &self.priority)
            .field("enabled", &self.enabled)
            .field("stats_url", &redacted(self.stats_url.is_some()))
            .field("details", &redacted(self.details.is_some()))
            .field("override_scene_live", &self.override_scene_live)
            .field("override_scene_low", &self.override_scene_low)
            .field("override_scene_offline", &self.override_scene_offline)
            .finish()
    }
}

#[tracing::instrument(skip(pool, update))]
pub async fn update(
    pool: &PgPool,
    stream_server_id: Uuid,
    update: UpdateStreamServer<'_>,
) -> Result<StreamServer> {
    let UpdateStreamServer {
        name,
        priority,
        enabled,
        stats_url,
        details,
        override_scene_live,
        override_scene_low,
        override_scene_offline,
    } = update;

    let stream_server = sqlx::query_as::<_, StreamServer>(
        "
        UPDATE stream_servers
        SET
            name = COALESCE($2, name),
            priority = COALESCE($3, priority),
            enabled = COALESCE($4, enabled),
            stats_url = COALESCE($5, stats_url),
            details = COALESCE($6, details),
            override_scene_live = COALESCE($7, override_scene_live),
            override_scene_low = COALESCE($8, override_scene_low),
            override_scene_offline = COALESCE($9, override_scene_offline)
        WHERE id = $1
        RETURNING *
        ",
    )
    .bind(stream_server_id)
    .bind(name)
    .bind(priority)
    .bind(enabled)
    .bind(stats_url)
    .bind(details)
    .bind(override_scene_live)
    .bind(override_scene_low)
    .bind(override_scene_offline)
    .fetch_one(pool)
    .await?;

    Ok(stream_server)
}

#[tracing::instrument(skip(pool))]
pub async fn by_switcher_id(pool: &PgPool, switcher_id: Uuid) -> Result<Vec<StreamServer>> {
    let stream_servers = sqlx::query_as::<_, StreamServer>(
        "
        SELECT *
        FROM stream_servers
        WHERE switcher_id = $1
        ORDER BY priority ASC
        ",
    )
    .bind(switcher_id)
    .fetch_all(pool)
    .await?;

    Ok(stream_servers)
}

/// Only for the switching runtime. Never use resolved connection fields in an API or export.
pub async fn for_switching(pool: &PgPool, switcher: Uuid) -> Result<Vec<StreamServer>> {
    Ok(sqlx::query_as(
        "SELECT local.id, local.switcher_id, local.name, local.priority, local.enabled,
                COALESCE(source.stats_url, local.stats_url) AS stats_url,
                COALESCE(source.details, local.details) AS details,
                COALESCE(source.kind, local.kind) AS kind, local.shared_from_feed_id,
                local.override_scene_live, local.override_scene_low, local.override_scene_offline,
                local.created_at, local.updated_at
         FROM stream_servers local
         LEFT JOIN received_feeds r
           ON (r.workspace_id, r.feed_id) = (local.shared_workspace_id, local.shared_from_feed_id)
         LEFT JOIN feed_shares share ON share.id = r.share_id
         LEFT JOIN feeds f ON f.id = r.feed_id
         LEFT JOIN (stream_servers source JOIN switchers owner ON owner.id = source.switcher_id)
           ON source.id = f.stream_server_id AND owner.workspace_id = f.workspace_id
           AND source.shared_from_feed_id IS NULL
         WHERE local.switcher_id = $1 AND local.enabled AND
           (local.shared_from_feed_id IS NULL OR
             (source.id IS NOT NULL AND share.id IS NOT NULL AND
                (share.expires_at IS NULL OR share.expires_at > statement_timestamp())))
         ORDER BY local.priority, local.id",
    )
    .bind(switcher)
    .fetch_all(pool)
    .await?)
}

/// Adds a stream server at the end of the switcher's priority order if its
/// workspace's plan has room for another one on it, returning `None` when it
/// doesn't. The switcher row is locked so concurrent adds can't exceed the limit.
#[tracing::instrument(skip(pool, stats_url, details))]
pub async fn create_within_plan(
    pool: &PgPool,
    switcher_id: Uuid,
    name: &str,
    kind: StreamServerKind,
    stats_url: &str,
    details: &Details,
) -> Result<Option<StreamServer>> {
    let mut tx = pool.begin().await?;

    if !has_room(&mut tx, switcher_id).await? {
        return Ok(None);
    }

    let stream_server = create_last(&mut *tx, switcher_id, name, kind, stats_url, details).await?;
    tx.commit().await?;

    Ok(Some(stream_server))
}

async fn has_room(tx: &mut PgConnection, switcher_id: Uuid) -> Result<bool> {
    sqlx::query("SELECT id FROM switchers WHERE id = $1 FOR UPDATE")
        .bind(switcher_id)
        .fetch_one(&mut *tx)
        .await?;
    let (max, count) = sqlx::query_as::<_, (i32, i64)>(
        "
        SELECT plans.max_stream_servers,
               (SELECT count(*) FROM stream_servers WHERE stream_servers.switcher_id = switchers.id)
        FROM switchers
        JOIN workspaces ON workspaces.id = switchers.workspace_id
        JOIN workspace_plans plans ON plans.workspace_id = workspaces.id
        WHERE switchers.id = $1
        ",
    )
    .bind(switcher_id)
    .fetch_one(&mut *tx)
    .await?;
    Ok(count < i64::from(max))
}

pub enum LinkOutcome {
    Created(StreamServer),
    Unavailable,
    AlreadyLinked,
    LimitReached,
}

/// Without a `name` it gets the feed's, or a variation the switcher doesn't have yet.
pub async fn link_received(
    pool: &PgPool,
    switcher: Uuid,
    workspace: Uuid,
    feed: Uuid,
    name: Option<&str>,
) -> Result<LinkOutcome> {
    let mut tx = pool.begin().await?;
    let has_room = has_room(&mut tx, switcher).await?;
    let source: Option<(StreamServerKind, String, String)> = sqlx::query_as(
        "SELECT source.kind, f.name, sharer.name FROM received_feeds r
         JOIN feeds f ON f.id = r.feed_id
         JOIN feed_shares share ON share.id = r.share_id
         JOIN stream_servers source ON source.id = f.stream_server_id
         JOIN switchers owner ON owner.id = source.switcher_id AND owner.workspace_id = f.workspace_id
         JOIN workspaces sharer ON sharer.id = f.workspace_id
         JOIN switchers recipient ON recipient.id = $1 AND recipient.workspace_id = r.workspace_id
         WHERE r.workspace_id = $2 AND r.feed_id = $3 AND source.shared_from_feed_id IS NULL
           AND (share.expires_at IS NULL OR share.expires_at > statement_timestamp())
         FOR SHARE OF f FOR KEY SHARE OF r",
    )
    .bind(switcher)
    .bind(workspace)
    .bind(feed)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((kind, feed_name, shared_by)) = source else {
        return Ok(LinkOutcome::Unavailable);
    };

    if sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM stream_servers WHERE switcher_id = $1 AND shared_from_feed_id = $2)")
        .bind(switcher)
        .bind(feed)
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(LinkOutcome::AlreadyLinked);
    }
    if !has_room {
        return Ok(LinkOutcome::LimitReached);
    }
    let name = match name {
        Some(name) => name.to_owned(),
        None => {
            let taken: Vec<String> =
                sqlx::query_scalar("SELECT name FROM stream_servers WHERE switcher_id = $1")
                    .bind(switcher)
                    .fetch_all(&mut *tx)
                    .await?;
            free_name(&feed_name, &shared_by, &taken)
        }
    };

    let server = sqlx::query_as(
        "INSERT INTO stream_servers (switcher_id, shared_workspace_id, shared_from_feed_id, name, kind, priority)
         VALUES ($1, $2, $3, $4, $5,
             (SELECT COALESCE(MAX(priority) + 1, 0) FROM stream_servers WHERE switcher_id = $1))
         RETURNING *",
    )
    .bind(switcher)
    .bind(workspace)
    .bind(feed)
    .bind(name)
    .bind(kind)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(LinkOutcome::Created(server))
}

/// `name`, with whose it is or a number if the switcher has one called that.
fn free_name(name: &str, shared_by: &str, taken: &[String]) -> String {
    let with = |suffix: &str| {
        let room = MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
        let name: String = name.chars().take(room).collect();
        format!("{}{suffix}", name.trim_end())
    };
    let owner: String = shared_by.chars().take(30).collect();
    [String::new(), format!(" ({})", owner.trim_end())]
        .into_iter()
        .chain((2..).map(|number| format!(" {number}")))
        .map(|suffix| with(&suffix))
        .find(|name| !taken.contains(name))
        .expect("there's always another number")
}

pub async fn linked_switchers(
    pool: &PgPool,
    feed: Option<Uuid>,
    source: Option<Uuid>,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT link.switcher_id FROM stream_servers link
         JOIN feeds f ON f.id = link.shared_from_feed_id
         WHERE f.id = $1 OR f.stream_server_id = $2",
    )
    .bind(feed)
    .bind(source)
    .fetch_all(pool)
    .await?)
}

/// Adds a stream server at the end of the switcher's priority order.
#[tracing::instrument(skip(executor, stats_url, details))]
pub async fn create_last<'a>(
    executor: impl sqlx::PgExecutor<'a>,
    switcher_id: Uuid,
    name: &str,
    kind: StreamServerKind,
    stats_url: &str,
    details: &Details,
) -> Result<StreamServer> {
    let stream_server = sqlx::query_as::<_, StreamServer>(
        "
        INSERT INTO stream_servers (switcher_id, name, kind, stats_url, details, priority)
        VALUES (
            $1, $2, $3, $4, $5,
            (SELECT COALESCE(MAX(priority) + 1, 0) FROM stream_servers WHERE switcher_id = $1)
        )
        RETURNING *
        ",
    )
    .bind(switcher_id)
    .bind(name)
    .bind(kind)
    .bind(stats_url)
    .bind(details.to_value())
    .fetch_one(executor)
    .await?;

    Ok(stream_server)
}

/// Returns the stream server only when it belongs to `switcher_id`.
#[tracing::instrument(skip(pool))]
pub async fn get_in_switcher(
    pool: &PgPool,
    switcher_id: Uuid,
    stream_server_id: Uuid,
) -> Result<Option<StreamServer>> {
    let stream_server = sqlx::query_as::<_, StreamServer>(
        "SELECT * FROM stream_servers WHERE id = $1 AND switcher_id = $2",
    )
    .bind(stream_server_id)
    .bind(switcher_id)
    .fetch_optional(pool)
    .await?;

    Ok(stream_server)
}

/// Replaces the per-server scene overrides; `None` uses the switcher's scene.
#[tracing::instrument(skip(pool))]
pub async fn set_overrides(
    pool: &PgPool,
    stream_server_id: Uuid,
    live: Option<Uuid>,
    low: Option<Uuid>,
    offline: Option<Uuid>,
) -> Result<StreamServer> {
    let stream_server = sqlx::query_as::<_, StreamServer>(
        "
        UPDATE stream_servers
        SET override_scene_live = $2, override_scene_low = $3, override_scene_offline = $4
        WHERE id = $1
        RETURNING *
        ",
    )
    .bind(stream_server_id)
    .bind(live)
    .bind(low)
    .bind(offline)
    .fetch_one(pool)
    .await?;

    Ok(stream_server)
}

/// Deletes the server and the server combinations (scene rules) it is in, so
/// e.g. "S1 + S3" doesn't quietly become a rule for S1 alone.
#[tracing::instrument(skip(pool))]
pub async fn delete(pool: &PgPool, switcher_id: Uuid, stream_server_id: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;

    // Like a rule save, so a save can't add this server to a rule between
    // the two deletes (the cascade would then leave the rule without it).
    if !crate::scene_rules::lock_switcher(&mut tx, switcher_id).await? {
        return Ok(false);
    }
    sqlx::query(
        "
        DELETE FROM scene_rules
        WHERE switcher_id = $2 AND id IN (
            SELECT scene_rule_id FROM scene_rule_servers WHERE stream_server_id = $1
        )
        ",
    )
    .bind(stream_server_id)
    .bind(switcher_id)
    .execute(&mut *tx)
    .await?;
    let result = sqlx::query("DELETE FROM stream_servers WHERE id = $1 AND switcher_id = $2")
        .bind(stream_server_id)
        .bind(switcher_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(result.rows_affected() > 0)
}

/// Sets the priority order: `ids[0]` is tried first. Returns `false`, changing
/// nothing, unless `ids` is exactly the switcher's stream servers.
#[tracing::instrument(skip(pool))]
pub async fn reorder(pool: &PgPool, switcher_id: Uuid, ids: &[Uuid]) -> Result<bool> {
    let mut tx = pool.begin().await?;

    let mut current = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM stream_servers WHERE switcher_id = $1 FOR UPDATE",
    )
    .bind(switcher_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut requested = ids.to_vec();
    current.sort();
    requested.sort();
    requested.dedup();
    if current != requested || requested.len() != ids.len() {
        return Ok(false);
    }

    sqlx::query(
        "
        UPDATE stream_servers
        SET priority = ordered.position - 1
        FROM unnest($2::uuid[]) WITH ORDINALITY AS ordered(id, position)
        WHERE stream_servers.id = ordered.id AND stream_servers.switcher_id = $1
        ",
    )
    .bind(switcher_id)
    .bind(ids)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(true)
}
