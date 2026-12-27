//! OBS sources whose stream NOALBS replaces while a server is in use, and what
//! it puts back. obs-link is the only writer: the API's jobs for changed and
//! ended feeds leave these sources alone (see [`saved_inputs`]).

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
