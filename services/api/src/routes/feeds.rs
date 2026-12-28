use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use async_nats::jetstream::kv::{Operation, Watch};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, header},
};
use chrono::{DateTime, Utc};
use common::crypto::DataKey;
use db::{
    feed_shares, feeds,
    stream_servers::StreamServerKind,
    swapped_sources::{self, PickOutcome},
};
use futures_util::{StreamExt, stream};
use obs_actions::{
    inputs::{
        EditableKind, PlaybackChanges, PlaybackInput, SourceSettings, check_stream,
        playback_match_key,
    },
    playback::{VlcUnsupported, feed_url},
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::ApiState,
    permissions::{
        SwitcherAuthorized, SwitcherControl, SwitcherManage, SwitcherView, WorkspaceAuthorized,
    },
    routes::{ApiError, ApiResult, feed::control_error},
    validate,
};

const MAX_SRT_LATENCY_MS: i32 = u16::MAX as i32;

pub fn router() -> OpenApiRouter<ApiState> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(update, delete))
        .routes(routes!(adopt))
        .routes(routes!(import_from_obs))
        .routes(routes!(add_to_scene))
        .routes(routes!(list_feed_sources, set_feed_source))
        .routes(routes!(list_playback_sources))
        .routes(routes!(list_shares, create_share))
        .routes(routes!(revoke_share))
        .routes(routes!(redeem_share))
        .routes(routes!(leave_share))
}

#[derive(Serialize, ToSchema)]
struct FeedDto {
    id: Uuid,
    name: String,
    protocol: String,
    playback_url: Option<String>,
    has_passphrase: bool,
    latency_ms: Option<i32>,
    stream_server_id: Option<Uuid>,
    stream_server_name: Option<String>,
    switcher_name: Option<String>,
    shared_by: Option<String>,
    switching_available: bool,
    looks_like_publish_url: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl FeedDto {
    fn new(feed: feeds::Feed, show_url: bool) -> Self {
        let warn = show_url && save_url(&feed.playback_url).is_ok_and(|url| publish_url(&url));
        Self {
            id: feed.id,
            name: feed.name,
            protocol: feed.protocol,
            playback_url: show_url.then_some(feed.playback_url),
            has_passphrase: feed.encrypted_passphrase.is_some(),
            latency_ms: feed.latency_ms,
            stream_server_id: feed.stream_server_id,
            stream_server_name: feed.stream_server_name,
            switcher_name: feed.switcher_name,
            shared_by: None,
            switching_available: false,
            looks_like_publish_url: warn,
            created_at: feed.created_at,
            updated_at: feed.updated_at,
        }
    }

    fn received(received: feed_shares::ReceivedFeed, show_url: bool) -> Self {
        let mut dto = Self::new(received.feed, show_url);
        dto.shared_by = Some(received.shared_by);
        dto.switching_available = received.switching_available;
        dto
    }
}

#[derive(Deserialize, ToSchema)]
struct SaveFeed {
    name: String,
    playback_url: String,
    passphrase: Option<String>,
    #[serde(default)]
    clear_passphrase: bool,
    latency_ms: Option<i32>,
    stream_server_id: Option<Uuid>,
}

fn publish_url(url: &Url) -> bool {
    let looks_like_key = |value: &str| value.starts_with("ik_") || value.starts_with("publish/");
    url.query_pairs().any(|(key, value)| {
        (key.eq_ignore_ascii_case("streamid") || key.eq_ignore_ascii_case("stream_id"))
            && (looks_like_key(&value) || value.split(',').any(|part| part == "m=publish"))
    }) || url
        .path_segments()
        .is_some_and(|mut parts| parts.any(|part| part == "publish" || part.starts_with("ik_")))
}

fn invalid_url() -> ApiError {
    ApiError::bad_request(
        "invalid_playback_url",
        "Enter a supported network playback URL.",
    )
}

fn parse_playback_url(raw: &str) -> ApiResult<Url> {
    // SRT's access-control marker is part of the stream ID, not a URI fragment.
    // Escape it only for URL validation; store and send the original string.
    let mut parsed = std::borrow::Cow::Borrowed(raw);
    if let Some((prefix, remainder)) = raw.split_once('#')
        && let Some((endpoint, query)) = prefix.split_once('?')
        && endpoint
            .get(..6)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("srt://"))
        && query.rsplit('&').next() == Some("streamid=")
        && remainder.starts_with("!::")
    {
        parsed = std::borrow::Cow::Owned(format!("{prefix}%23{remainder}"));
    }
    let url = Url::parse(&parsed).map_err(|_| invalid_url())?;
    if url.host().is_none() || url.fragment().is_some() {
        return Err(invalid_url());
    }
    check_stream(Some(raw), true).map_err(|_| invalid_url())?;
    Ok(url)
}

fn save_url(raw: &str) -> ApiResult<Url> {
    if raw.contains("<region>") {
        return Err(ApiError::bad_request(
            "missing_belabox_region",
            "Replace <region> with the location from your BELABOX Cloud ingest address.",
        ));
    }
    let url = parse_playback_url(raw)?;
    if url.scheme() == "srt"
        && url
            .query_pairs()
            .any(|(k, _)| k.eq_ignore_ascii_case("passphrase"))
    {
        return Err(ApiError::bad_request(
            "embedded_passphrase",
            "Enter the SRT passphrase separately.",
        ));
    }
    Ok(url)
}

fn conflict(error: db::Error) -> ApiError {
    if error.is_unique_violation() {
        ApiError::conflict("name_taken", "A feed with this name already exists.")
    } else {
        error.into()
    }
}

async fn save(
    state: &ApiState,
    workspace_id: Uuid,
    id: Option<Uuid>,
    input: SaveFeed,
) -> ApiResult<FeedDto> {
    let name = validate::name(&input.name)?;
    let raw = input.playback_url.trim();
    let url = save_url(raw)?;
    if input.passphrase.as_ref().is_some_and(|value| {
        !(10..=79).contains(&value.len()) || value.chars().any(char::is_control)
    }) {
        return Err(ApiError::bad_request(
            "invalid_passphrase",
            "Use an SRT passphrase of 10 to 79 bytes.",
        ));
    }
    if input
        .latency_ms
        .is_some_and(|value| !(0..=MAX_SRT_LATENCY_MS).contains(&value))
    {
        return Err(ApiError::bad_request(
            "invalid_latency",
            "Use an SRT latency from 0 to 65535 ms.",
        ));
    }
    if url.scheme() != "srt" && (input.passphrase.is_some() || input.latency_ms.is_some()) {
        return Err(ApiError::bad_request(
            "invalid_transport_options",
            "Passphrase and latency are only supported for SRT.",
        ));
    }
    let encrypted = input
        .passphrase
        .as_deref()
        .map(|secret| state.data_key.encrypt_to_string(secret));
    let settings = feeds::Settings {
        name,
        protocol: url.scheme(),
        playback_url: raw,
        encrypted_passphrase: encrypted.as_deref(),
        clear_passphrase: encrypted.is_none() && (input.clear_passphrase || url.scheme() != "srt"),
        latency_ms: input.latency_ms,
        stream_server_id: input.stream_server_id,
    };
    let saved = match id {
        Some(id) => feeds::update(&state.db, workspace_id, id, settings).await,
        None => feeds::create(&state.db, workspace_id, settings).await,
    }
    .map_err(conflict)?;
    saved
        .map(|feed| FeedDto::new(feed, true))
        .ok_or_else(|| ApiError::not_found("Feed or linked stream server not found"))
}

