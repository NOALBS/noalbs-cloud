//! OBS sources whose stream NOALBS replaces while a server is in use, and what
//! it puts back. The API only sets which feed plays where ([`pick`]); what is
//! saved about a source is obs-link's, and the API's jobs for changed and ended
//! feeds leave these sources alone (see [`saved_inputs`]).

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{error::Result, feed_shares, feeds, feeds::Feed};

/// Never use the encrypted fields in an API or export.
#[derive(Clone, PartialEq, sqlx::FromRow)]
pub struct SwappedSource {
    pub id: Uuid,
    pub input_uuid: Uuid,
    pub input_name: String,
    pub original: Option<String>,
    pub original_feed_id: Option<Uuid>,
    pub original_feed_at: Option<DateTime<Utc>>,
    pub written: Option<String>,
    pub playing_feed_id: Option<Uuid>,
    pub held_for_server_id: Option<Uuid>,
    pub problem: Option<String>,
    /// A server's feed is still set to play in it.
    pub wanted: bool,
}

/// A feed that plays in a source while its stream server is in use.
#[derive(Clone, PartialEq, sqlx::FromRow)]
pub struct Link {
    pub source_id: Uuid,
    pub stream_server_id: Uuid,
    pub feed_id: Uuid,
    pub protocol: String,
    pub playback_url: String,
    pub encrypted_passphrase: Option<String>,
    pub latency_ms: Option<i32>,
}

pub struct State<'a> {
    pub input_name: &'a str,
    pub original: Option<&'a str>,
    pub original_feed_id: Option<Uuid>,
    pub original_feed_at: Option<DateTime<Utc>>,
    pub written: Option<&'a str>,
    pub playing_feed_id: Option<Uuid>,
    pub held_for_server_id: Option<Uuid>,
    pub problem: Option<&'a str>,
}

pub async fn list(pool: &PgPool, switcher: Uuid) -> Result<Vec<SwappedSource>> {
    Ok(sqlx::query_as(
        "SELECT id, input_uuid, input_name, original, original_feed_id,
                original_feed_at, written,
                playing_feed_id, held_for_server_id, problem,
                EXISTS (SELECT 1 FROM feed_sources WHERE source_id = swapped_sources.id) AS wanted
         FROM swapped_sources WHERE switcher_id = $1 ORDER BY id",
    )
    .bind(switcher)
    .fetch_all(pool)
    .await?)
}

/// The feeds to play, as long as they may be: an own feed while it's linked to
/// the server, a shared one while the share lasts.
pub async fn links(pool: &PgPool, switcher: Uuid) -> Result<Vec<Link>> {
    Ok(sqlx::query_as(
        "SELECT link.source_id, link.stream_server_id, link.feed_id,
                f.protocol, f.playback_url, f.encrypted_passphrase, f.latency_ms
         FROM swapped_sources source
         JOIN switchers sw ON sw.id = source.switcher_id
         JOIN feed_sources link ON link.source_id = source.id
         JOIN stream_servers server
           ON server.id = link.stream_server_id AND server.switcher_id = sw.id
         JOIN feeds f ON f.id = link.feed_id
         WHERE source.switcher_id = $1 AND server.enabled AND (
             (f.workspace_id = sw.workspace_id AND f.stream_server_id = server.id)
             OR (server.shared_from_feed_id = f.id AND EXISTS (
                 SELECT 1 FROM received_feeds r JOIN feed_shares s ON s.id = r.share_id
                 WHERE r.workspace_id = sw.workspace_id AND r.feed_id = f.id
                   AND (s.expires_at IS NULL OR s.expires_at > statement_timestamp())
             ))
         )
         ORDER BY link.source_id, link.stream_server_id",
    )
    .bind(switcher)
    .fetch_all(pool)
    .await?)
}

/// The feeds of the switcher's workspace: its own, and those shared with it.
pub async fn workspace_feeds(pool: &PgPool, switcher: Uuid) -> Result<(Vec<Feed>, Vec<Feed>)> {
    let workspace: Option<Uuid> =
        sqlx::query_scalar("SELECT workspace_id FROM switchers WHERE id = $1")
            .bind(switcher)
            .fetch_optional(pool)
            .await?;
    let Some(workspace) = workspace else {
        return Ok(Default::default());
    };
    let received = feed_shares::received(pool, workspace, None).await?;
    Ok((
        feeds::list(pool, workspace).await?,
        received.into_iter().map(|received| received.feed).collect(),
    ))
}

