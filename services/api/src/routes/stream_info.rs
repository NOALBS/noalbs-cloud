use std::{collections::HashSet, time::Duration};

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use control::stream_info::{
    BroadcastPage, Category, Error, Fields, Metadata, Outcome, Provider, Providers, Target,
};
use db::{chat::GrantStatus, stream_info::Destination};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::ApiState,
    oauth::LoginPlatform,
    permissions::{ScopeStreamInfoWrite, SwitcherAuthorized, SwitcherControl},
    routes::{ApiError, ApiResult, ErrorBody, chat_bots::ChatPlatform},
};

pub fn router() -> OpenApiRouter<ApiState> {
    OpenApiRouter::new()
        .routes(routes!(capabilities, update))
        .routes(routes!(current))
        .routes(routes!(categories))
        .routes(routes!(broadcasts))
        .routes(routes!(list_presets, create_preset))
        .routes(routes!(replace_preset, delete_preset))
}

fn providers(state: &ApiState) -> Providers {
    let provider = |platform, auth_base: &str, api_base: &str| {
        state.oauth.provider(platform).ok().map(|config| Provider {
            client_id: config.client_id.clone(),
            client_secret: config.client_secret.clone(),
            auth_base: config
                .auth_base
                .as_deref()
                .unwrap_or(auth_base)
                .trim_end_matches('/')
                .to_owned(),
            api_base: config
                .api_base
                .as_deref()
                .unwrap_or(api_base)
                .trim_end_matches('/')
                .to_owned(),
        })
    };
    Providers {
        http: state.http.clone(),
        key: state.data_key.clone(),
        youtube_categories: state.youtube_categories.clone(),
        twitch: provider(
            LoginPlatform::Twitch,
            "https://id.twitch.tv",
            "https://api.twitch.tv",
        ),
        kick: provider(
            LoginPlatform::Kick,
            "https://id.kick.com",
            "https://api.kick.com",
        ),
        youtube: provider(
            LoginPlatform::YouTube,
            "https://oauth2.googleapis.com",
            "https://www.googleapis.com",
        ),
    }
}

pub fn spawn_token_upkeep(state: ApiState, shutdown: common::shutdown::ShutdownHandler) {
    let refresh_state = state.clone();
    state.leadership.spawn_job(Duration::from_secs(30 * 60), shutdown.clone(), move || {
        let state = refresh_state.clone();
        async move {
            let providers = providers(&state);
            let before = chrono::Utc::now() + chrono::Duration::hours(1);
            match db::stream_info::grants_expiring(&state.db, before).await {
                Ok(ids) => stream::iter(ids).for_each_concurrent(4, |id| {
                    let (providers, db) = (&providers, &state.db);
                    async move {
                        if let Err(error) = providers.keep_token_alive(db, id).await {
                            tracing::warn!(grant_id = %id, code = error.details().0, "Stream-info token refresh failed");
                        }
                    }
                }).await,
                Err(error) => tracing::warn!(%error, "Could not list expiring stream-info grants"),
            }
        }
    });
    state.leadership.clone().spawn_job(Duration::from_secs(60 * 60), shutdown, move || {
        let state = state.clone();
        async move {
            let providers = providers(&state);
            if providers.twitch.is_none() {
                return;
            }
            match db::stream_info::enabled_twitch_grants(&state.db).await {
                Ok(ids) => stream::iter(ids).for_each_concurrent(4, |id| {
                    let (providers, db) = (&providers, &state.db);
                    async move {
                        if let Err(error) = providers.validate_twitch(db, id).await {
                            tracing::warn!(grant_id = %id, code = error.details().0, "Twitch stream-info token validation failed");
                        }
                    }
                }).await,
                Err(error) => tracing::warn!(%error, "Could not list Twitch stream-info grants"),
            }
        }
    });
}

fn api_error(error: Error) -> ApiError {
    let (code, message) = error.details();
    match error {
        Error::Database(error) => error.into(),
        Error::NotLinked => ApiError::not_found(message),
        Error::NeedsConsent | Error::NoBroadcast | Error::ChooseBroadcast => {
            ApiError::conflict(code, message)
        }
        Error::Invalid(_) | Error::TooMany => ApiError::bad_request(code, message),
        Error::NotConfigured => ApiError::new(StatusCode::NOT_IMPLEMENTED, code, message),
        Error::RateLimited => ApiError::new(StatusCode::TOO_MANY_REQUESTS, code, message),
        Error::Upstream => ApiError::bad_gateway(message),
    }
}

async fn destination(state: &ApiState, switcher: Uuid, channel: Uuid) -> ApiResult<Destination> {
    db::stream_info::destinations(&state.db, switcher)
        .await?
        .into_iter()
        .find(|row| row.id == channel)
        .ok_or_else(|| api_error(Error::NotLinked))
}

