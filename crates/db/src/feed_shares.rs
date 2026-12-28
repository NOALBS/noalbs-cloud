use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    error::Result,
    feeds::Feed,
    stream_servers::{self, LinkOutcome},
};

pub const ACTIVE_SHARE_LIMIT: i64 = 25;

#[derive(sqlx::FromRow)]
pub struct Share {
    pub id: Uuid,
    pub label: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub max_uses: Option<i32>,
    pub uses: i32,
    pub created_at: DateTime<Utc>,
}

pub async fn list(pool: &PgPool, workspace: Uuid, feed: Uuid) -> Result<Vec<Share>> {
    Ok(sqlx::query_as(
        "SELECT s.* FROM feed_shares s JOIN feeds f ON f.id = s.feed_id
         WHERE f.workspace_id = $1 AND f.id = $2 ORDER BY s.created_at DESC, s.id",
    )
    .bind(workspace)
    .bind(feed)
    .fetch_all(pool)
    .await?)
}

/// A workspace that has a shared feed now, for the person who shared it.
#[derive(sqlx::FromRow)]
pub struct Acceptance {
    pub share_id: Uuid,
    pub workspace: String,
    /// Who accepted it there. `None` if that wasn't recorded or their account
    /// is gone.
    pub accepted_by: Option<String>,
    pub accepted_at: Option<DateTime<Utc>>,
}

/// Who has the feed through its shares, oldest first.
pub async fn acceptances(pool: &PgPool, workspace: Uuid, feed: Uuid) -> Result<Vec<Acceptance>> {
    Ok(sqlx::query_as(
        "SELECT r.share_id, w.name AS workspace, r.accepted_at,
                (SELECT provider_username FROM oauth2_connections
                 WHERE user_id = r.accepted_by ORDER BY updated_at DESC LIMIT 1) AS accepted_by
         FROM received_feeds r
         JOIN feeds f ON f.id = r.feed_id
         JOIN workspaces w ON w.id = r.workspace_id
         WHERE f.workspace_id = $1 AND f.id = $2
         ORDER BY r.accepted_at NULLS FIRST, w.name, w.id",
    )
    .bind(workspace)
    .bind(feed)
    .fetch_all(pool)
    .await?)
}

pub enum CreateShare {
    Created(Share),
    FeedNotFound,
    LimitReached,
}

pub async fn create(
    pool: &PgPool,
    workspace: Uuid,
    feed: Uuid,
    code_hash: &[u8],
    label: Option<&str>,
    expires_at: Option<DateTime<Utc>>,
    max_uses: Option<i32>,
) -> Result<CreateShare> {
    let mut tx = pool.begin().await?;
    let owned = sqlx::query("SELECT id FROM feeds WHERE workspace_id = $1 AND id = $2 FOR UPDATE")
        .bind(workspace)
        .bind(feed)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
    if !owned {
        return Ok(CreateShare::FeedNotFound);
    }
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM feed_shares WHERE feed_id = $1
           AND (expires_at IS NULL OR expires_at > statement_timestamp())
           AND (max_uses IS NULL OR uses < max_uses)",
    )
    .bind(feed)
    .fetch_one(&mut *tx)
    .await?;
    if active >= ACTIVE_SHARE_LIMIT {
        return Ok(CreateShare::LimitReached);
    }
    let share = sqlx::query_as(
        "INSERT INTO feed_shares (feed_id, code_hash, label, expires_at, max_uses)
         VALUES ($1, $2, $3, $4, $5) RETURNING *",
    )
    .bind(feed)
    .bind(code_hash)
    .bind(label)
    .bind(expires_at)
    .bind(max_uses)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(CreateShare::Created(share))
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct RedeemedFeed {
    pub id: Uuid,
    pub name: String,
}

pub async fn redeem(
    pool: &PgPool,
    workspace: Uuid,
    user: Option<Uuid>,
    code_hash: &[u8],
) -> Result<Option<RedeemedFeed>> {
    Ok(sqlx::query_as(
        "WITH eligible AS (
             SELECT s.id, s.feed_id FROM feed_shares s JOIN feeds f ON f.id = s.feed_id
             WHERE s.code_hash = $2 AND f.workspace_id <> $1
                AND (s.expires_at IS NULL OR s.expires_at > now())
                AND (s.max_uses IS NULL OR s.uses < s.max_uses)
             FOR UPDATE OF s
         ), accepted AS (
             INSERT INTO received_feeds
                (workspace_id, share_id, feed_id, add_when_linked, accepted_by, accepted_at)
             SELECT $1, id, feed_id, true, $3, now() FROM eligible ON CONFLICT DO NOTHING
             RETURNING share_id, feed_id
         )
         UPDATE feed_shares s SET uses = uses + 1
         FROM accepted JOIN feeds f ON f.id = accepted.feed_id
         WHERE s.id = accepted.share_id
         RETURNING f.id, f.name",
    )
    .bind(workspace)
    .bind(code_hash)
    .bind(user)
    .fetch_optional(pool)
    .await?)
}