#[utoipa::path(get, path = "/workspaces/{workspace_id}/feeds",
    params(("workspace_id" = Uuid, Path)), responses((status = OK, body = Vec<FeedDto>)))]
async fn list(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherView>,
) -> ApiResult<([(header::HeaderName, &'static str); 1], Json<Vec<FeedDto>>)> {
    let access = access.into_access();
    access.members_only()?;
    let show_url = access
        .can(&state, db::workspaces::WorkspacePermission::SWITCHER_MANAGE)
        .await?;
    let mut result: Vec<_> = feeds::list(&state.db, access.workspace_id)
        .await?
        .into_iter()
        .map(|feed| FeedDto::new(feed, show_url))
        .chain(
            feed_shares::received(&state.db, access.workspace_id, None)
                .await?
                .into_iter()
                .map(|feed| FeedDto::received(feed, show_url)),
        )
        .collect();
    result.sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

#[utoipa::path(post, path = "/workspaces/{workspace_id}/feeds", request_body = SaveFeed,
    params(("workspace_id" = Uuid, Path)), responses((status = CREATED, body = FeedDto)))]
async fn create(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherManage>,
    Json(input): Json<SaveFeed>,
) -> ApiResult<(StatusCode, Json<FeedDto>)> {
    let access = access.into_access();
    access.members_only()?;
    Ok((
        StatusCode::CREATED,
        Json(save(&state, access.workspace_id, None, input).await?),
    ))
}

#[utoipa::path(put, path = "/workspaces/{workspace_id}/feeds/{feed_id}", request_body = SaveFeed,
    params(("workspace_id" = Uuid, Path), ("feed_id" = Uuid, Path)),
    responses((status = OK, body = FeedDto)))]
async fn update(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherManage>,
    Path(path): Path<(Uuid, Uuid)>,
    Json(input): Json<SaveFeed>,
) -> ApiResult<Json<FeedDto>> {
    let access = access.into_access();
    access.members_only()?;
    let previous = feeds::get(&state.db, access.workspace_id, path.1).await?;
    let saved = save(&state, access.workspace_id, Some(path.1), input).await?;
    if previous.and_then(|feed| feed.stream_server_id) != saved.stream_server_id {
        if saved.stream_server_id.is_some()
            && let Err(error) = feed_shares::add_waiting(&state.db, saved.id).await
        {
            tracing::warn!(%error, "Couldn't add a shared feed to its recipients' servers");
        }
        state.notify_linked_switchers(Some(saved.id), None).await;
    }
    Ok(Json(saved))
}

#[utoipa::path(delete, path = "/workspaces/{workspace_id}/feeds/{feed_id}",
    params(("workspace_id" = Uuid, Path), ("feed_id" = Uuid, Path)),
    responses((status = NO_CONTENT)))]
async fn delete(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherManage>,
    Path(path): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let access = access.into_access();
    access.members_only()?;
    if !feeds::delete(&state.db, access.workspace_id, path.1).await? {
        return Err(ApiError::not_found("Feed not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
struct FeedShare {
    id: Uuid,
    label: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    max_uses: Option<i32>,
    uses: i32,
    created_at: DateTime<Utc>,
    /// Who has the feed through this share now, oldest first.
    accepted: Vec<FeedShareAcceptance>,
}

#[derive(Serialize, ToSchema)]
struct FeedShareAcceptance {
    /// The name of the workspace it was accepted in.
    workspace: String,
    /// The person's name. `null` for feeds accepted before this was recorded, or
    /// when their account is gone.
    name: Option<String>,
    accepted_at: Option<DateTime<Utc>>,
}

impl From<feed_shares::Share> for FeedShare {
    fn from(share: feed_shares::Share) -> Self {
        Self {
            id: share.id,
            label: share.label,
            expires_at: share.expires_at,
            max_uses: share.max_uses,
            uses: share.uses,
            created_at: share.created_at,
            accepted: Vec::new(),
        }
    }
}

#[derive(Deserialize, ToSchema)]
struct CreateFeedShare {
    label: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    max_uses: Option<i32>,
}

#[derive(Serialize, ToSchema)]
struct CreatedFeedShare {
    share: FeedShare,
    code: String,
}

fn created_share(result: feed_shares::CreateShare) -> ApiResult<FeedShare> {
    match result {
        feed_shares::CreateShare::Created(share) => Ok(share.into()),
        feed_shares::CreateShare::FeedNotFound => Err(ApiError::not_found("Feed not found")),
        feed_shares::CreateShare::LimitReached => Err(ApiError::forbidden(
            "feed_share_limit",
            format!(
                "This feed already has {} active shares. Revoke a share or wait for one to expire or be used up.",
                feed_shares::ACTIVE_SHARE_LIMIT,
            ),
        )),
    }
}

#[utoipa::path(get, path = "/workspaces/{workspace_id}/feeds/{feed_id}/shares",
    params(("workspace_id" = Uuid, Path), ("feed_id" = Uuid, Path)),
    responses((status = OK, body = Vec<FeedShare>)))]
async fn list_shares(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherManage>,
    Path(path): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Vec<FeedShare>>> {
    let access = access.into_access();
    access.members_only()?;
    let mut shares: Vec<FeedShare> = feed_shares::list(&state.db, access.workspace_id, path.1)
        .await?
        .into_iter()
        .map(Into::into)
        .collect();
    for acceptance in feed_shares::acceptances(&state.db, access.workspace_id, path.1).await? {
        if let Some(share) = shares
            .iter_mut()
            .find(|share| share.id == acceptance.share_id)
        {
            share.accepted.push(FeedShareAcceptance {
                workspace: acceptance.workspace,
                name: acceptance.accepted_by,
                accepted_at: acceptance.accepted_at,
            });
        }
    }
    Ok(Json(shares))
}

#[utoipa::path(post, path = "/workspaces/{workspace_id}/feeds/{feed_id}/shares",
    params(("workspace_id" = Uuid, Path), ("feed_id" = Uuid, Path)), request_body = CreateFeedShare,
    responses(
        (status = CREATED, body = CreatedFeedShare),
        (status = FORBIDDEN, description = "`feed_share_limit` when the feed has reached its active share limit", body = crate::routes::ErrorBody),
    ))]
async fn create_share(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherManage>,
    Path(path): Path<(Uuid, Uuid)>,
    Json(input): Json<CreateFeedShare>,
) -> ApiResult<(
    StatusCode,
    [(header::HeaderName, &'static str); 1],
    Json<CreatedFeedShare>,
)> {
    let access = access.into_access();
    access.members_only()?;
    let label = input.label.as_deref().map(validate::name).transpose()?;
    if input.expires_at.is_some_and(|when| when <= Utc::now()) {
        return Err(ApiError::bad_request(
            "invalid_expiry",
            "Choose an expiry in the future.",
        ));
    }
    if input.max_uses.is_some_and(|uses| uses < 1) {
        return Err(ApiError::bad_request(
            "invalid_max_uses",
            "Enter at least one use.",
        ));
    }
    let code = common::tokens::password()[..16].to_owned();
    let share = feed_shares::create(
        &state.db,
        access.workspace_id,
        path.1,
        &common::tokens::hash(&code),
        label,
        input.expires_at,
        input.max_uses,
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(CreatedFeedShare {
            share: created_share(share)?,
            code,
        }),
    ))
}

#[utoipa::path(delete, path = "/workspaces/{workspace_id}/feeds/{feed_id}/shares/{share_id}",
    params(("workspace_id" = Uuid, Path), ("feed_id" = Uuid, Path), ("share_id" = Uuid, Path)),
    responses((status = NO_CONTENT)))]
