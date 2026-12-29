use axum::{Json, extract::State, http::StatusCode};
use control::{AitumError, AitumStream};
use futures_util::{StreamExt, stream};
use obs_actions::aitum::{OutputStats, find_destination};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    app::ApiState,
    permissions::{
        ScopeSwitchersControl, ScopeSwitchersRead, SwitcherAuthorized, SwitcherControl,
        SwitcherManage, SwitcherView,
    },
    routes::{ApiError, ApiResult, ErrorBody, feed::control_error, switchers::SwitcherDto},
};

pub fn router() -> OpenApiRouter<ApiState> {
    OpenApiRouter::new()
        .routes(routes!(set_enabled))
        .routes(routes!(destinations, set_destination))
        .routes(routes!(set_stream))
}

#[derive(Deserialize, ToSchema)]
struct SetEnabled {
    enabled: bool,
}

#[utoipa::path(put, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/aitum", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SetEnabled,
    responses((status = OK, body = SwitcherDto)))]
async fn set_enabled(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(request): Json<SetEnabled>,
) -> ApiResult<Json<SwitcherDto>> {
    let id = authorized.into_access().switcher.id;
    let switcher = db::switchers::set_aitum_enabled(&state.db, id, request.enabled).await?;
    state.notify_config(id).await;
    Ok(Json(switcher.into()))
}

#[derive(Serialize, ToSchema)]
pub(crate) struct Destinations {
    version: Option<String>,
    outputs: Vec<Destination>,
}

#[derive(Serialize, ToSchema)]
struct Destination {
    name: String,
    vertical: bool,
    enabled: bool,
    active: Option<bool>,
    stats: Option<OutputStats>,
}

#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/aitum/destinations", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses((status = OK, body = Destinations), (status = NOT_FOUND, body = ErrorBody)))]
pub(crate) async fn destinations(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
) -> ApiResult<Json<Destinations>> {
    let switcher = authorized.into_access().switcher;
    require_enabled(switcher.aitum_enabled)?;
    let control = state.control();
    let obs = control
        .connected_obs(switcher.id)
        .await
        .map_err(control_error)?;
    let version = match obs.aitum_version().await {
        Ok(version) => version,
        Err(obs_actions::Error::ObsResponseError { code: 600, .. }) => {
            return Ok(Json(Destinations {
                version: None,
                outputs: Vec::new(),
            }));
        }
        Err(error) => return Err(control_error(error.into())),
    };
    let outputs = obs
        .aitum_destinations()
        .await
        .map_err(|error| control_error(error.into()))?;
    let status = control.status(switcher.id).await;
    let outputs = stream::iter(outputs)
        .map(|output| {
            let obs = &obs;
            let switcher = &switcher;
            let status = &status;
            async move {
                let observed = status.as_ref()
                    .and_then(|status| status.aitum_outputs.get(&output.name).copied());
                let (stats, active) = match obs.aitum_output_stats(&output).await {
                    Ok(Some(stats)) => {
                        let active = Some(stats.output_active);
                        (Some(stats), active)
                    }
                    // Older Vertical Canvas releases may not expose a named output.
                    Ok(None) => (None, (!output.vertical).then_some(false)),
                    Err(error) => {
                        tracing::debug!(%error, output = %output.name, "Couldn't read Aitum output stats");
                        (None, observed)
                    }
                };
                Destination {
                    enabled: switcher.aitum_destinations.contains(&output.name),
                    name: output.name,
                    vertical: output.vertical,
                    active,
                    stats,
                }
            }
        })
        .buffered(8)
        .collect()
        .await;
    Ok(Json(Destinations {
        version: Some(version),
        outputs,
    }))
}

#[derive(Deserialize, ToSchema)]
struct SetDestination {
    name: String,
    enabled: bool,
}

#[utoipa::path(put, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/aitum/destinations", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SetDestination,
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = ErrorBody)))]
async fn set_destination(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(request): Json<SetDestination>,
) -> ApiResult<StatusCode> {
    let switcher = authorized.into_access().switcher;
    require_enabled(switcher.aitum_enabled)?;
    let name = if request.enabled {
        let obs = state
            .control()
            .connected_obs(switcher.id)
            .await
            .map_err(control_error)?;
        let destinations = obs
            .aitum_destinations()
            .await
            .map_err(|error| control_error(error.into()))?;
        find_destination(&destinations, &request.name)
            .ok_or_else(|| aitum_error(AitumError::NotFound))?
            .name
            .clone()
    } else {
        request.name
    };
    db::switchers::set_aitum_destination(&state.db, switcher.id, &name, request.enabled)
        .await?
        .ok_or_else(|| aitum_error(AitumError::NotEnabled))?;
    state.notify_config(switcher.id).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct SetStream {
    name: String,
    active: bool,
}

#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/aitum/stream", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SetStream,
    responses((status = NO_CONTENT), (status = ACCEPTED, description = "Aitum accepted the start but the output is not confirmed active"), (status = CONFLICT, body = ErrorBody)))]
pub(crate) async fn set_stream(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl, ScopeSwitchersControl>,
    Json(request): Json<SetStream>,
) -> ApiResult<StatusCode> {
    let switcher = authorized.into_access().switcher;
    require_enabled(switcher.aitum_enabled)?;
    let outcome = state
        .control()
        .aitum_stream(switcher.id, &request.name, request.active)
        .await
        .map_err(aitum_error)?;
    Ok(match outcome {
        AitumStream::Requested(_) => StatusCode::NO_CONTENT,
        AitumStream::StartUnconfirmed => StatusCode::ACCEPTED,
    })
}

fn require_enabled(enabled: bool) -> ApiResult<()> {
    enabled
        .then_some(())
        .ok_or_else(|| aitum_error(AitumError::NotEnabled))
}

fn aitum_error(error: AitumError) -> ApiError {
    match error {
        AitumError::Control(error) => control_error(error),
        AitumError::NotEnabled => ApiError::new(
            StatusCode::NOT_FOUND,
            "aitum_not_enabled",
            error.to_string(),
        ),
        AitumError::NotFound => ApiError::new(
            StatusCode::NOT_FOUND,
            "aitum_destination_not_found",
            error.to_string(),
        ),
        AitumError::DestinationDisabled => ApiError::new(
            StatusCode::CONFLICT,
            "aitum_destination_disabled",
            error.to_string(),
        ),
        AitumError::Refused(_) => {
            ApiError::new(StatusCode::BAD_GATEWAY, "aitum_refused", error.to_string())
        }
    }
}