pub async fn save(pool: &PgPool, id: Uuid, state: State<'_>) -> Result<()> {
    sqlx::query(
        "UPDATE swapped_sources SET input_name = $2, original = $3,
             -- The feed may be deleted by now.
             original_feed_id = (SELECT id FROM feeds WHERE id = $4),
             written = $5, playing_feed_id = $6, held_for_server_id = $7, problem = $8,
             original_feed_at = $9
         WHERE id = $1",
    )
    .bind(id)
    .bind(state.input_name)
    .bind(state.original)
    .bind(state.original_feed_id)
    .bind(state.written)
    .bind(state.playing_feed_id)
    .bind(state.held_for_server_id)
    .bind(state.problem)
    .bind(state.original_feed_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Forgets a source nothing plays in anymore, once its original is back.
pub async fn forget(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query(
        "DELETE FROM swapped_sources WHERE id = $1 AND written IS NULL
           AND NOT EXISTS (SELECT 1 FROM feed_sources WHERE source_id = $1)",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The inputs obs-link takes care of, by OBS's UUID. One without an original
/// was never touched, so it's still like any other source.
pub async fn saved_inputs(pool: &PgPool, switcher: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT input_uuid FROM swapped_sources WHERE switcher_id = $1 AND original IS NOT NULL",
    )
    .bind(switcher)
    .fetch_all(pool)
    .await?)
}

/// A feed's source as the streamer picked it.
#[derive(sqlx::FromRow)]
pub struct Pick {
    pub stream_server_id: Uuid,
    pub feed_id: Uuid,
    pub input_uuid: Uuid,
    pub input_name: String,
    /// Why it doesn't play there, found while trying.
    pub problem: Option<String>,
}

pub async fn picks(pool: &PgPool, switcher: Uuid) -> Result<Vec<Pick>> {
    Ok(sqlx::query_as(
        "SELECT link.stream_server_id, link.feed_id, source.input_uuid, source.input_name,
                source.problem
         FROM feed_sources link JOIN swapped_sources source ON source.id = link.source_id
         WHERE source.switcher_id = $1 ORDER BY link.stream_server_id, link.feed_id",
    )
    .bind(switcher)
    .fetch_all(pool)
    .await?)
}

#[derive(Debug, PartialEq, Eq)]
pub enum PickOutcome {
    Saved,
    /// The switcher has no such server, or this isn't its feed.
    NotFound,
    /// Another feed of the same server plays there.
    Taken,
}

/// Sets which OBS source (UUID and name) a feed plays in while its server is in
/// use; `None` for none. obs-link puts back and forgets a source that isn't
/// used anymore.
pub async fn pick(
    pool: &PgPool,
    switcher: Uuid,
    server: Uuid,
    feed: Uuid,
    input: Option<(Uuid, &str)>,
) -> Result<PickOutcome> {
    let mut tx = pool.begin().await?;
    let known: Option<Uuid> = sqlx::query_scalar(
        "SELECT server.id FROM stream_servers server
         JOIN switchers sw ON sw.id = server.switcher_id
         JOIN feeds f ON f.id = $3
         WHERE server.id = $2 AND sw.id = $1 AND (
             (f.workspace_id = sw.workspace_id AND f.stream_server_id = server.id)
             OR server.shared_from_feed_id = f.id
         ) FOR UPDATE OF server",
    )
    .bind(switcher)
    .bind(server)
    .bind(feed)
    .fetch_optional(&mut *tx)
    .await?;
    if known.is_none() {
        return Ok(PickOutcome::NotFound);
    }
    sqlx::query("DELETE FROM feed_sources WHERE stream_server_id = $1 AND feed_id = $2")
        .bind(server)
        .bind(feed)
        .execute(&mut *tx)
        .await?;
    if let Some((uuid, name)) = input {
        let source: Uuid = sqlx::query_scalar(
            "INSERT INTO swapped_sources (switcher_id, input_uuid, input_name)
             VALUES ($1, $2, $3)
             ON CONFLICT (switcher_id, input_uuid) DO UPDATE SET input_name = EXCLUDED.input_name
             RETURNING id",
        )
        .bind(switcher)
        .bind(uuid)
        .bind(name)
        .fetch_one(&mut *tx)
        .await?;
        let added = sqlx::query(
            "INSERT INTO feed_sources (stream_server_id, feed_id, source_id)
             VALUES ($1, $2, $3) ON CONFLICT (stream_server_id, source_id) DO NOTHING",
        )
        .bind(server)
        .bind(feed)
        .bind(source)
        .execute(&mut *tx)
        .await?;
        if added.rows_affected() == 0 {
            return Ok(PickOutcome::Taken);
        }
    }
    tx.commit().await?;
    Ok(PickOutcome::Saved)
}