async fn revoke_share(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherManage>,
    Path(path): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let access = access.into_access();
    access.members_only()?;
    if !feed_shares::revoke(&state.db, access.workspace_id, path.1, path.2).await? {
        return Err(ApiError::not_found("Share not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
struct RedeemFeedShare {
    code: String,
}

#[derive(Serialize, ToSchema)]
struct RedeemedFeed {
    id: Uuid,
    name: String,
    /// The stream servers it got, one per switcher. None if the feed's owner
    /// hasn't linked one.
    servers: Vec<RedeemedServer>,
    /// Some switcher has no room for another stream server in its plan.
    limit_reached: bool,
}

#[derive(Serialize, ToSchema)]
struct RedeemedServer {
    switcher_id: Uuid,
    stream_server_id: Uuid,
}

#[utoipa::path(post, path = "/workspaces/{workspace_id}/feeds/redeem",
    params(("workspace_id" = Uuid, Path)), request_body = RedeemFeedShare,
    responses((status = OK, body = RedeemedFeed)))]
async fn redeem_share(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherManage>,
    Json(input): Json<RedeemFeedShare>,
) -> ApiResult<Json<RedeemedFeed>> {
    let access = access.into_access();
    access.members_only()?;
    let code = input.code.trim();
    let unavailable = || {
        ApiError::bad_request(
            "share_unavailable",
            "This code cannot be used in this workspace.",
        )
    };
    if code.len() != 16 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(unavailable());
    }
    let feed = feed_shares::redeem(
        &state.db,
        access.workspace_id,
        Some(access.user.id()),
        &common::tokens::hash(code),
    )
    .await?
    .ok_or_else(unavailable)?;
    // The code is used up by now, so this can't fail the request.
    let added = feed_shares::add_to_switchers(&state.db, access.workspace_id, feed.id)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "Couldn't add an accepted feed to the stream servers");
            Default::default()
        });
    state.notify_linked_switchers(Some(feed.id), None).await;
    Ok(Json(RedeemedFeed {
        id: feed.id,
        name: feed.name,
        servers: added
            .servers
            .into_iter()
            .map(|(switcher_id, stream_server_id)| RedeemedServer {
                switcher_id,
                stream_server_id,
            })
            .collect(),
        limit_reached: added.limit_reached,
    }))
}

#[utoipa::path(delete, path = "/workspaces/{workspace_id}/feeds/{feed_id}/received",
    params(("workspace_id" = Uuid, Path), ("feed_id" = Uuid, Path)),
    responses((status = NO_CONTENT)))]
async fn leave_share(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherManage>,
    Path(path): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let access = access.into_access();
    access.members_only()?;
    if !feed_shares::leave(&state.db, access.workspace_id, path.1).await? {
        return Err(ApiError::not_found("Received feed not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
struct Adoption {
    name: String,
    playback_url: Option<String>,
    stream_server_id: Uuid,
}

#[derive(Serialize, ToSchema)]
struct ObsFeedDraft {
    name: String,
    kind: EditableKind,
    playlist_position: Option<usize>,
    playback_url: String,
    passphrase: Option<String>,
    latency_ms: Option<i32>,
    already_saved: bool,
    looks_like_publish_url: bool,
}

fn obs_feed_draft(
    input: PlaybackInput,
    saved: &HashSet<Url>,
    excluded: &HashSet<Url>,
) -> Option<ObsFeedDraft> {
    let mut playback_url = input.url;
    let mut passphrase = None;
    let mut latency_ms = None;
    let original = parse_playback_url(&playback_url).ok()?;
    if original.scheme() == "srt"
        && let Some((endpoint, query)) = playback_url.split_once('?')
    {
        let mut media_passphrase = original
            .query_pairs()
            .find(|(key, _)| key.eq_ignore_ascii_case("passphrase"))
            .map(|(_, value)| value.into_owned());
        let mut kept = Vec::new();
        for option in query.split('&') {
            if let Some((key, value)) = option.split_once('=') {
                if key.eq_ignore_ascii_case("passphrase") {
                    if passphrase.is_none() {
                        passphrase = if input.kind == EditableKind::Vlc {
                            Some(value.to_owned())
                        } else {
                            media_passphrase.take()
                        };
                    }
                    continue;
                }
                if key.eq_ignore_ascii_case("latency")
                    && let Ok(value) = value.parse::<i64>()
                    && value >= 0
                {
                    let ms = if input.kind == EditableKind::Vlc {
                        value
                    } else {
                        // FFmpeg divides by 1000 before setting the SRT socket option.
                        value / 1000
                    };
                    let ms = u16::try_from(ms).ok()?;
                    latency_ms.get_or_insert(i32::from(ms));
                    continue;
                }
            }
            kept.push(option);
        }
        playback_url = if kept.is_empty() {
            endpoint.to_owned()
        } else {
            format!("{endpoint}?{}", kept.join("&"))
        };
    }
    let parsed = save_url(&playback_url).ok()?;
    let matches = |urls: &HashSet<Url>| urls.contains(&original) || urls.contains(&parsed);
    if matches(excluded) {
        return None;
    }
    Some(ObsFeedDraft {
        name: input.name,
        kind: input.kind,
        playlist_position: input.playlist_position,
        playback_url,
        passphrase,
        latency_ms,
        already_saved: matches(saved),
        looks_like_publish_url: publish_url(&parsed),
    })
}

#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/feeds/import",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses((status = OK, body = Vec<ObsFeedDraft>)))]
async fn import_from_obs(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
) -> ApiResult<(
    [(header::HeaderName, &'static str); 1],
    Json<Vec<ObsFeedDraft>>,
)> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let inputs = state
        .control()
        .playback_inputs(access.switcher.id)
        .await
        .map_err(playback_error)?;
    let saved = feeds::list(&state.db, access.workspace.workspace_id)
        .await?
        .into_iter()
        .filter_map(|feed| save_url(&feed.playback_url).ok())
        .collect();
    let excluded = feed_shares::received(&state.db, access.workspace.workspace_id, None)
        .await?
        .into_iter()
        .flat_map(|received| {
            let feed = received.feed;
            playback_matches(
                &state,
                &feed.playback_url,
                feed.latency_ms,
                feed.encrypted_passphrase.as_deref(),
            )
        })
        .filter_map(|raw| parse_playback_url(&raw).ok())
        .collect();
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            inputs
                .into_iter()
                .filter_map(|input| obs_feed_draft(input, &saved, &excluded))
                .collect(),
        ),
    ))
}

fn suggested_url(kind: StreamServerKind, stats: &str, publisher: Option<&str>) -> Option<String> {
    let stats = Url::parse(stats).ok()?;
    let (port, stream_id) = match kind {
        StreamServerKind::Belabox
            if stats.scheme() == "https" && stats.host_str() == Some("stats.srt.belabox.net") =>
        {
            let key = stats.path().strip_prefix('/')?;
            if key.is_empty() || key.contains('/') {
                return None;
            }
            (4001, key.to_owned())
        }
        StreamServerKind::Sls => {
            let publisher = publisher?;
            let path = publisher.strip_prefix("publish/")?;
            if path.is_empty() {
                return None;
            }
            (8080, format!("play/{path}"))
        }
        StreamServerKind::Mediamtx => {
            let path = stats.path().strip_prefix("/v3/paths/get/")?;
            if path.is_empty() || path.contains('%') {
                return None;
            }
            (8890, format!("read:{path}"))
        }
        _ => return None,
    };
    // VLC and older FFmpeg builds pass percent escapes to SRT unchanged.
    if stream_id
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '&' | '#' | '%' | '+'))
    {
        return None;
    }
    if kind == StreamServerKind::Belabox {
        return Some(format!(
            "srt://<region>.srt.belabox.net:{port}?streamid={stream_id}"
        ));
    }
    let mut url = Url::parse("srt://localhost").ok()?;
    url.set_host(Some(stats.host_str()?)).ok()?;
    url.set_port(Some(port)).ok()?;
    Some(format!("{url}?streamid={stream_id}"))
}