#[derive(Serialize, ToSchema)]
pub(crate) struct Capability {
    channel_id: Uuid,
    display_name: String,
    platform: ChatPlatform,
    configured: bool,
    editing_enabled: bool,
}

/// List the linked broadcaster channels and their editing consent status.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info", tag = "stream-info",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses((status = OK, body = Vec<Capability>), (status = FORBIDDEN, body = ErrorBody)))]
pub(crate) async fn capabilities(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl, ScopeStreamInfoWrite>,
) -> ApiResult<Json<Vec<Capability>>> {
    let rows = db::stream_info::destinations(&state.db, access.into_access().switcher.id).await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| Capability {
                channel_id: row.id,
                display_name: row.display_name,
                platform: row.platform.into(),
                configured: row
                    .platform
                    .as_str()
                    .parse::<LoginPlatform>()
                    .is_ok_and(|platform| state.oauth.is_configured(platform)),
                editing_enabled: row.grant_status == Some(GrantStatus::Active),
            })
            .collect(),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Update {
    fields: Fields,
    targets: Vec<Target>,
}

/// Apply stream metadata to the selected destinations; each result is independent.
#[utoipa::path(patch, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info", tag = "stream-info",
    operation_id = "update_stream_info",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = Update,
    responses((status = OK, body = Vec<Outcome>), (status = BAD_REQUEST, body = ErrorBody)))]
pub(crate) async fn update(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl, ScopeStreamInfoWrite>,
    Json(update): Json<Update>,
) -> ApiResult<Json<Vec<Outcome>>> {
    let access = access.into_access();
    state.limits.outbound(access.workspace.user.id()).await?;
    Ok(Json(
        state
            .control()
            .update_stream_info(
                &providers(&state),
                access.switcher.id,
                update.fields,
                update.targets,
            )
            .await
            .map_err(api_error)?,
    ))
}

#[derive(Deserialize)]
pub(crate) struct Current {
    broadcast_id: Option<String>,
}

/// Load editable metadata for a linked channel or a selected YouTube broadcast.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info/{channel_id}", tag = "stream-info",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), ("channel_id" = Uuid, Path),
           ("broadcast_id" = Option<String>, Query)),
    responses((status = OK, body = Metadata), (status = CONFLICT, body = ErrorBody)))]
pub(crate) async fn current(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl, ScopeStreamInfoWrite>,
    Path(path): Path<(Uuid, Uuid, Uuid)>,
    Query(query): Query<Current>,
) -> ApiResult<Json<Metadata>> {
    let access = access.into_access();
    state.limits.outbound(access.workspace.user.id()).await?;
    let (_, _, channel) = path;
    let channel = destination(&state, access.switcher.id, channel).await?;
    Ok(Json(
        state
            .control()
            .current_stream_info(&providers(&state), &channel, query.broadcast_id.as_deref())
            .await
            .map_err(api_error)?,
    ))
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct CategorySearch {
    query: String,
    channel_ids: Vec<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct CategoryResult {
    channel_id: Uuid,
    categories: Vec<Category>,
    error: Option<&'static str>,
}

/// Search categories across selected linked channels.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info/categories", tag = "stream-info",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = CategorySearch,
    responses((status = OK, body = Vec<CategoryResult>), (status = BAD_REQUEST, body = ErrorBody)))]
pub(crate) async fn categories(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl, ScopeStreamInfoWrite>,
    Json(search): Json<CategorySearch>,
) -> ApiResult<Json<Vec<CategoryResult>>> {
    let access = access.into_access();
    state.limits.outbound(access.workspace.user.id()).await?;
    let query = search.query.trim();
    if query.chars().count() > 100 {
        return Err(api_error(Error::Invalid(
            "Category search is limited to 100 characters",
        )));
    }
    let mut ids = HashSet::new();
    if search.channel_ids.is_empty()
        || search.channel_ids.len() > 32
        || search.channel_ids.iter().any(|id| !ids.insert(*id))
    {
        return Err(api_error(Error::TooMany));
    }
    let channels = db::stream_info::destinations(&state.db, access.switcher.id).await?;
    let control = state.control();
    let providers = providers(&state);
    Ok(Json(
        stream::iter(search.channel_ids.into_iter().map(|channel_id| {
            let channel = channels.iter().find(|channel| channel.id == channel_id);
            let control = &control;
            let providers = &providers;
            async move {
                let result = match channel {
                    Some(channel) => control.stream_categories(providers, channel, query).await,
                    None => Err(Error::NotLinked),
                };
                match result {
                    Ok(categories) => CategoryResult {
                        channel_id,
                        categories,
                        error: None,
                    },
                    Err(error) => CategoryResult {
                        channel_id,
                        categories: Vec::new(),
                        error: Some(error.details().0),
                    },
                }
            }
        }))
        .buffered(4)
        .collect()
        .await,
    ))
}

#[derive(Deserialize)]
pub(crate) struct BroadcastQuery {
    status: Option<String>,
    page_token: Option<String>,
}