/// What became of an accepted feed on the workspace's switchers.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AddedServers {
    /// Switcher and its new stream server.
    pub servers: Vec<(Uuid, Uuid)>,
    /// A switcher had no room left in its plan.
    pub limit_reached: bool,
}

/// Puts a newly accepted feed at the end of every switcher's servers, once. If
/// its owner hasn't linked a stream server, that waits until they do
/// ([`add_waiting`]).
pub async fn add_to_switchers(pool: &PgPool, workspace: Uuid, feed: Uuid) -> Result<AddedServers> {
    let switchers: Vec<Uuid> = sqlx::query_scalar(
        "SELECT sw.id FROM switchers sw JOIN received_feeds r ON r.workspace_id = sw.workspace_id
         WHERE r.workspace_id = $1 AND r.feed_id = $2 AND r.add_when_linked
         ORDER BY sw.created_at, sw.id",
    )
    .bind(workspace)
    .bind(feed)
    .fetch_all(pool)
    .await?;
    let mut added = AddedServers::default();
    for switcher in switchers {
        match stream_servers::link_received(pool, switcher, workspace, feed, None).await? {
            LinkOutcome::Created(server) => added.servers.push((switcher, server.id)),
            LinkOutcome::LimitReached => added.limit_reached = true,
            LinkOutcome::AlreadyLinked => {}
            LinkOutcome::Unavailable => return Ok(added),
        }
    }
    sqlx::query(
        "UPDATE received_feeds r SET add_when_linked = false FROM feeds f
         WHERE r.workspace_id = $1 AND r.feed_id = $2 AND f.id = r.feed_id
           AND f.stream_server_id IS NOT NULL",
    )
    .bind(workspace)
    .bind(feed)
    .execute(pool)
    .await?;
    Ok(added)
}