#[utoipa::path(get, path = "/workspaces/{workspace_id}/feeds/adopt/{stream_server_id}",
    params(("workspace_id" = Uuid, Path), ("stream_server_id" = Uuid, Path)),
    responses((status = OK, body = Adoption)))]
async fn adopt(
    State(state): State<ApiState>,
    access: WorkspaceAuthorized<SwitcherManage>,
    Path(path): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Adoption>> {
    let access = access.into_access();
    access.members_only()?;
    let server = feeds::stream_server(&state.db, access.workspace_id, path.1)
        .await?
        .ok_or_else(|| ApiError::not_found("Stream server not found"))?;
    let playback_url = suggested_url(
        server.kind,
        &server.stats_url,
        server.details().publisher.as_deref(),
    );
    Ok(Json(Adoption {
        name: server.name,
        playback_url,
        stream_server_id: server.id,
    }))
}

#[derive(Deserialize, ToSchema)]
struct AttachFeed {
    scene: String,
    name: String,
    /// The new source's settings. What it plays is filled in with the feed.
    settings: SourceSettings,
}

/// Makes a new source's `settings` play `url`; `false` for a kind that can't.
fn play_url(settings: &mut SourceSettings, url: String) -> bool {
    match settings {
        SourceSettings::Media(media) => media.url = Some(url),
        SourceSettings::Vlc(vlc) => vlc.playlist = Some(vec![url]),
        SourceSettings::Irl(irl) => irl.url = Some(url),
        SourceSettings::SmoothMedia(smooth) => smooth.url = Some(url),
        SourceSettings::Browser(_) | SourceSettings::Text(_) => return false,
    }
    true
}

/// A feed of the workspace, or one shared with it.
async fn usable_feed(state: &ApiState, workspace: Uuid, id: Uuid) -> ApiResult<feeds::Feed> {
    if let Some(feed) = feeds::get(&state.db, workspace, id).await? {
        return Ok(feed);
    }
    feed_shares::received(&state.db, workspace, Some(id))
        .await?
        .pop()
        .map(|received| received.feed)
        .ok_or_else(|| ApiError::not_found("Feed not found"))
}

/// What a source plays for a feed from [`usable_feed`].
fn usable_feed_url(state: &ApiState, feed: &feeds::Feed, vlc: bool) -> ApiResult<String> {
    let passphrase = feed
        .encrypted_passphrase
        .as_deref()
        .map(|secret| {
            state
                .data_key
                .decrypt_string(secret)
                .map_err(|_| ApiError::internal())
        })
        .transpose()?;
    input_url(feed, passphrase.as_deref(), vlc)
}

fn input_url(feed: &feeds::Feed, passphrase: Option<&str>, vlc: bool) -> ApiResult<String> {
    input_url_with_options(
        &feed.playback_url,
        feed.protocol == "srt",
        feed.latency_ms,
        passphrase,
        vlc,
    )
}

fn input_url_with_options(
    playback_url: &str,
    srt: bool,
    latency_ms: Option<i32>,
    passphrase: Option<&str>,
    vlc: bool,
) -> ApiResult<String> {
    feed_url(playback_url, srt, latency_ms, passphrase, vlc).map_err(|error| match error {
        VlcUnsupported::StreamId => ApiError::bad_request(
            "vlc_stream_id",
            "Use Media Source for SRT stream IDs beginning with #!::.",
        ),
        VlcUnsupported::Passphrase => ApiError::bad_request(
            "vlc_passphrase",
            "Use Media Source for an SRT passphrase containing whitespace, & or #.",
        ),
    })
}

fn playback_matches(
    state: &ApiState,
    url: &str,
    latency_ms: Option<i32>,
    encrypted: Option<&str>,
) -> Vec<String> {
    let passphrase = encrypted.and_then(|secret| state.data_key.decrypt_string(secret).ok());
    let srt = url
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("srt://"));
    [false, true]
        .into_iter()
        .filter_map(|vlc| {
            input_url_with_options(url, srt, latency_ms, passphrase.as_deref(), vlc).ok()
        })
        .chain(std::iter::once(url.to_owned()))
        .collect()
}

fn group_cleanup(jobs: Vec<feed_shares::Cleanup>) -> HashMap<Uuid, Vec<feed_shares::Cleanup>> {
    let mut by_switcher = HashMap::<_, Vec<_>>::new();
    for job in jobs {
        by_switcher.entry(job.switcher_id).or_default().push(job);
    }
    by_switcher
}

async fn clean_switcher(
    state: &ApiState,
    epoch: Uuid,
    switcher_id: Uuid,
    jobs: Vec<feed_shares::Cleanup>,
) {
    let mut changes = PlaybackChanges::default();
    let mut pending = Vec::new();
    let mut retry = Vec::new();
    let mut updates = Vec::new();
    for job in jobs {
        if job.is_update {
            updates.push(job);
            continue;
        }
        match feed_shares::cleanup_needed(&state.db, job.id).await {
            Ok(true) => {
                changes.remove.extend(
                    playback_matches(
                        state,
                        &job.playback_url,
                        job.latency_ms,
                        job.encrypted_passphrase.as_deref(),
                    )
                    .into_iter()
                    .map(|url| playback_match_key(&url).into_owned()),
                );
                pending.push((job.id, false));
            }
            Ok(false) => finish_cleanup(state, job.id).await,
            Err(_) => retry.push(job.id),
        }
    }
    if !updates.is_empty() {
        match feed_shares::pending_playback_removals(&state.db, switcher_id).await {
            Ok(removals) => {
                for removal in removals {
                    changes.blocked.extend(
                        playback_matches(
                            state,
                            &removal.playback_url,
                            removal.latency_ms,
                            removal.encrypted_passphrase.as_deref(),
                        )
                        .into_iter()
                        .map(|url| playback_match_key(&url).into_owned()),
                    );
                }
                for job in updates {
                    match feed_shares::playback_update_target(&state.db, job.id).await {
                        Ok(Some(target)) => {
                            if add_playback_replacements(
                                &state.data_key,
                                &mut changes,
                                &job,
                                &target,
                            ) {
                                pending.push((job.id, true));
                            } else {
                                retry.push(job.id);
                            }
                        }
                        Ok(None) => {}
                        Err(_) => retry.push(job.id),
                    }
                }
            }
            Err(_) => retry.extend(updates.into_iter().map(|job| job.id)),
        }
    }
    if state.leadership.epoch() != Some(epoch) {
        return;
    }
    // Read last, so a source swapped just now is known.
    let applied = if !changes.has_actions() {
        true
    } else if let Ok(swapped) = swapped_sources::saved_inputs(&state.db, switcher_id).await {
        changes.skip = swapped.into_iter().collect();
        state
            .control()
            .change_playback_inputs(switcher_id, &changes)
            .await
            .is_ok()
    } else {
        false
    };
    if applied {
        for (id, is_update) in pending {
            if is_update {
                if feed_shares::finish_playback_update(&state.db, id)
                    .await
                    .is_err()
                {
                    tracing::warn!(%id, "Could not complete OBS feed update");
                }
            } else {
                finish_cleanup(state, id).await;
            }
        }
    } else {
        retry.extend(pending.into_iter().map(|(id, _)| id));
    }
    if !retry.is_empty() && feed_shares::retry_cleanup(&state.db, &retry).await.is_err() {
        tracing::warn!(%switcher_id, "Could not reschedule OBS feed jobs");
    }
}