/// List upcoming (default) or active broadcasts owned by the linked YouTube channel.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info/{channel_id}/broadcasts", tag = "stream-info",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), ("channel_id" = Uuid, Path),
           ("status" = Option<String>, Query), ("page_token" = Option<String>, Query)),
    responses((status = OK, body = BroadcastPage), (status = CONFLICT, body = ErrorBody)))]
pub(crate) async fn broadcasts(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl, ScopeStreamInfoWrite>,
    Path(path): Path<(Uuid, Uuid, Uuid)>,
    Query(query): Query<BroadcastQuery>,
) -> ApiResult<Json<BroadcastPage>> {
    let access = access.into_access();
    state.limits.outbound(access.workspace.user.id()).await?;
    let (_, _, channel) = path;
    let channel = destination(&state, access.switcher.id, channel).await?;
    Ok(Json(
        state
            .control()
            .upcoming_broadcasts(
                &providers(&state),
                &channel,
                query.status.as_deref().unwrap_or("upcoming"),
                query.page_token.as_deref(),
            )
            .await
            .map_err(api_error)?,
    ))
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct PresetFields {
    fields: Fields,
    categories: PresetCategories,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct PresetCategories {
    twitch: Option<String>,
    kick: Option<String>,
    youtube: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PresetInput {
    name: String,
    values: PresetFields,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct PresetDto {
    id: Uuid,
    name: String,
    values: PresetFields,
}

fn preset_dto(row: db::stream_info::Preset) -> ApiResult<PresetDto> {
    let values = serde_json::from_value(row.fields).map_err(|error| {
        tracing::error!(%error, preset_id = %row.id, "Could not decode stream info preset");
        ApiError::internal()
    })?;
    Ok(PresetDto {
        id: row.id,
        name: row.name,
        values,
    })
}

async fn save_preset(
    state: &ApiState,
    switcher: Uuid,
    id: Option<Uuid>,
    input: PresetInput,
) -> ApiResult<Json<PresetDto>> {
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "invalid_name",
            "Enter a preset name of up to 80 characters",
        ));
    }
    let values = serde_json::to_value(input.values).map_err(|_| ApiError::internal())?;
    let row = db::stream_info::save_preset(&state.db, switcher, id, name, values)
        .await
        .map_err(|error| {
            if error.is_unique_violation() {
                ApiError::conflict(
                    "preset_name_taken",
                    "A preset with this name already exists",
                )
            } else {
                error.into()
            }
        })?
        .ok_or_else(|| ApiError::not_found("Preset not found"))?;
    Ok(Json(preset_dto(row)?))
}

/// List saved presets without applying them.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info/presets", tag = "stream-info",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses((status = OK, body = Vec<PresetDto>), (status = FORBIDDEN, body = ErrorBody)))]
pub(crate) async fn list_presets(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl, ScopeStreamInfoWrite>,
) -> ApiResult<Json<Vec<PresetDto>>> {
    let presets = db::stream_info::presets(&state.db, access.into_access().switcher.id).await?;
    Ok(Json(
        presets
            .into_iter()
            .map(preset_dto)
            .collect::<ApiResult<_>>()?,
    ))
}

/// Save an editor preset for this switcher.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info/presets", tag = "stream-info",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = PresetInput,
    responses((status = OK, body = PresetDto), (status = CONFLICT, body = ErrorBody)))]
pub(crate) async fn create_preset(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl, ScopeStreamInfoWrite>,
    Json(input): Json<PresetInput>,
) -> ApiResult<Json<PresetDto>> {
    save_preset(&state, access.into_access().switcher.id, None, input).await
}

/// Replace a saved editor preset.
#[utoipa::path(put, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info/presets/{preset_id}", tag = "stream-info",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), ("preset_id" = Uuid, Path)),
    request_body = PresetInput,
    responses((status = OK, body = PresetDto), (status = NOT_FOUND, body = ErrorBody)))]
pub(crate) async fn replace_preset(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl, ScopeStreamInfoWrite>,
    Path(path): Path<(Uuid, Uuid, Uuid)>,
    Json(input): Json<PresetInput>,
) -> ApiResult<Json<PresetDto>> {
    let (_, _, preset) = path;
    save_preset(
        &state,
        access.into_access().switcher.id,
        Some(preset),
        input,
    )
    .await
}

/// Delete a saved editor preset.
#[utoipa::path(delete, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info/presets/{preset_id}", tag = "stream-info",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), ("preset_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = ErrorBody)))]
pub(crate) async fn delete_preset(
    State(state): State<ApiState>,
    access: SwitcherAuthorized<SwitcherControl, ScopeStreamInfoWrite>,
    Path(path): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let (_, _, preset) = path;
    if !db::stream_info::delete_preset(&state.db, access.into_access().switcher.id, preset).await? {
        return Err(ApiError::not_found("Preset not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}