/// For a feed that just got a stream server: adds it where it was accepted before.
pub async fn add_waiting(pool: &PgPool, feed: Uuid) -> Result<()> {
    let workspaces: Vec<Uuid> = sqlx::query_scalar(
        "SELECT workspace_id FROM received_feeds WHERE feed_id = $1 AND add_when_linked",
    )
    .bind(feed)
    .fetch_all(pool)
    .await?;
    for workspace in workspaces {
        add_to_switchers(pool, workspace, feed).await?;
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
pub struct ReceivedFeed {
    #[sqlx(flatten)]
    pub feed: Feed,
    pub shared_by: String,
    pub switching_available: bool,
}

pub async fn received(
    pool: &PgPool,
    workspace: Uuid,
    feed: Option<Uuid>,
) -> Result<Vec<ReceivedFeed>> {
    Ok(sqlx::query_as(
        "SELECT f.id, f.name, f.protocol, f.playback_url, f.encrypted_passphrase,
                f.latency_ms, NULL::uuid AS stream_server_id, NULL::text AS stream_server_name,
                NULL::text AS switcher_name, f.created_at, f.updated_at, w.name AS shared_by,
                f.stream_server_id IS NOT NULL AS switching_available
         FROM received_feeds r
         JOIN feed_shares s ON s.id = r.share_id
         JOIN feeds f ON f.id = r.feed_id JOIN workspaces w ON w.id = f.workspace_id
         WHERE r.workspace_id = $1 AND ($2::uuid IS NULL OR f.id = $2)
           AND (s.expires_at IS NULL OR s.expires_at > now())
         ORDER BY f.name, f.id",
    )
    .bind(workspace)
    .bind(feed)
    .fetch_all(pool)
    .await?)
}

macro_rules! queue_cleanup {
    ($departing:literal) => {
        concat!(
            "WITH departing AS (",
            $departing,
            "), queued AS (
                 INSERT INTO feed_obs_cleanup
                    (switcher_id, feed_id, playback_url, encrypted_passphrase, latency_ms)
                 SELECT sw.id, f.id, f.playback_url, f.encrypted_passphrase, f.latency_ms
                 FROM departing d JOIN feeds f ON f.id = d.feed_id
                 JOIN switchers sw ON sw.workspace_id = d.workspace_id
             ) SELECT count(*) FROM departing"
        )
    };
}

pub async fn leave(pool: &PgPool, workspace: Uuid, feed: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM feeds WHERE id = $1 FOR UPDATE")
        .bind(feed)
        .fetch_optional(&mut *tx)
        .await?;
    let removed: i64 = sqlx::query_scalar(queue_cleanup!(
        "DELETE FROM received_feeds WHERE workspace_id = $1 AND feed_id = $2
         RETURNING workspace_id, feed_id"
    ))
    .bind(workspace)
    .bind(feed)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(removed != 0)
}

pub async fn revoke(pool: &PgPool, workspace: Uuid, feed: Uuid, share: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM feeds WHERE id = $1 AND workspace_id = $2 FOR UPDATE")
        .bind(feed)
        .bind(workspace)
        .fetch_optional(&mut *tx)
        .await?;
    let removed = sqlx::query(
        "SELECT s.id FROM feed_shares s JOIN feeds f ON f.id = s.feed_id
         WHERE f.workspace_id = $1 AND f.id = $2 AND s.id = $3 FOR UPDATE OF s",
    )
    .bind(workspace)
    .bind(feed)
    .bind(share)
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    if removed {
        sqlx::query(queue_cleanup!(
            "DELETE FROM received_feeds WHERE share_id = $1 RETURNING workspace_id, feed_id"
        ))
        .bind(share)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM feed_shares WHERE id = $1")
            .bind(share)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(removed)
}

pub async fn queue_expired(pool: &PgPool) -> Result<()> {
    let mut tx = pool.begin().await?;
    let feeds: Vec<Uuid> = sqlx::query_scalar(
        "SELECT f.id FROM feeds f WHERE EXISTS (
             SELECT 1 FROM feed_shares s JOIN received_feeds r ON r.share_id = s.id
             WHERE s.feed_id = f.id AND s.expires_at <= now()
         ) ORDER BY f.id FOR UPDATE",
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query(queue_cleanup!(
        "DELETE FROM received_feeds r USING feed_shares s
         WHERE r.share_id = s.id AND s.expires_at <= now()
           AND r.feed_id = ANY($1)
         RETURNING r.workspace_id, r.feed_id"
    ))
    .bind(feeds)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn queue_feed_deletion(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    feed: Uuid,
) -> Result<()> {
    sqlx::query("SELECT id FROM feed_shares WHERE feed_id = $1 ORDER BY id FOR UPDATE")
        .bind(feed)
        .fetch_all(&mut **tx)
        .await?;
    sqlx::query(queue_cleanup!(
        "DELETE FROM received_feeds WHERE feed_id = $1 RETURNING workspace_id, feed_id"
    ))
    .bind(feed)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
pub struct Cleanup {
    pub id: Uuid,
    pub switcher_id: Uuid,
    pub playback_url: String,
    pub encrypted_passphrase: Option<String>,
    pub latency_ms: Option<i32>,
    pub is_update: bool,
}

pub(crate) async fn queue_playback_update(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace: Uuid,
    previous: &Feed,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO feed_obs_updates
            (switcher_id, feed_id, playback_url, encrypted_passphrase, latency_ms)
         SELECT sw.id, $2, $3, $4, $5
         FROM switchers sw
         WHERE sw.workspace_id = $1 OR EXISTS (
             SELECT 1 FROM received_feeds r JOIN feed_shares s ON s.id = r.share_id
             WHERE r.workspace_id = sw.workspace_id AND r.feed_id = $2
               AND (s.expires_at IS NULL OR s.expires_at > now())
         )",
    )
    .bind(workspace)
    .bind(previous.id)
    .bind(&previous.playback_url)
    .bind(&previous.encrypted_passphrase)
    .bind(previous.latency_ms)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn playback_update_target(pool: &PgPool, id: Uuid) -> Result<Option<Feed>> {
    Ok(sqlx::query_as(
        "SELECT f.*, NULL::text AS stream_server_name, NULL::text AS switcher_name
         FROM feed_obs_updates c JOIN feeds f ON f.id = c.feed_id
         JOIN switchers sw ON sw.id = c.switcher_id
         WHERE c.id = $1 AND (sw.workspace_id = f.workspace_id OR EXISTS (
             SELECT 1 FROM received_feeds r JOIN feed_shares s ON s.id = r.share_id
             WHERE r.workspace_id = sw.workspace_id AND r.feed_id = f.id
               AND (s.expires_at IS NULL OR s.expires_at > now())
         ))",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn pending_playback_removals(pool: &PgPool, switcher: Uuid) -> Result<Vec<Cleanup>> {
    Ok(sqlx::query_as(
        "SELECT c.*, false AS is_update FROM feed_obs_cleanup c JOIN switchers sw ON sw.id = c.switcher_id
         WHERE c.switcher_id = $1
           AND c.created_at > now() - interval '30 days'
           AND NOT EXISTS (
              SELECT 1 FROM received_feeds r JOIN feed_shares s ON s.id = r.share_id
              WHERE r.workspace_id = sw.workspace_id AND r.feed_id = c.feed_id
                AND (s.expires_at IS NULL OR s.expires_at > now())
           )",
    )
    .bind(switcher)
    .fetch_all(pool)
    .await?)
}

pub async fn due_cleanup(pool: &PgPool) -> Result<Vec<Cleanup>> {
    claim_cleanup(pool, None).await
}

pub async fn reconnect_cleanup(pool: &PgPool, switcher: Uuid) -> Result<Vec<Cleanup>> {
    sqlx::query(
        "WITH removals AS (
             UPDATE feed_obs_cleanup SET next_attempt_at = now()
             WHERE switcher_id = $1 AND next_attempt_at > now()
               AND created_at > now() - interval '30 days'
         )
         UPDATE feed_obs_updates SET next_attempt_at = now()
         WHERE switcher_id = $1 AND next_attempt_at > now()
           AND created_at > now() - interval '30 days'",
    )
    .bind(switcher)
    .execute(pool)
    .await?;
    claim_cleanup(pool, Some(switcher)).await
}

async fn claim_cleanup(pool: &PgPool, switcher: Option<Uuid>) -> Result<Vec<Cleanup>> {
    Ok(sqlx::query_as(
        "WITH due_removals AS (
             SELECT id, next_attempt_at, false AS is_update FROM feed_obs_cleanup
             WHERE next_attempt_at <= now() AND created_at > now() - interval '30 days'
               AND ($1::uuid IS NULL OR switcher_id = $1)
             ORDER BY next_attempt_at, id LIMIT 50 FOR UPDATE SKIP LOCKED
         ), due_updates AS (
             SELECT id, next_attempt_at, true AS is_update FROM feed_obs_updates
             WHERE next_attempt_at <= now() AND created_at > now() - interval '30 days'
               AND ($1::uuid IS NULL OR switcher_id = $1)
             ORDER BY next_attempt_at, id LIMIT 50 FOR UPDATE SKIP LOCKED
         ), due AS MATERIALIZED (
             SELECT * FROM due_removals
             UNION ALL
             SELECT * FROM due_updates
             ORDER BY next_attempt_at, id LIMIT 50
         ), removals AS (
             UPDATE feed_obs_cleanup c SET next_attempt_at = now() + interval '2 minutes'
             FROM due WHERE NOT due.is_update AND c.id = due.id RETURNING c.*, false AS is_update
         ), updates AS (
             UPDATE feed_obs_updates c SET next_attempt_at = now() + interval '2 minutes'
             FROM due WHERE due.is_update AND c.id = due.id RETURNING c.*, true AS is_update
         )
         SELECT * FROM removals UNION ALL SELECT * FROM updates",
    )
    .bind(switcher)
    .fetch_all(pool)
    .await?)
}

pub async fn retry_cleanup(pool: &PgPool, ids: &[Uuid]) -> Result<()> {
    sqlx::query(
        "WITH removals AS (
             UPDATE feed_obs_cleanup
             SET next_attempt_at = now() + LEAST(interval '2 minutes' * (1 << LEAST(attempts, 5)),
                                                 interval '1 hour'),
                 attempts = attempts + 1
             WHERE id = ANY($1)
         )
         UPDATE feed_obs_updates
         SET next_attempt_at = now() + LEAST(interval '2 minutes' * (1 << LEAST(attempts, 5)),
                                             interval '1 hour'),
             attempts = attempts + 1
         WHERE id = ANY($1)",
    )
    .bind(ids)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn expire_cleanup(pool: &PgPool) -> Result<u64> {
    let expired: i64 = sqlx::query_scalar(
        "WITH removals AS (
             DELETE FROM feed_obs_cleanup WHERE created_at <= now() - interval '30 days' RETURNING 1
         ), updates AS (
             DELETE FROM feed_obs_updates WHERE created_at <= now() - interval '30 days' RETURNING 1
         )
         SELECT (SELECT count(*) FROM removals) + (SELECT count(*) FROM updates)",
    )
    .fetch_one(pool)
    .await?;
    Ok(expired as u64)
}

pub async fn cleanup_needed(pool: &PgPool, id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS (
             SELECT 1 FROM feed_obs_cleanup c JOIN switchers sw ON sw.id = c.switcher_id
             JOIN received_feeds r ON r.workspace_id = sw.workspace_id AND r.feed_id = c.feed_id
             JOIN feed_shares s ON s.id = r.share_id
             WHERE c.id = $1 AND (s.expires_at IS NULL OR s.expires_at > now())
         )",
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

pub async fn finish_cleanup(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM feed_obs_cleanup WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn finish_playback_update(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM feed_obs_updates WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}