fn add_playback_replacements(
    data_key: &DataKey,
    changes: &mut PlaybackChanges,
    job: &feed_shares::Cleanup,
    target: &feeds::Feed,
) -> bool {
    let old_secret = job
        .encrypted_passphrase
        .as_deref()
        .and_then(|secret| data_key.decrypt_string(secret).ok());
    let srt = job
        .playback_url
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("srt://"));
    let secret = target
        .encrypted_passphrase
        .as_deref()
        .map(|secret| data_key.decrypt_string(secret));
    let Ok(secret) = secret.transpose() else {
        return false;
    };
    let mut complete = true;
    let raw = playback_match_key(&job.playback_url);
    for (vlc, replacements) in [(false, &mut changes.media), (true, &mut changes.vlc)] {
        if let Ok(url) = input_url(target, secret.as_deref(), vlc) {
            let destination = playback_match_key(&url);
            let blocked = changes.blocked.contains(destination.as_ref())
                || changes.remove.contains(destination.as_ref());
            let rendered = input_url_with_options(
                &job.playback_url,
                srt,
                job.latency_ms,
                old_secret.as_deref(),
                vlc,
            )
            .ok();
            for old_url in
                std::iter::once(raw.clone()).chain(rendered.as_deref().map(playback_match_key))
            {
                if old_url != destination {
                    if blocked {
                        complete = false;
                    } else {
                        replacements.insert(old_url.into_owned(), url.clone());
                    }
                }
            }
        } else {
            complete = false;
        }
    }
    complete
}

async fn finish_cleanup(state: &ApiState, job_id: Uuid) {
    if feed_shares::finish_cleanup(&state.db, job_id)
        .await
        .is_err()
    {
        tracing::warn!(%job_id, "Could not complete feed share cleanup");
    }
}

fn cleanup_reconnected(
    online: &mut HashSet<Uuid>,
    key: &str,
    operation: Operation,
    value: &[u8],
) -> Option<Uuid> {
    #[derive(Deserialize)]
    struct ObsPresence {
        obs_connected: bool,
    }

    let switcher = key.parse().ok()?;
    if operation == Operation::Put
        && serde_json::from_slice::<ObsPresence>(value)
            .ok()?
            .obs_connected
    {
        return online.insert(switcher).then_some(switcher);
    }
    online.remove(&switcher);
    None
}

async fn sweep_cleanup(state: &ApiState, epoch: Uuid) {
    if feed_shares::queue_expired(&state.db).await.is_err() {
        tracing::warn!("Could not queue expired feed share cleanup");
    }
    match feed_shares::expire_cleanup(&state.db).await {
        Ok(0) => {}
        Ok(expired) => tracing::info!(expired, "Discarded expired OBS feed jobs"),
        Err(_) => tracing::warn!("Could not discard expired OBS feed jobs"),
    }
    let Ok(jobs) = feed_shares::due_cleanup(&state.db).await else {
        tracing::warn!("Could not load OBS feed jobs");
        return;
    };
    stream::iter(group_cleanup(jobs))
        .for_each_concurrent(8, |(switcher_id, jobs)| async move {
            if state.leadership.epoch() == Some(epoch) {
                clean_switcher(state, epoch, switcher_id, jobs).await;
            }
        })
        .await;
}

pub fn spawn_upkeep(state: ApiState, mut shutdown: common::shutdown::ShutdownHandler) {
    // Sweeps and reconnects must not rewrite the same VLC playlist concurrently.
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut watcher: Option<Watch> = None;
        let mut online = HashSet::new();
        let mut leader_epoch = None;
        let mut swept_at: Option<Instant> = None;
        loop {
            tokio::select! {
                biased;
                _ = shutdown.changed() => return,
                _ = tick.tick() => {
                    let epoch = state.leadership.epoch();
                    if epoch != leader_epoch {
                        leader_epoch = epoch;
                        watcher = None;
                        online.clear();
                        swept_at = None;
                    }
                    let Some(epoch) = epoch else { continue; };
                    if swept_at.is_some_and(|at| at.elapsed() < Duration::from_secs(30)) {
                        continue;
                    }
                    if watcher.is_none() {
                        match state.stores.status.watch_all().await {
                            Ok(statuses) => watcher = Some(statuses),
                            Err(error) => tracing::warn!(%error, "Could not watch OBS status for feed share cleanup"),
                        }
                    }
                    if state.leadership.epoch() == Some(epoch) {
                        sweep_cleanup(&state, epoch).await;
                        swept_at = Some(Instant::now());
                    }
                }
                entry = async { watcher.as_mut().unwrap().next().await }, if watcher.is_some() => {
                    let Some(epoch) = leader_epoch.filter(|epoch| state.leadership.epoch() == Some(*epoch))
                    else { continue; };
                    let Some(Ok(entry)) = entry else {
                        watcher = None;
                        online.clear();
                        tracing::warn!("Lost OBS status watch for feed share cleanup");
                        continue;
                    };
                    let Some(switcher_id) = cleanup_reconnected(&mut online, &entry.key, entry.operation, &entry.value)
                    else { continue; };
                    match feed_shares::reconnect_cleanup(&state.db, switcher_id).await {
                        Ok(jobs) if !jobs.is_empty() && state.leadership.epoch() == Some(epoch) => {
                            clean_switcher(&state, epoch, switcher_id, jobs).await;
                        }
                        Ok(_) => {}
                        Err(_) => tracing::warn!(%switcher_id, "Could not load feed share cleanup on OBS reconnect"),
                    }
                }
            }
        }
    });
}

/// OBS's own words can hold a playback URL.
fn playback_error(error: control::Error) -> ApiError {
    match error {
        control::Error::ObsRefused { code, .. } => control_error(control::Error::ObsRefused {
            code,
            comment: None,
        }),
        other => control_error(other),
    }
}

/// The OBS source a feed plays in while its stream server is in use.
#[derive(Serialize, ToSchema)]
struct FeedSourceDto {
    stream_server_id: Uuid,
    feed_id: Uuid,
    source_uuid: Uuid,
    source_name: String,
    /// Why it doesn't play there: `missing`, `not_playable`, `shared_feed`,
    /// `vlc_stream_id` or `vlc_passphrase`.
    problem: Option<String>,
}

#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/feed-sources",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses((status = OK, body = Vec<FeedSourceDto>)))]
async fn list_feed_sources(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView>,
) -> ApiResult<Json<Vec<FeedSourceDto>>> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    Ok(Json(
        swapped_sources::picks(&state.db, access.switcher.id)
            .await?
            .into_iter()
            .map(|pick| FeedSourceDto {
                stream_server_id: pick.stream_server_id,
                feed_id: pick.feed_id,
                source_uuid: pick.input_uuid,
                source_name: pick.input_name,
                problem: pick.problem,
            })
            .collect(),
    ))
}

/// A source in OBS that plays streams.
#[derive(Serialize, ToSchema)]
struct PlaybackSourceDto {
    uuid: Uuid,
    name: String,
    kind: EditableKind,
    /// It plays a shared feed NOALBS didn't swap in, so there's nothing of the
    /// streamer's own to go back to.
    plays_shared_feed: bool,
}

async fn playback_sources(
    state: &ApiState,
    workspace: Uuid,
    switcher: Uuid,
) -> ApiResult<Vec<PlaybackSourceDto>> {
    let sources = state
        .control()
        .playback_sources(switcher)
        .await
        .map_err(playback_error)?;
    let shared: Vec<String> = feed_shares::received(&state.db, workspace, None)
        .await?
        .into_iter()
        .flat_map(|received| {
            let feed = received.feed;
            playback_matches(
                state,
                &feed.playback_url,
                feed.latency_ms,
                feed.encrypted_passphrase.as_deref(),
            )
        })
        .collect();
    // These may be playing one right now, with the streamer's own saved.
    let swapped = swapped_sources::saved_inputs(&state.db, switcher).await?;
    Ok(sources
        .into_iter()
        .map(|(uuid, name, playback)| PlaybackSourceDto {
            uuid,
            name,
            kind: playback.kind(),
            plays_shared_feed: !swapped.contains(&uuid)
                && shared.iter().any(|url| playback.plays(url)),
        })
        .collect())
}

#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/playback-sources",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses((status = OK, body = Vec<PlaybackSourceDto>)))]
async fn list_playback_sources(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
) -> ApiResult<Json<Vec<PlaybackSourceDto>>> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    Ok(Json(
        playback_sources(&state, access.workspace.workspace_id, access.switcher.id).await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct SetFeedSource {
    stream_server_id: Uuid,
    feed_id: Uuid,
    /// One of the switcher's playback sources; `null` to not play it in any.
    source_uuid: Option<Uuid>,
}

/// Choose the OBS source a feed plays in while its stream server is in use.
#[utoipa::path(put, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/feed-sources",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)), request_body = SetFeedSource,
    responses((status = NO_CONTENT),
        (status = BAD_REQUEST, description = "`source_plays_shared_feed`, `vlc_stream_id` or `vlc_passphrase`", body = crate::routes::ErrorBody),
        (status = NOT_FOUND, body = crate::routes::ErrorBody),
        (status = CONFLICT, description = "`source_taken` when another feed of the server plays there", body = crate::routes::ErrorBody)))]
async fn set_feed_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(input): Json<SetFeedSource>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let (workspace, switcher) = (access.workspace.workspace_id, access.switcher.id);
    let source = match input.source_uuid {
        None => None,
        Some(uuid) => {
            let source = playback_sources(&state, workspace, switcher)
                .await?
                .into_iter()
                .find(|source| source.uuid == uuid)
                .ok_or_else(|| ApiError::not_found("OBS doesn't have that source anymore."))?;
            if source.plays_shared_feed {
                return Err(ApiError::bad_request(
                    "source_plays_shared_feed",
                    "This source already plays a shared feed. Choose one with your own video.",
                ));
            }
            let feed = usable_feed(&state, workspace, input.feed_id).await?;
            usable_feed_url(&state, &feed, source.kind == EditableKind::Vlc)?;
            Some(source)
        }
    };
    let picked = source
        .as_ref()
        .map(|source| (source.uuid, source.name.as_str()));
    match swapped_sources::pick(
        &state.db,
        switcher,
        input.stream_server_id,
        input.feed_id,
        picked,
    )
    .await?
    {
        PickOutcome::Saved => {}
        PickOutcome::NotFound => {
            return Err(ApiError::not_found("Stream server or feed not found"));
        }
        PickOutcome::Taken => {
            return Err(ApiError::conflict(
                "source_taken",
                "Another feed of this server already plays in that source.",
            ));
        }
    }
    state.notify_config(switcher).await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/feeds/{feed_id}/scene", request_body = AttachFeed,
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), ("feed_id" = Uuid, Path)),
    responses((status = NO_CONTENT)))]
async fn add_to_scene(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl>,
    Path(path): Path<(Uuid, Uuid, Uuid)>,
    Json(mut input): Json<AttachFeed>,
) -> ApiResult<StatusCode> {
    let access = access.into_access();
    access.workspace.members_only()?;
    let workspace = access.workspace.workspace_id;
    let feed = usable_feed(&state, workspace, path.2).await?;
    let vlc = input.settings.kind() == EditableKind::Vlc;
    let url = usable_feed_url(&state, &feed, vlc)?;
    if !play_url(&mut input.settings, url) {
        return Err(ApiError::bad_request(
            "not_playable",
            "This kind of source can't play a feed.",
        ));
    }
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .create_feed_source(
            access.switcher.id,
            &input.scene,
            &input.name,
            &input.settings,
            &by,
        )
        .await
        .map_err(playback_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playback_update(url: &str, latency_ms: Option<i32>) -> feed_shares::Cleanup {
        feed_shares::Cleanup {
            id: Uuid::nil(),
            switcher_id: Uuid::nil(),
            playback_url: url.into(),
            encrypted_passphrase: None,
            latency_ms,
            is_update: true,
        }
    }

    fn playback_target(url: &str) -> feeds::Feed {
        feeds::Feed {
            id: Uuid::nil(),
            name: "Camera".into(),
            protocol: "srt".into(),
            playback_url: url.into(),
            encrypted_passphrase: None,
            latency_ms: None,
            stream_server_id: None,
            stream_server_name: None,
            switcher_name: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn playback_updates_only_match_latency_in_the_players_units() {
        let key = DataKey::from_hex(&"00".repeat(32)).unwrap();
        let job = playback_update("srt://example.com:9000", Some(1000));
        let target = playback_target("srt://new.example.com:9000");
        let mut changes = PlaybackChanges::default();
        add_playback_replacements(&key, &mut changes, &job, &target);
        let media = "srt://example.com:9000?latency=1000000";
        let vlc = "srt://example.com:9000?latency=1000";
        assert_eq!(changes.media.get(media), Some(&target.playback_url));
        assert_eq!(changes.vlc.get(vlc), Some(&target.playback_url));
        assert!(!changes.media.contains_key(vlc));
        assert!(!changes.vlc.contains_key(media));
    }

    #[test]
    fn vlc_incompatible_edit_keeps_the_old_match_for_a_later_compatible_edit() {
        let key = DataKey::from_hex(&"00".repeat(32)).unwrap();
        let old = "srt://example.com:9000?streamid=original";
        let job = playback_update(old, None);
        let mut incompatible = playback_target("srt://example.com:9000?streamid=middle");
        incompatible.encrypted_passphrase = Some(key.encrypt_to_string("with a space"));
        let mut changes = PlaybackChanges::default();
        assert!(!add_playback_replacements(
            &key,
            &mut changes,
            &job,
            &incompatible
        ));
        assert!(changes.media.contains_key(old));
        assert!(changes.vlc.is_empty());
        assert!(changes.has_actions());

        let compatible = playback_target("srt://example.com:9000?streamid=latest");
        let mut changes = PlaybackChanges::default();
        assert!(add_playback_replacements(
            &key,
            &mut changes,
            &job,
            &compatible
        ));
        assert_eq!(changes.vlc.get(old), Some(&compatible.playback_url));
    }

    #[test]
    fn feed_update_retries_if_its_destination_is_pending_removal() {
        let key = DataKey::from_hex(&"00".repeat(32)).unwrap();
        let old = "srt://old.example.com:9000";
        let job = playback_update(old, None);
        let target = playback_target("srt://pending.example.com:9000");
        let mut changes = PlaybackChanges {
            blocked: [target.playback_url.clone()].into(),
            ..Default::default()
        };
        assert!(!add_playback_replacements(
            &key,
            &mut changes,
            &job,
            &target
        ));
        assert!(!changes.has_actions());

        let mut changes = PlaybackChanges::default();
        assert!(add_playback_replacements(&key, &mut changes, &job, &target));
        assert_eq!(changes.media.get(old), Some(&target.playback_url));
        assert_eq!(changes.vlc.get(old), Some(&target.playback_url));
    }

    #[test]
    fn cleanup_wakes_on_obs_connect_but_not_on_heartbeats() {
        let id = Uuid::new_v4();
        let key = id.to_string();
        let mut online = HashSet::new();
        let mut update =
            |operation, value| cleanup_reconnected(&mut online, &key, operation, value);
        let connected = br#"{"obs_connected":true}"#.as_slice();
        let disconnected = br#"{"obs_connected":false}"#.as_slice();
        assert_eq!(update(Operation::Put, disconnected), None);
        assert_eq!(update(Operation::Put, connected), Some(id));
        assert_eq!(update(Operation::Put, connected), None);
        assert_eq!(update(Operation::Put, disconnected), None);
        assert_eq!(update(Operation::Put, connected), Some(id));
        assert_eq!(update(Operation::Delete, b""), None);
        assert_eq!(update(Operation::Put, connected), Some(id));
        assert_eq!(update(Operation::Purge, b""), None);
        assert_eq!(update(Operation::Put, connected), Some(id));
    }

    #[test]
    fn share_cap_returns_a_specific_forbidden_error() {
        let Err(error) = created_share(feed_shares::CreateShare::LimitReached) else {
            panic!("share limit should return an error");
        };
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        assert_eq!(error.code, "feed_share_limit");
        assert_eq!(
            error.message,
            "This feed already has 25 active shares. Revoke a share or wait for one to expire or be used up.",
        );
    }

    #[test]
    fn cleanup_batches_all_due_jobs_for_each_switcher() {
        let studio = Uuid::new_v4();
        let mobile = Uuid::new_v4();
        let job = |switcher_id, playback_url: &str| feed_shares::Cleanup {
            id: Uuid::new_v4(),
            switcher_id,
            playback_url: playback_url.to_owned(),
            encrypted_passphrase: None,
            latency_ms: None,
            is_update: false,
        };
        let batches = group_cleanup(vec![
            job(studio, "srt://example.com:4001?streamid=first"),
            job(mobile, "srt://example.com:4001?streamid=third"),
            job(studio, "srt://example.com:4001?streamid=second"),
        ]);
        assert_eq!(batches.len(), 2);
        assert_eq!(
            batches[&studio]
                .iter()
                .map(|job| job.playback_url.as_str())
                .collect::<Vec<_>>(),
            [
                "srt://example.com:4001?streamid=first",
                "srt://example.com:4001?streamid=second",
            ],
        );
        assert_eq!(batches[&mobile].len(), 1);
    }

    #[test]
    fn a_new_source_plays_the_feed_whatever_the_request_says() {
        for (input_kind, key, settings) in [
            (
                "irl_source",
                "url",
                serde_json::json!({
                    "kind": "irl", "url": "srt://elsewhere:1", "target_buffer_ms": 120,
                    "reconnect_delay_sec": 2, "adaptive_latency": true, "low_latency_audio": false,
                    "close_when_inactive": true, "clear_on_disconnect": true,
                }),
            ),
            (
                "smooth_media_source",
                "input",
                serde_json::json!({
                    "kind": "smooth_media", "url": null, "profile": "balanced",
                    "hw_decode": false, "close_when_inactive": true,
                }),
            ),
        ] {
            let mut settings: SourceSettings = serde_json::from_value(settings).unwrap();
            assert!(play_url(&mut settings, "srt://example.com:4000".into()));
            assert_eq!(settings.check(true), Ok(()));
            let obs = settings.to_obs(input_kind, &serde_json::json!({}));
            assert_eq!(obs[key], "srt://example.com:4000");
            assert_eq!(obs["close_when_inactive"], true);
        }

        let mut text: SourceSettings = serde_json::from_value(serde_json::json!({
            "kind": "text", "text": "Hi", "font_face": "", "font_size": 96, "bold": false,
            "italic": false, "color": "#ffffff", "outline": false,
        }))
        .unwrap();
        assert!(!play_url(&mut text, "srt://example.com:4000".into()));
    }

    #[test]
    fn obs_import_preserves_stream_id_and_extracts_player_transport_options() {
        let expected = "srt://example.com:8890?streamid=#!::r=live/feed,m=request&mode=caller";
        let saved = HashSet::from([save_url(expected).unwrap()]);
        for (kind, latency, password) in [
            (EditableKind::Media, 120_000, "watch%2Bsecret"),
            (EditableKind::Vlc, 120, "watch+secret"),
            (EditableKind::Irl, 120_000, "watch%2Bsecret"),
            (EditableKind::SmoothMedia, 120_000, "watch%2Bsecret"),
        ] {
            let draft = obs_feed_draft(
                PlaybackInput {
                    name: "Camera".into(),
                    kind,
                    playlist_position: None,
                    url: format!("{expected}&latency={latency}&passphrase={password}"),
                },
                &saved,
                &HashSet::new(),
            )
            .unwrap();
            assert_eq!(draft.name, "Camera");
            assert_eq!(draft.playback_url, expected);
            assert_eq!(draft.passphrase.as_deref(), Some("watch+secret"));
            assert_eq!(draft.latency_ms, Some(120));
            assert!(draft.already_saved);
            assert!(!draft.looks_like_publish_url);
        }
        let raw = format!("{expected}&latency=120000");
        let saved = HashSet::from([save_url(&raw).unwrap()]);
        assert!(
            obs_feed_draft(
                PlaybackInput {
                    name: "Camera".into(),
                    kind: EditableKind::Media,
                    playlist_position: None,
                    url: raw,
                },
                &saved,
                &HashSet::new(),
            )
            .unwrap()
            .already_saved
        );
    }

    #[test]
    fn obs_import_excludes_received_share_urls_before_marking_saved_feeds() {
        let url = "srt://example.com:8890?streamid=read:camera";
        let attached = format!("{url}&latency=120000&passphrase=watch%2Bsecret");
        let input = || PlaybackInput {
            name: "Camera".into(),
            kind: EditableKind::Media,
            playlist_position: None,
            url: attached.clone(),
        };
        let saved = HashSet::from([save_url(url).unwrap()]);
        for exclusion in [url, &attached] {
            let excluded = HashSet::from([parse_playback_url(exclusion).unwrap()]);
            assert!(obs_feed_draft(input(), &saved, &excluded).is_none());
        }
        let unrelated =
            HashSet::from([
                save_url("srt://example.com:8890?streamid=read:another-camera").unwrap(),
            ]);
        assert!(
            obs_feed_draft(input(), &saved, &unrelated)
                .unwrap()
                .already_saved
        );
    }

    #[test]
    fn a_feed_for_an_operator_does_not_expose_playback_credentials() {
        let feed = feeds::Feed {
            id: Uuid::nil(),
            name: "Signal".into(),
            protocol: "srt".into(),
            playback_url: "srt://example.com:9002?streamid=ek_demo&latency=999".into(),
            encrypted_passphrase: Some("ciphertext".into()),
            latency_ms: Some(120),
            stream_server_id: Some(Uuid::nil()),
            stream_server_name: Some("Provider".into()),
            switcher_name: Some("Studio".into()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let url = Url::parse(&input_url(&feed, Some("key with &"), false).unwrap()).unwrap();
        assert_eq!(
            url.query_pairs().collect::<Vec<_>>(),
            [
                ("streamid".into(), "ek_demo".into()),
                ("latency".into(), "120000".into()),
                ("passphrase".into(), "key with &".into()),
            ]
        );
        let payload = serde_json::to_value(FeedDto::new(feed, false)).unwrap();
        assert!(payload["playback_url"].is_null());
        assert!(payload["has_passphrase"].as_bool().unwrap());
        assert_eq!(payload["stream_server_name"], "Provider");
        assert_eq!(payload["switcher_name"], "Studio");
        assert!(!payload.to_string().contains("ciphertext"));
    }

    #[test]
    fn attaching_preserves_existing_srt_options_and_uses_player_specific_units() {
        let mut feed = feeds::Feed {
            id: Uuid::nil(),
            name: "Signal".into(),
            protocol: "srt".into(),
            playback_url: "srt://example.com:8890?streamid=read:live/feed&other=%2f&latency=9"
                .into(),
            encrypted_passphrase: None,
            latency_ms: Some(120),
            stream_server_id: None,
            stream_server_name: None,
            switcher_name: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert_eq!(
            input_url(&feed, Some("watch+secret"), false).unwrap(),
            "srt://example.com:8890?streamid=read:live/feed&other=%2f&latency=120000&passphrase=watch%2Bsecret"
        );
        assert_eq!(
            input_url(&feed, Some("watch+secret"), true).unwrap(),
            "srt://example.com:8890?streamid=read:live/feed&other=%2f&latency=120&passphrase=watch+secret"
        );
        assert!(input_url(&feed, Some("watch&secret"), true).is_err());
        assert!(input_url(&feed, Some("watch#secret"), true).is_err());

        let endpoint = "srt://example.com:8890?streamid=read:live/feed";
        for (kind, source_latency, ms) in [
            (EditableKind::Vlc, 15, 15),
            (EditableKind::Media, 15_999, 15),
            (EditableKind::Vlc, 0, 0),
            (EditableKind::Media, 65_535_999, 65_535),
            (EditableKind::Vlc, 65_535, 65_535),
        ] {
            let draft = obs_feed_draft(
                PlaybackInput {
                    name: "Signal".into(),
                    kind,
                    playlist_position: None,
                    url: format!("{endpoint}&latency={source_latency}"),
                },
                &HashSet::new(),
                &HashSet::new(),
            )
            .unwrap();
            assert_eq!(draft.playback_url, endpoint);
            assert_eq!(draft.latency_ms, Some(ms));
            feed.playback_url = draft.playback_url;
            feed.latency_ms = draft.latency_ms;
            assert_eq!(
                input_url(&feed, None, false).unwrap(),
                format!("{endpoint}&latency={}", i64::from(ms) * 1000)
            );
            assert_eq!(
                input_url(&feed, None, true).unwrap(),
                format!("{endpoint}&latency={ms}")
            );
        }
    }

    #[test]
    fn obs_import_rejects_srt_latency_that_cannot_fit_the_handshake() {
        for (kind, latency) in [
            (EditableKind::Media, 65_536_000),
            (EditableKind::Vlc, 65_536),
        ] {
            let draft = obs_feed_draft(
                PlaybackInput {
                    name: "Signal".into(),
                    kind,
                    playlist_position: None,
                    url: format!(
                        "srt://example.com:8890?streamid=read:live/feed&latency={latency}"
                    ),
                },
                &HashSet::new(),
                &HashSet::new(),
            );
            assert!(draft.is_none());
        }
    }

    #[test]
    fn playback_presets_do_not_copy_stats_credentials() {
        assert_eq!(
            suggested_url(
                StreamServerKind::Sls,
                "https://example.com/stats?token=secret",
                Some("publish/live/feed")
            )
            .as_deref(),
            Some("srt://example.com:8080?streamid=play/live/feed")
        );
        assert_eq!(
            suggested_url(
                StreamServerKind::Mediamtx,
                "https://example.com/v3/paths/get/live/feed",
                None
            )
            .as_deref(),
            Some("srt://example.com:8890?streamid=read:live/feed")
        );
        assert!(
            suggested_url(StreamServerKind::Belabox, "https://example.com/stats", None).is_none()
        );
        assert!(
            suggested_url(
                StreamServerKind::Sls,
                "https://example.com/stats",
                Some("ik_demo")
            )
            .is_none()
        );
    }

    #[test]
    fn belabox_cloud_presets_use_the_watch_key_and_require_a_region() {
        let suggested = suggested_url(
            StreamServerKind::Belabox,
            "https://stats.srt.belabox.net/asdfadsf?token=stats-only",
            None,
        )
        .unwrap();
        assert_eq!(
            suggested,
            "srt://<region>.srt.belabox.net:4001?streamid=asdfadsf"
        );
        assert_eq!(
            save_url(&suggested).unwrap_err().code,
            "missing_belabox_region"
        );
        assert!(save_url(&suggested.replace("<region>", "usw")).is_ok());

        for stats in [
            "https://stats.srt.belabox.net.evil.example/asdfadsf",
            "http://stats.srt.belabox.net/asdfadsf",
            "https://stats.srt.belabox.net/",
            "https://stats.srt.belabox.net/path/asdfadsf",
            "https://stats.srt.belabox.net/watch%26key",
        ] {
            assert!(suggested_url(StreamServerKind::Belabox, stats, None).is_none());
        }
    }

    #[test]
    fn publish_urls_are_flagged_not_rejected() {
        for raw in [
            "srt://example.com:9000?streamid=ik_demo",
            "srt://example.com:8080?streamid=publish%2Flive%2Ffeed",
            "srt://example.com:8890?streamid=#!::r=live/feed,m=publish",
            "rtmp://example.com/live/ik_demo",
        ] {
            assert!(publish_url(&save_url(raw).unwrap()));
        }
        assert!(!publish_url(
            &save_url("srt://example.com:9002?streamid=ek_demo").unwrap()
        ));
        assert!(save_url("srt://example.com?passphrase=hidden").is_err());
        assert!(save_url("file:///private/media").is_err());
    }

    #[test]
    fn srt_access_control_ids_are_not_fragments() {
        let raw = "srt://example.com:8890?streamid=#!::r=live/feed,m=request";
        let mut feed = feeds::Feed {
            id: Uuid::nil(),
            name: "Signal".into(),
            protocol: save_url(raw).unwrap().scheme().into(),
            playback_url: raw.into(),
            encrypted_passphrase: None,
            latency_ms: Some(120),
            stream_server_id: None,
            stream_server_name: None,
            switcher_name: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert_eq!(
            input_url(&feed, None, false).unwrap(),
            format!("{raw}&latency=120000")
        );
        feed.latency_ms = None;
        assert!(input_url(&feed, None, true).is_err());
        feed.playback_url = raw.replace('#', "%23");
        assert!(input_url(&feed, None, true).is_err());
        assert!(save_url(&format!("{raw}&passphrase=hidden")).is_err());
        assert!(save_url(&format!("{raw}#fragment")).is_err());
        assert!(save_url("srt://example.com?other=#!::r=feed").is_err());
        assert!(save_url("rtmp://example.com?streamid=#!::r=feed").is_err());
    }
}
