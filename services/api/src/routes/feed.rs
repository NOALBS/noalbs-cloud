//! Live data and remote control for a switcher: the server-sent event feed,
//! the activity log, and OBS actions relayed through obs-link.

use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_nats::jetstream::{
    consumer::{DeliverPolicy, pull},
    kv::Operation,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use db::connect::ConnectAccess;
use futures_util::{Stream, StreamExt, stream};
use live::{BelaboxRefusal, EventDetail, MoblinRefusal, SwitcherEvent};
use obs_actions::{
    ObsClient, SceneSource,
    inputs::{EditableKind, Invalid, SourceSettings},
    placement::{self, Crop, Placement},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::ApiState,
    permissions::{
        OAuthPrincipal, ScopeSwitchersControl, ScopeSwitchersRead, SwitcherAuthorized,
        SwitcherControl, SwitcherManage, SwitcherView, Via, WorkspaceAccess, user_display_name,
    },
    routes::{ApiError, ApiResult, ErrorBody},
    screenshots::{self, Announce},
};

pub fn router() -> OpenApiRouter<ApiState> {
    OpenApiRouter::new()
        .routes(routes!(live_feed))
        .routes(routes!(list_events))
        .routes(routes!(obs_scenes))
        .routes(routes!(obs_sources))
        .routes(routes!(set_source))
        .routes(routes!(move_source))
        .routes(routes!(remove_source))
        .routes(routes!(existing_sources))
        .routes(routes!(add_existing_source))
        .routes(routes!(duplicate_source))
        .routes(routes!(scene_layout))
        .routes(routes!(create_scene))
        .routes(routes!(remove_scene))
        .routes(routes!(place_source))
        .routes(routes!(obs_source_kinds))
        .routes(routes!(obs_input, edit_source))
        .routes(routes!(create_source))
        .routes(routes!(obs_audio))
        .routes(routes!(set_input_muted))
        .routes(routes!(set_input_volume))
        .routes(routes!(audio_feed))
        .routes(routes!(obs_screenshot))
        .routes(routes!(preview_watchers))
        .routes(routes!(obs_stats))
        .routes(routes!(switch_scene))
        .routes(routes!(obs_transitions))
        .routes(routes!(set_streaming))
        .routes(routes!(set_recording))
        .routes(routes!(fix_feed))
        .routes(routes!(reload_source))
        .routes(routes!(reload_browser_sources))
        .routes(routes!(set_auto_switch))
}

const DEFAULT_EVENTS: i64 = 50;
const MAX_EVENTS: i64 = 200;

fn nats_error(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(%error, "NATS operation failed");
    ApiError::internal()
}

#[derive(Clone, Copy)]
pub(super) enum ConnectVisibility {
    Full,
    WithoutPrograms,
    Hidden,
}

impl ConnectVisibility {
    pub(super) async fn for_request(
        state: &ApiState,
        access: &WorkspaceAccess,
        permission: ConnectAccess,
    ) -> ApiResult<Self> {
        if access.oauth.is_some() {
            return Ok(Self::Hidden);
        }
        Ok(Self::for_cookie(
            permission,
            screenshots::viewer_for(state, access).await?,
        ))
    }

    pub(super) fn for_cookie(permission: ConnectAccess, viewer: screenshots::Viewer) -> Self {
        if screenshots::connect_allowed(permission, viewer) {
            Self::Full
        } else {
            Self::WithoutPrograms
        }
    }

    pub(super) fn redact_status(self, status: &mut live::SwitcherStatus) {
        match self {
            Self::Full => {}
            Self::WithoutPrograms => {
                if let Some(pc) = &mut status.pc {
                    pc.programs.clear();
                }
            }
            Self::Hidden => status.pc = None,
        }
    }

    pub(super) fn redact_event(self, event: &mut SwitcherEvent) {
        if !matches!(self, Self::Full) {
            event.detail.redact_program_details();
        }
    }
}

fn status_event(value: Option<&[u8]>, visibility: ConnectVisibility) -> Event {
    Event::default()
        .event("status")
        .data(status_data(value, visibility))
}

fn status_data(value: Option<&[u8]>, visibility: ConnectVisibility) -> String {
    value.map_or_else(
        || "null".to_owned(),
        |bytes| {
            if matches!(visibility, ConnectVisibility::Full) {
                return String::from_utf8_lossy(bytes).into_owned();
            }
            serde_json::from_slice::<live::SwitcherStatus>(bytes)
                .ok()
                .map(|mut status| {
                    visibility.redact_status(&mut status);
                    serde_json::to_string(&status).unwrap_or_else(|_| "null".into())
                })
                .unwrap_or_else(|| "null".into())
        },
    )
}

fn activity_event(bytes: &[u8], visibility: ConnectVisibility) -> Option<Event> {
    if matches!(visibility, ConnectVisibility::Full) {
        return Some(
            Event::default()
                .event("event")
                .data(String::from_utf8_lossy(bytes)),
        );
    }
    let mut event = serde_json::from_slice::<SwitcherEvent>(bytes).ok()?;
    visibility.redact_event(&mut event);
    Some(
        Event::default()
            .event("event")
            .data(serde_json::to_string(&event).ok()?),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{ConnectVisibility, status_data};
    use crate::screenshots::{self, Viewer};
    use common::programs::{Program, ProgramStatus};
    use live::{PcObsState, PcStatus, SwitcherEvent, SwitcherStatus};
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::test]
    async fn oauth_stream_ends_after_repeated_failed_rechecks() {
        use std::time::Duration;

        let db = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://noalbs@127.0.0.1:1/noalbs")
            .unwrap();
        let oauth = crate::permissions::OAuthPrincipal {
            token_id: Uuid::new_v4(),
            expires_at: chrono::Utc::now(),
            grant_id: Uuid::new_v4(),
            app_id: Uuid::new_v4(),
            app_name: "App".into(),
            workspace_id: Uuid::new_v4(),
            scopes: Vec::new(),
            all_switchers: true,
            switcher_ids: Vec::new(),
        };
        let started = tokio::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(10),
            super::oauth_sse_stop_signal(db, Some(oauth), Uuid::new_v4()),
        )
        .await
        .expect("stream should end once rechecks keep failing");
        assert!(
            started.elapsed() >= super::OAUTH_SSE_RECHECK * super::OAUTH_SSE_MAX_FAILED_RECHECKS
        );
    }

    #[test]
    fn status_feed_hides_programs_from_members_but_keeps_them_for_owners() {
        let mut status = SwitcherStatus::connected(false);
        status.pc = Some(PcStatus {
            device_id: None,
            device_name: Some("Studio PC".into()),
            obs: PcObsState::Connected,
            obs_version: None,
            programs: vec![ProgramStatus {
                program: Program {
                    id: Uuid::new_v4(),
                    name: "Streamer.bot".into(),
                    path: PathBuf::from("/home/kate/Streamer.bot"),
                    args: vec!["600".into()],
                    start_with_obs: false,
                    stop_with_obs: false,
                    close_when_idle: false,
                    added_from_dashboard_by: None,
                },
                running: true,
            }],
        });
        let bytes = serde_json::to_vec(&status).unwrap();

        let member_can_view =
            screenshots::connect_allowed(db::connect::ConnectAccess::Owners, Viewer::Operator);
        let member_status: serde_json::Value = serde_json::from_str(&status_data(
            Some(&bytes),
            if member_can_view {
                ConnectVisibility::Full
            } else {
                ConnectVisibility::WithoutPrograms
            },
        ))
        .unwrap();
        assert_eq!(member_status["pc"]["programs"], json!([]));

        let owner_can_view =
            screenshots::connect_allowed(db::connect::ConnectAccess::Owners, Viewer::Owner);
        let owner_status: serde_json::Value = serde_json::from_str(&status_data(
            Some(&bytes),
            if owner_can_view {
                ConnectVisibility::Full
            } else {
                ConnectVisibility::WithoutPrograms
            },
        ))
        .unwrap();
        assert_eq!(owner_status["pc"]["programs"].as_array().unwrap().len(), 1);
        assert_eq!(
            owner_status["pc"]["programs"][0]["program"]["path"],
            "/home/kate/Streamer.bot"
        );
        let bearer_status: serde_json::Value =
            serde_json::from_str(&status_data(Some(&bytes), ConnectVisibility::Hidden)).unwrap();
        assert!(bearer_status.get("pc").is_none());
        assert_eq!(bearer_status["browser_source"], true);
        assert_eq!(status_data(None, ConnectVisibility::Hidden), "null");
        assert_eq!(
            status_data(Some(b"invalid"), ConnectVisibility::Hidden),
            "null"
        );
    }

    #[test]
    fn connect_program_event_hides_private_details_without_changing_the_actor() {
        let original: SwitcherEvent = serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "created_at": "2026-09-01T20:00:00Z",
            "kind": "connect_program_command",
            "data": {
                "action": "started",
                "program": {
                    "id": Uuid::new_v4(), "name": "Helper", "path": "/home/user/helper",
                    "args": ["private"], "start_with_obs": true,
                    "added_from_dashboard_by": "Installer"
                },
                "by": "Streamer (Web)"
            }
        }))
        .unwrap();
        for visibility in [
            ConnectVisibility::Full,
            ConnectVisibility::WithoutPrograms,
            ConnectVisibility::Hidden,
        ] {
            let mut event = original.clone();
            visibility.redact_event(&mut event);
            let json = serde_json::to_value(event).unwrap();
            assert_eq!(json["data"]["by"], "Streamer (Web)");
            if matches!(visibility, ConnectVisibility::Full) {
                assert_eq!(json, serde_json::to_value(&original).unwrap());
            } else {
                let program = &json["data"]["program"];
                assert!(program.get("path").is_none());
                assert_eq!(program["args"], json!([]));
                assert!(program.get("start_with_obs").is_none());
                assert!(program.get("added_from_dashboard_by").is_none());
            }
        }
    }
}

/// A device's status event (`belabox`, `moblin`): its KV value, or `null`.
fn device_event(name: &'static str, value: Option<&[u8]>) -> Event {
    let data = value.map_or_else(
        || "null".to_owned(),
        |bytes| String::from_utf8_lossy(bytes).into_owned(),
    );
    Event::default().event(name).data(data)
}

/// Watches a device's status bucket as `name` events.
fn device_updates(
    name: &'static str,
    watch: async_nats::jetstream::kv::Watch,
) -> impl Stream<Item = Event> {
    watch.filter_map(move |entry| async move {
        match entry {
            Ok(entry) if entry.operation == Operation::Put => {
                Some(device_event(name, Some(&entry.value)))
            }
            Ok(_) => Some(device_event(name, None)),
            Err(error) => {
                tracing::warn!(%error, name, "Device status watch failed");
                None
            }
        }
    })
}

/// Live status, stats and activity for a switcher, as server-sent events.
///
/// - `status`: a `SwitcherStatus`, or `null` while no browser source is connected.
///   Sent first, then on every change.
/// - `belabox`: a `BelaboxStatus`, or `null` while no BELABOX link runs (no remote
///   key, or no browser source). Sent second, then on every change (about once a
///   second while the BELABOX is online).
/// - `moblin`: a `MoblinStatus`, or `null` while no Moblin is connected. Sent
///   third, then on every change.
/// - `stats`: a `StatsSample` per second; the last two minutes are replayed first.
/// - `event`: a `SwitcherEvent` as it happens.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/live", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses(
        (status = OK, description = "Server-sent events", content_type = "text/event-stream"),
        (status = FORBIDDEN, body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "Too Many Requests: `rate_limited` when the request exceeded a request budget (wait for `Retry-After`), or `too_many_streams` when the OAuth app's grant or user already holds the most live streams allowed (close one first).", body = ErrorBody),
    ))]
pub(crate) async fn live_feed(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let access = authorized.into_access();
    let slot = oauth_stream_slot(&state, &access.workspace)?;
    let visibility =
        ConnectVisibility::for_request(&state, &access.workspace, access.switcher.connect_programs)
            .await?;
    let switcher_id = access.switcher.id;
    let key = live::status_key(switcher_id);

    // Before anything is opened on this connection, so a reconnection after is seen.
    let mut nats_connections = state.nats_connections.clone();
    nats_connections.borrow_and_update();

    // Subscribe before reading the current status, so no change slips through.
    let status_updates = state.stores.status.watch(&key).await.map_err(nats_error)?;
    let belabox_updates = state.stores.belabox.watch(&key).await.map_err(nats_error)?;
    let moblin_updates = state.stores.moblin.watch(&key).await.map_err(nats_error)?;
    let events = state
        .nats
        .subscribe(live::event_subject(switcher_id))
        .await
        .map_err(nats_error)?;
    let current_status = state.stores.status.get(&key).await.map_err(nats_error)?;
    let current_belabox = state.stores.belabox.get(&key).await.map_err(nats_error)?;
    let current_moblin = state.stores.moblin.get(&key).await.map_err(nats_error)?;
    let stats = state
        .stores
        .stats
        .create_consumer(pull::OrderedConfig {
            filter_subject: live::stats_subject(switcher_id),
            deliver_policy: DeliverPolicy::ByStartTime {
                start_time: time::OffsetDateTime::now_utc() - live::STATS_RETENTION,
            },
            ..Default::default()
        })
        .await
        .map_err(nats_error)?
        .messages()
        .await
        .map_err(nats_error)?;

    let obs_connected = Arc::new(AtomicBool::new(live::stats_come_with_obs(
        current_status.as_deref(),
    )));
    let connected = obs_connected.clone();
    let status_updates = status_updates.filter_map(move |entry| {
        let connected = connected.clone();
        async move {
            match entry {
                Ok(entry) if entry.operation == Operation::Put => {
                    connected.store(
                        live::stats_come_with_obs(Some(&entry.value)),
                        Ordering::Relaxed,
                    );
                    Some(status_event(Some(&entry.value), visibility))
                }
                // Deleted on disconnect, or expired because obs-link stopped.
                Ok(_) => {
                    connected.store(false, Ordering::Relaxed);
                    Some(status_event(None, visibility))
                }
                Err(error) => {
                    tracing::warn!(%error, "Status watch failed");
                    None
                }
            }
        }
    });
    // Without an OBS nothing fetches the stream servers' stats: ask obs-link to, now and
    // then until the viewer leaves (the stream is dropped with the response).
    let nats = state.nats.clone();
    let stats_demand = stream::unfold(
        tokio::time::interval(live::STATS_DEMAND_INTERVAL),
        move |mut interval| {
            let nats = nats.clone();
            let obs_connected = obs_connected.clone();
            async move {
                interval.tick().await;
                if !obs_connected.load(Ordering::Relaxed) {
                    let subject = live::stats_demand_subject(switcher_id);
                    if let Err(error) = nats.publish(subject, Bytes::new()).await {
                        tracing::warn!(%error, "Couldn't ask for stream server stats");
                    }
                }
                Some(((), interval))
            }
        },
    )
    .filter_map(|()| async { None::<Event> });
    let device_updates = stream::select(
        device_updates("belabox", belabox_updates),
        device_updates("moblin", moblin_updates),
    );
    let stats = stats.filter_map(|message| async move {
        let message = message.ok()?;
        Some(
            Event::default()
                .event("stats")
                .data(String::from_utf8_lossy(&message.payload)),
        )
    });
    let events = events
        .filter_map(move |message| async move { activity_event(&message.payload, visibility) });

    let initial = [
        status_event(current_status.as_deref(), visibility),
        device_event("belabox", current_belabox.as_deref()),
        device_event("moblin", current_moblin.as_deref()),
    ];
    // A NATS that restarted has forgotten the consumers behind this feed, which
    // would stay open and silent. Ending it has the browser open a new one.
    let reconnected = async move {
        if nats_connections.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    let feed = stream::iter(initial)
        .chain(stream::select(
            stream::select(status_updates, device_updates),
            stream::select(stream::select(stats, stats_demand), events),
        ))
        .take_until(reconnected)
        .map(Ok);

    let feed = feed.take_until(sse_stop_signal(
        state.stopping,
        state.db,
        access.workspace.oauth,
        switcher_id,
        slot,
    ));
    Ok(Sse::new(feed).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct EventsQuery {
    /// At most this many events (default 50, up to 200).
    pub limit: Option<i64>,
    /// Only events before this time, for paging back.
    pub before: Option<chrono::DateTime<chrono::Utc>>,
}

/// The activity feed, newest first.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/events", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), EventsQuery),
    responses((status = OK, body = Vec<SwitcherEvent>), (status = FORBIDDEN, body = ErrorBody)))]
pub(crate) async fn list_events(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
    Query(query): Query<EventsQuery>,
) -> ApiResult<Json<Vec<SwitcherEvent>>> {
    let access = authorized.into_access();
    let visibility =
        ConnectVisibility::for_request(&state, &access.workspace, access.switcher.connect_programs)
            .await?;
    let limit = query.limit.unwrap_or(DEFAULT_EVENTS).clamp(1, MAX_EVENTS);
    let rows =
        db::switcher_events::list(&state.db, access.switcher.id, query.before, limit).await?;

    Ok(Json(
        rows.into_iter()
            .filter_map(|row| {
                let mut event = SwitcherEvent {
                    id: row.id,
                    created_at: row.created_at,
                    detail: EventDetail::from_parts(&row.kind, row.data)?,
                };
                visibility.redact_event(&mut event);
                Some(event)
            })
            .collect(),
    ))
}

/// The switcher's OBS, for reading: 503 `obs_offline` unless it's connected.
async fn connected_obs(
    state: &ApiState,
    switcher_id: Uuid,
) -> ApiResult<ObsClient<async_nats::Client>> {
    state
        .control()
        .connected_obs(switcher_id)
        .await
        .map_err(control_error)
}

/// How a refused or failed OBS action is answered.
pub fn control_error(error: control::Error) -> ApiError {
    match error {
        control::Error::Paused => ApiError::forbidden(
            "plan_limit",
            "This switcher is paused: the workspace has more switchers than its plan includes.",
        ),
        control::Error::ObsOffline => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "obs_offline",
            "OBS isn't connected. Check that OBS is open with the browser source active.",
        ),
        control::Error::ObsRefused { code, comment } => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "obs_error",
            comment.unwrap_or_else(|| format!("OBS refused the request (code {code})")),
        ),
        control::Error::ObsUnreachable(error) => {
            tracing::warn!(%error, "OBS request failed");
            ApiError::new(
                StatusCode::GATEWAY_TIMEOUT,
                "obs_timeout",
                "OBS didn't answer. Try again in a moment.",
            )
        }
        control::Error::NoRefreshScene => ApiError::new(
            StatusCode::CONFLICT,
            "no_refresh_scene",
            "Pick a Refresh scene on the Scenes page first.",
        ),
        control::Error::AlreadyRefreshing => ApiError::new(
            StatusCode::CONFLICT,
            "already_refreshing",
            "The Refresh scene is already on air.",
        ),
        control::Error::Busy => ApiError::new(
            StatusCode::CONFLICT,
            "busy",
            "Another action is already running for this switcher. Try again in a few seconds.",
        ),
        control::Error::NoSceneIds => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "obs_error",
            "This OBS version doesn't report scene IDs. Update OBS to do this from here.",
        ),
        control::Error::SourceNotFound => ApiError::new(
            StatusCode::NOT_FOUND,
            "source_not_found",
            "That source isn't in the scene anymore. Reload the list.",
        ),
        control::Error::NotBrowserSource => ApiError::new(
            StatusCode::CONFLICT,
            "not_browser_source",
            "Only browser sources can be reloaded.",
        ),
        control::Error::LinkSource => ApiError::new(
            StatusCode::CONFLICT,
            "link_source",
            "This is NOALBS Cloud's own browser source: reloading it would drop the connection to OBS.",
        ),
        control::Error::NotEditable => ApiError::new(
            StatusCode::CONFLICT,
            "not_editable",
            "This kind of source can't be edited here. Change it in OBS.",
        ),
        control::Error::KindUnavailable => ApiError::new(
            StatusCode::CONFLICT,
            "kind_unavailable",
            "This OBS doesn't have that kind of source.",
        ),
        control::Error::InvalidSource(invalid) => {
            ApiError::bad_request("invalid_source", invalid_source_message(invalid))
        }
        control::Error::NotRemovable => ApiError::new(
            StatusCode::CONFLICT,
            "not_removable",
            "Groups, and what's in them, can only be removed in OBS.",
        ),
        control::Error::NotDuplicable => ApiError::new(
            StatusCode::CONFLICT,
            "not_duplicable",
            "Scenes and groups can't be duplicated here.",
        ),
        control::Error::InvalidPlacement(invalid) => {
            ApiError::bad_request("invalid_placement", invalid_placement_message(invalid))
        }
        control::Error::SceneNotFound => ApiError::new(
            StatusCode::NOT_FOUND,
            "scene_not_found",
            "That scene isn't in OBS anymore. Reload the list.",
        ),
        control::Error::SceneOnAir => ApiError::new(
            StatusCode::CONFLICT,
            "scene_on_air",
            "Switch to another scene first: the scene on air can't be removed.",
        ),
        control::Error::SceneInUse(role) => ApiError::new(
            StatusCode::CONFLICT,
            "scene_in_use",
            scene_in_use_message(role),
        ),
        control::Error::SceneInItself => {
            ApiError::bad_request("scene_in_itself", "A scene can't be added to itself.")
        }
        control::Error::NameTaken => ApiError::new(
            StatusCode::CONFLICT,
            "name_taken",
            "OBS already has a source or scene with that name.",
        ),
        control::Error::InputNotFound => ApiError::new(
            StatusCode::NOT_FOUND,
            "input_not_found",
            "OBS has no audio source by that name anymore. Reload the list.",
        ),
        control::Error::InvalidVolume => ApiError::bad_request(
            "invalid_volume",
            "The volume must be between -100 and 26 dB.",
        ),
        control::Error::NotStreaming => ApiError::new(
            StatusCode::CONFLICT,
            "not_streaming",
            "The switcher isn't streaming. Markers go on the running stream.",
        ),
        control::Error::InvalidMarker => ApiError::bad_request(
            "invalid_description",
            "A marker's description is at most 200 characters.",
        ),
        control::Error::BelaboxNotSetUp => ApiError::new(
            StatusCode::NOT_FOUND,
            "belabox_not_set_up",
            "BELABOX Cloud isn't set up for this switcher. Add your BELABOX remote secret URL in the switcher's settings.",
        ),
        control::Error::BelaboxUnreachable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "belabox_unreachable",
            "The BELABOX link isn't running. Check that OBS is open with the browser source active.",
        ),
        control::Error::BelaboxRefused(refusal) => belabox_refusal(refusal),
        control::Error::MoblinNotSetUp => ApiError::new(
            StatusCode::NOT_FOUND,
            "moblin_not_set_up",
            "Moblin isn't set up for this switcher. Set it up in the switcher's settings.",
        ),
        control::Error::MoblinUnreachable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "moblin_unreachable",
            "Moblin isn't connected. Check its remote control settings (Streamer).",
        ),
        control::Error::MoblinRefused(refusal) => moblin_refusal(refusal),
        control::Error::Db(error) => error.into(),
    }
}

fn moblin_refusal(refusal: MoblinRefusal) -> ApiError {
    let (status, code, message) = match refusal {
        MoblinRefusal::NotConnected => (
            StatusCode::SERVICE_UNAVAILABLE,
            "moblin_unreachable",
            "Moblin isn't connected. Check its remote control settings (Streamer).",
        ),
        MoblinRefusal::Paused => (
            StatusCode::FORBIDDEN,
            "plan_limit",
            "This switcher is paused: the workspace has more switchers than its plan includes.",
        ),
        MoblinRefusal::AlreadyStreaming => (
            StatusCode::CONFLICT,
            "moblin_already_streaming",
            "Moblin is already live.",
        ),
        MoblinRefusal::NotStreaming => (
            StatusCode::CONFLICT,
            "moblin_not_streaming",
            "Moblin isn't live.",
        ),
        MoblinRefusal::UnknownScene => (
            StatusCode::NOT_FOUND,
            "unknown_scene",
            "Moblin has no such scene (anymore).",
        ),
        MoblinRefusal::UnknownZoomPreset => (
            StatusCode::NOT_FOUND,
            "unknown_zoom_preset",
            "Moblin has no such zoom preset (anymore).",
        ),
        MoblinRefusal::InvalidZoom => (
            StatusCode::BAD_REQUEST,
            "invalid_zoom",
            "The zoom must be between 0.5x and 100x.",
        ),
        MoblinRefusal::UnknownConnection => (
            StatusCode::NOT_FOUND,
            "unknown_connection",
            "Moblin has no such connection (anymore).",
        ),
        MoblinRefusal::LastConnection => (
            StatusCode::CONFLICT,
            "last_connection",
            "The last connection in use can't be turned off.",
        ),
        MoblinRefusal::InvalidPriority => (
            StatusCode::BAD_REQUEST,
            "invalid_priority",
            "The priority must be between 1 and 10.",
        ),
        MoblinRefusal::UnknownPreset => (
            StatusCode::NOT_FOUND,
            "unknown_preset",
            "Moblin has no such bitrate preset (anymore).",
        ),
        MoblinRefusal::Failed => (
            StatusCode::BAD_GATEWAY,
            "moblin_error",
            "Moblin refused the request.",
        ),
        MoblinRefusal::Timeout => (
            StatusCode::GATEWAY_TIMEOUT,
            "moblin_timeout",
            "Moblin didn't answer. Try again in a moment.",
        ),
    };
    ApiError::new(status, code, message)
}

fn belabox_refusal(refusal: BelaboxRefusal) -> ApiError {
    let (status, code, message) = match refusal {
        BelaboxRefusal::Connecting => (
            StatusCode::SERVICE_UNAVAILABLE,
            "belabox_connecting",
            "Still connecting to BELABOX Cloud. Try again in a moment.",
        ),
        BelaboxRefusal::InvalidKey => (
            StatusCode::CONFLICT,
            "belabox_invalid_key",
            "BELABOX Cloud refused the secret URL. Check it in the switcher's settings.",
        ),
        BelaboxRefusal::EncoderOffline => (
            StatusCode::SERVICE_UNAVAILABLE,
            "belabox_offline",
            "The BELABOX is offline. Check that it's on and connected to the internet.",
        ),
        BelaboxRefusal::NoConfig => (
            StatusCode::CONFLICT,
            "belabox_no_config",
            "The BELABOX has no stream settings yet. Start it once from its own page.",
        ),
        BelaboxRefusal::AlreadyStreaming => (
            StatusCode::CONFLICT,
            "belabox_already_streaming",
            "The BELABOX is already streaming.",
        ),
        BelaboxRefusal::NotStreaming => (
            StatusCode::CONFLICT,
            "belabox_not_streaming",
            "The BELABOX isn't streaming.",
        ),
        BelaboxRefusal::InvalidBitrate => (
            StatusCode::BAD_REQUEST,
            "invalid_bitrate",
            "The bitrate must be between 300 and 12000 kbps.",
        ),
        BelaboxRefusal::UnknownInterface => (
            StatusCode::NOT_FOUND,
            "unknown_interface",
            "The BELABOX has no such network interface (anymore).",
        ),
        BelaboxRefusal::LastInterface => (
            StatusCode::CONFLICT,
            "last_interface",
            "The last enabled network interface can't be turned off.",
        ),
        BelaboxRefusal::UnknownWifi => (
            StatusCode::NOT_FOUND,
            "unknown_wifi",
            "The BELABOX has no such WiFi adapter or network (anymore).",
        ),
        BelaboxRefusal::UnknownModem => (
            StatusCode::NOT_FOUND,
            "unknown_modem",
            "The BELABOX has no such modem, or it has no SIM card.",
        ),
        BelaboxRefusal::Streaming => (
            StatusCode::CONFLICT,
            "belabox_streaming",
            "Stream settings can't change while the BELABOX streams. Stop it first.",
        ),
        BelaboxRefusal::Invalid(field) => {
            return ApiError::bad_request(field.code(), format!("Invalid {field}."));
        }
    };
    ApiError::new(status, code, message)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsSceneDto {
    /// `null` on OBS versions that don't report scene UUIDs.
    pub uuid: Option<Uuid>,
    pub name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsScenesDto {
    pub current_scene_uuid: Option<Uuid>,
    pub current_scene_name: String,
    /// In the order OBS lists them, top first.
    pub scenes: Vec<ObsSceneDto>,
}

/// The scenes in the switcher's OBS.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/scenes", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses(
        (status = OK, body = ObsScenesDto),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
    ))]
pub(crate) async fn obs_scenes(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
) -> ApiResult<Json<ObsScenesDto>> {
    let obs = connected_obs(&state, authorized.into_access().switcher.id).await?;
    let mut list = obs
        .scene_list()
        .await
        .map_err(|error| control_error(error.into()))?;
    // obs-websocket lists scenes bottom first.
    list.scenes
        .sort_by(|a, b| b.scene_index.cmp(&a.scene_index));

    Ok(Json(ObsScenesDto {
        current_scene_uuid: list.current_program_scene_uuid,
        current_scene_name: list.current_program_scene_name,
        scenes: list
            .scenes
            .into_iter()
            .map(|scene| ObsSceneDto {
                uuid: scene.scene_uuid,
                name: scene.scene_name,
            })
            .collect(),
    }))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsSourceDto {
    /// The scene or group it sits in; send it back to show or hide it.
    pub parent: String,
    pub parent_is_group: bool,
    /// Unique within `parent`.
    pub item_id: i64,
    pub name: String,
    /// `null` on OBS versions that don't report source UUIDs.
    pub uuid: Option<Uuid>,
    /// The input's kind (e.g. `ffmpeg_source`); `null` for scenes and groups.
    pub input_kind: Option<String>,
    /// A nested scene (its items follow it, one level deeper).
    pub is_scene: bool,
    /// A group (its items follow it, one level deeper).
    pub is_group: bool,
    /// Shown (the eye in OBS's Sources dock).
    pub enabled: bool,
    /// 0 on the scene on air, 1 inside a nested scene or group, …
    pub depth: u32,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsSourcesDto {
    /// The scene on air.
    pub scene: String,
    /// Top first like OBS's Sources dock, each nested scene's or group's items
    /// right after it. A scene nested twice is only expanded the first time.
    pub sources: Vec<ObsSourceDto>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ObsSceneQuery {
    /// A scene to inspect instead of the one on air (e.g. an operator's cued preview scene).
    pub scene: Option<Uuid>,
}

/// Everything on the scene on air (or `scene`), nested scenes and groups included.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/sources", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), ObsSceneQuery),
    responses(
        (status = OK, body = ObsSourcesDto),
        (status = NOT_FOUND, description = "`scene_not_found`", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
    ))]
async fn obs_sources(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView>,
    Query(query): Query<ObsSceneQuery>,
) -> ApiResult<Json<ObsSourcesDto>> {
    let (scene, items) = state
        .control()
        .sources(authorized.into_access().switcher.id, query.scene)
        .await
        .map_err(control_error)?;

    Ok(Json(ObsSourcesDto {
        scene,
        sources: items
            .into_iter()
            .map(|item| ObsSourceDto {
                parent: item.parent,
                parent_is_group: item.parent_is_group,
                item_id: item.item_id,
                name: item.name,
                uuid: item.uuid,
                input_kind: item.input_kind,
                is_scene: item.is_scene,
                is_group: item.is_group,
                enabled: item.enabled,
                depth: item.depth,
            })
            .collect(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetSource {
    /// The source's `parent`, `parent_is_group` and `item_id` from the list.
    pub parent: String,
    #[serde(default)]
    pub parent_is_group: bool,
    pub item_id: i64,
    /// Show (`true`) or hide it.
    pub enabled: bool,
}

/// Show or hide a source, like `!source`.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/source", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SetSource,
    responses(
        (status = NO_CONTENT, description = "Done (or it already was)"),
        (status = NOT_FOUND, description = "`source_not_found`: it's gone from that scene", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn set_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl>,
    Json(request): Json<SetSource>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .set_source_enabled(
            access.switcher.id,
            &request.parent,
            request.parent_is_group,
            request.item_id,
            request.enabled,
            &by,
        )
        .await
        .map_err(control_error)?;

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MoveSource {
    /// The source's `parent`, `parent_is_group` and `item_id` from the list.
    pub parent: String,
    #[serde(default)]
    pub parent_is_group: bool,
    pub item_id: i64,
    /// Where to, among the items of its scene or group, counted from the top
    /// (0: drawn over all the others); past the end means the bottom.
    pub position: usize,
}

/// Move a source to another place in its scene or group, like dragging it in
/// OBS's Sources dock. Not logged in the activity feed: arranging sends many.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/source/move", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = MoveSource,
    responses(
        (status = NO_CONTENT, description = "Moved (or already there)"),
        (status = NOT_FOUND, description = "`source_not_found`: it's gone from that scene", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn move_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl>,
    Json(request): Json<MoveSource>,
) -> ApiResult<StatusCode> {
    state
        .control()
        .move_source(
            authorized.into_access().switcher.id,
            &request.parent,
            request.parent_is_group,
            request.item_id,
            request.position,
        )
        .await
        .map_err(control_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RemoveSource {
    /// The source's `parent`, `parent_is_group` and `item_id` from the list.
    pub parent: String,
    #[serde(default)]
    pub parent_is_group: bool,
    pub item_id: i64,
}

/// Remove a source from its scene, as OBS's Sources dock does: OBS deletes it
/// once no scene uses it. Groups and what's in them stay (`not_removable`).
/// Logged in the activity feed. Members who manage switchers only.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/source/remove", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = RemoveSource,
    responses(
        (status = NO_CONTENT, description = "Removed"),
        (status = NOT_FOUND, description = "`source_not_found`: it's gone from that scene", body = ErrorBody),
        (status = CONFLICT, description = "`not_removable`: a group, or in one", body = ErrorBody),
        (status = FORBIDDEN, description = "`members_only`: NOALBS support", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn remove_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(request): Json<RemoveSource>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .remove_source(
            access.switcher.id,
            &request.parent,
            request.parent_is_group,
            request.item_id,
            &by,
        )
        .await
        .map_err(control_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ExistingSourceDto {
    pub name: String,
    /// The input's kind (e.g. `ffmpeg_source`); `null` for scenes.
    pub input_kind: Option<String>,
    pub is_scene: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ExistingSourcesDto {
    /// Inputs by name (not the global audio devices), then scenes top first.
    pub sources: Vec<ExistingSourceDto>,
}

/// The sources OBS has that can be added to a scene again.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/existing-sources", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses(
        (status = OK, body = ExistingSourcesDto),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
    ))]
async fn existing_sources(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
) -> ApiResult<Json<ExistingSourcesDto>> {
    let sources = state
        .control()
        .existing_sources(authorized.into_access().switcher.id)
        .await
        .map_err(control_error)?;
    Ok(Json(ExistingSourcesDto {
        sources: sources
            .into_iter()
            .map(|source| ExistingSourceDto {
                name: source.name,
                input_kind: source.input_kind,
                is_scene: source.is_scene,
            })
            .collect(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AddExistingSource {
    /// The scene to add it to (not a group).
    pub scene: String,
    /// A source or scene OBS has.
    pub source: String,
    #[serde(default = "shown")]
    pub enabled: bool,
}

/// Add a source OBS already has (or a scene) to a scene, on top, like OBS's
/// "Add Existing": the same source, so a change to it shows in every scene.
/// Logged in the activity feed. Members who manage switchers only.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/scene-items", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = AddExistingSource,
    responses(
        (status = CREATED, body = SavedSourceDto),
        (status = BAD_REQUEST, description = "`scene_in_itself`", body = ErrorBody),
        (status = NOT_FOUND, description = "`source_not_found`", body = ErrorBody),
        (status = FORBIDDEN, description = "`members_only`: NOALBS support", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn add_existing_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(request): Json<AddExistingSource>,
) -> ApiResult<(StatusCode, Json<SavedSourceDto>)> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .add_existing_source(
            access.switcher.id,
            &request.scene,
            &request.source,
            request.enabled,
            &by,
        )
        .await
        .map_err(control_error)?;
    Ok((
        StatusCode::CREATED,
        Json(SavedSourceDto {
            name: request.source,
        }),
    ))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct DuplicateSource {
    /// The source's `parent`, `parent_is_group` and `item_id` from the list.
    pub parent: String,
    #[serde(default)]
    pub parent_is_group: bool,
    pub item_id: i64,
    /// The copy's name.
    pub name: String,
    /// The scene to put the copy in (not a group).
    pub scene: String,
    #[serde(default = "shown")]
    pub enabled: bool,
}

/// Duplicate a source, like OBS's Duplicate: a new source with a copy of its
/// settings, filters and placement, which changes on its own. Copied inside
/// OBS, so nothing of it is sent here. Scenes and groups aren't copied
/// (`not_duplicable`). Logged in the activity feed. Members who manage
/// switchers only.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/source/duplicate", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = DuplicateSource,
    responses(
        (status = CREATED, body = SavedSourceDto),
        (status = BAD_REQUEST, description = "`invalid_source`: the name", body = ErrorBody),
        (status = NOT_FOUND, description = "`source_not_found`", body = ErrorBody),
        (status = CONFLICT, description = "`name_taken`, or `not_duplicable`", body = ErrorBody),
        (status = FORBIDDEN, description = "`members_only`: NOALBS support", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn duplicate_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(request): Json<DuplicateSource>,
) -> ApiResult<(StatusCode, Json<SavedSourceDto>)> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let by = access.workspace.display_name(&state).await?;
    let name = state
        .control()
        .duplicate_source(
            access.switcher.id,
            &request.parent,
            request.parent_is_group,
            request.item_id,
            &request.name,
            &request.scene,
            request.enabled,
            &by,
        )
        .await
        .map_err(control_error)?;
    Ok((StatusCode::CREATED, Json(SavedSourceDto { name })))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct LayoutQuery {
    /// A source's `parent` and `parent_is_group` from the list.
    pub scene: String,
    #[serde(default)]
    pub group: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LayoutItemDto {
    /// The `item_id` of the list.
    pub item_id: i64,
    pub name: String,
    pub enabled: bool,
    /// Its box's top left and size, in canvas pixels (inside a group, the
    /// group's). 0 × 0 when OBS doesn't know its size yet (nothing playing).
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub crop: Crop,
    /// The source's own size, before crop and scaling; 0 × 0 while OBS doesn't
    /// know it (nothing playing).
    pub source_width: f64,
    pub source_height: f64,
    /// Degrees it's turned; the box is then only roughly where it shows.
    pub rotation: f64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SceneLayoutDto {
    /// The canvas every scene is laid out on, in pixels.
    pub canvas_width: u32,
    pub canvas_height: u32,
    /// Top first, like OBS's Sources dock (drawn over the ones after).
    pub items: Vec<LayoutItemDto>,
}

/// Where everything in a scene (or group) is on screen now.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/scene-layout", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), LayoutQuery),
    responses(
        (status = OK, body = SceneLayoutDto),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`: no such scene", body = ErrorBody),
    ))]
pub(crate) async fn scene_layout(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
    Query(query): Query<LayoutQuery>,
) -> ApiResult<Json<SceneLayoutDto>> {
    let layout = state
        .control()
        .scene_layout(
            authorized.into_access().switcher.id,
            &query.scene,
            query.group,
        )
        .await
        .map_err(control_error)?;
    Ok(Json(SceneLayoutDto {
        canvas_width: layout.canvas.0,
        canvas_height: layout.canvas.1,
        items: layout
            .items
            .into_iter()
            .map(|item| LayoutItemDto {
                item_id: item.item_id,
                name: item.name,
                enabled: item.enabled,
                x: item.placement.x,
                y: item.placement.y,
                width: item.placement.width,
                height: item.placement.height,
                source_width: item.placement.source_width,
                source_height: item.placement.source_height,
                crop: item.placement.crop,
                rotation: item.placement.rotation,
            })
            .collect(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct PlaceSource {
    /// The source's `parent`, `parent_is_group` and `item_id` from the list.
    pub parent: String,
    #[serde(default)]
    pub parent_is_group: bool,
    pub item_id: i64,
    pub placement: Placement,
}

/// Move or size a source on screen: a preset, or an exact box. Logged in the
/// activity feed.
#[utoipa::path(put, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/source/placement", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = PlaceSource,
    responses(
        (status = NO_CONTENT, description = "Placed"),
        (status = BAD_REQUEST, description = "`invalid_placement`", body = ErrorBody),
        (status = NOT_FOUND, description = "`source_not_found`", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn place_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl>,
    Json(request): Json<PlaceSource>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .place_source(
            access.switcher.id,
            &request.parent,
            request.parent_is_group,
            request.item_id,
            &request.placement,
            &by,
        )
        .await
        .map_err(control_error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// What's wrong with a placement, said to the person who set it.
fn invalid_placement_message(invalid: placement::Invalid) -> &'static str {
    match invalid {
        placement::Invalid::Size => "Pick a size from 5% to 100% of the screen.",
        placement::Invalid::Margin => "The margin is 0% to 25% of the screen.",
        placement::Invalid::Box => {
            "The box is 1 to 16384 pixels wide and high, within 16384 pixels of the screen."
        }
        placement::Invalid::Crop => "Crop is at most 16384 pixels a side.",
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateScene {
    pub name: String,
}

/// Add an empty scene to OBS. Logged in the activity feed. Members who manage
/// switchers only.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/scenes", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = CreateScene,
    responses(
        (status = CREATED, body = SavedSourceDto),
        (status = BAD_REQUEST, description = "`invalid_source`: the name", body = ErrorBody),
        (status = CONFLICT, description = "`name_taken`", body = ErrorBody),
        (status = FORBIDDEN, description = "`members_only`: NOALBS support", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
    ))]
async fn create_scene(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(request): Json<CreateScene>,
) -> ApiResult<(StatusCode, Json<SavedSourceDto>)> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let by = access.workspace.display_name(&state).await?;
    let name = state
        .control()
        .create_scene(access.switcher.id, &request.name, &by)
        .await
        .map_err(control_error)?;
    Ok((StatusCode::CREATED, Json(SavedSourceDto { name })))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RemoveScene {
    pub scene_uuid: Uuid,
}

/// Remove a scene from OBS, with what's on it: OBS deletes the sources no
/// other scene uses. Not the scene on air (`scene_on_air`), nor one the
/// switcher uses (`scene_in_use`). Logged in the activity feed. Members who
/// manage switchers only.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/scene/remove", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = RemoveScene,
    responses(
        (status = NO_CONTENT, description = "Removed"),
        (status = NOT_FOUND, description = "`scene_not_found`", body = ErrorBody),
        (status = CONFLICT, description = "`scene_on_air`, or `scene_in_use`", body = ErrorBody),
        (status = FORBIDDEN, description = "`members_only`: NOALBS support", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
    ))]
async fn remove_scene(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(request): Json<RemoveScene>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .remove_scene(access.switcher.id, request.scene_uuid, &by)
        .await
        .map_err(control_error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Why a scene can't be removed: the switcher uses it.
fn scene_in_use_message(role: control::SceneRole) -> &'static str {
    use control::SceneRole::*;
    match role {
        Live => {
            "NOALBS switches to this scene when the feed is good. Pick another LIVE scene on the Scenes page first."
        }
        Low => {
            "NOALBS switches to this scene when the bitrate is low. Pick another LOW scene on the Scenes page first."
        }
        Offline => {
            "NOALBS switches to this scene when the feed drops. Pick another BRB scene on the Scenes page first."
        }
        Starting => {
            "This is the switcher's Starting scene. Pick another one on the Scenes page first."
        }
        Ending => "This is the switcher's Ending scene. Pick another one on the Scenes page first.",
        Privacy => {
            "This is the switcher's Privacy scene. Pick another one on the Scenes page first."
        }
        Refresh => {
            "This is the switcher's Refresh scene. Pick another one on the Scenes page first."
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsSourceKindsDto {
    /// What can be added. VLC, IRL Source and Smooth Media Source need their plugin in OBS.
    pub kinds: Vec<EditableKind>,
}

/// The kinds of source that can be added to the switcher's OBS from here.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/source-kinds", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses(
        (status = OK, body = ObsSourceKindsDto),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
    ))]
async fn obs_source_kinds(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl>,
) -> ApiResult<Json<ObsSourceKindsDto>> {
    let kinds = state
        .control()
        .source_kinds(authorized.into_access().switcher.id)
        .await
        .map_err(control_error)?;
    Ok(Json(ObsSourceKindsDto { kinds }))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct InputQuery {
    /// The source's name.
    pub name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsInputDto {
    pub name: String,
    /// Its URL can hold a key: show it hidden. `null` when it plays a file
    /// on the OBS computer, which isn't shown here.
    pub settings: SourceSettings,
}

/// A source's settings, for editing. Members who manage
/// switchers only: what it plays can hold a key.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/input", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), InputQuery),
    responses(
        (status = OK, body = ObsInputDto),
        (status = NOT_FOUND, description = "`source_not_found`", body = ErrorBody),
        (status = CONFLICT, description = "`not_editable`: another kind of source", body = ErrorBody),
        (status = FORBIDDEN, description = "`members_only`: NOALBS support", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
    ))]
async fn obs_input(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Query(query): Query<InputQuery>,
) -> ApiResult<Json<ObsInputDto>> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let details = state
        .control()
        .source_details(access.switcher.id, &query.name)
        .await
        .map_err(control_error)?;
    Ok(Json(ObsInputDto {
        name: details.name,
        settings: details.settings,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateSource {
    /// The scene to add it to (not a group).
    pub scene: String,
    pub name: String,
    /// What it plays must be given.
    pub settings: SourceSettings,
    /// Shown right away (the default), or hidden until someone shows it.
    #[serde(default = "shown")]
    pub enabled: bool,
}

fn shown() -> bool {
    true
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditSource {
    /// Its name now.
    pub name: String,
    /// Its name after; the same to keep it.
    pub new_name: String,
    /// Of the source's kind. A `null` URL or playlist keeps what it plays.
    pub settings: SourceSettings,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SavedSourceDto {
    /// Its name, trimmed.
    pub name: String,
}

/// Add a source to a scene, on top. Logged in the
/// activity feed. Members who manage switchers only.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/inputs", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = CreateSource,
    responses(
        (status = CREATED, body = SavedSourceDto),
        (status = BAD_REQUEST, description = "`invalid_source`", body = ErrorBody),
        (status = CONFLICT, description = "`name_taken`", body = ErrorBody),
        (status = FORBIDDEN, description = "`members_only`: NOALBS support", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn create_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(request): Json<CreateSource>,
) -> ApiResult<(StatusCode, Json<SavedSourceDto>)> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let by = access.workspace.display_name(&state).await?;
    let name = state
        .control()
        .create_source(
            access.switcher.id,
            &request.scene,
            &request.name,
            &request.settings,
            request.enabled,
            &by,
        )
        .await
        .map_err(control_error)?;
    Ok((StatusCode::CREATED, Json(SavedSourceDto { name })))
}

/// Change a source's settings and name. Saving makes it
/// reload what it plays. Logged in the activity feed (without its URL).
/// Members who manage switchers only.
#[utoipa::path(put, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/input", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = EditSource,
    responses(
        (status = OK, body = SavedSourceDto),
        (status = BAD_REQUEST, description = "`invalid_source`", body = ErrorBody),
        (status = NOT_FOUND, description = "`source_not_found`", body = ErrorBody),
        (status = CONFLICT, description = "`name_taken`, or `not_editable`", body = ErrorBody),
        (status = FORBIDDEN, description = "`members_only`: NOALBS support", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn edit_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherManage>,
    Json(request): Json<EditSource>,
) -> ApiResult<Json<SavedSourceDto>> {
    let access = authorized.into_access();
    access.workspace.members_only()?;
    let by = access.workspace.display_name(&state).await?;
    let name = state
        .control()
        .edit_source(
            access.switcher.id,
            &request.name,
            &request.new_name,
            &request.settings,
            &by,
        )
        .await
        .map_err(control_error)?;
    Ok(Json(SavedSourceDto { name }))
}

/// What's wrong with a source, said to the person who made it.
fn invalid_source_message(invalid: Invalid) -> &'static str {
    match invalid {
        Invalid::Name => "Give the source a name of up to 256 characters.",
        Invalid::MissingUrl => "Enter what the source plays.",
        Invalid::StreamUrl => {
            "Enter a stream URL, like srt://, rtmp:// or https://. Files on the OBS computer can only be picked in OBS."
        }
        Invalid::WebUrl => {
            "Enter the full http:// or https:// address of the page. Files on the OBS computer can only be picked in OBS."
        }
        Invalid::Playlist => "A VLC source plays 1 to 50 URLs.",
        Invalid::Buffering => "Network buffering is 0 to 16 MB.",
        Invalid::ReconnectDelay => "The reconnect delay is 1 to 60 seconds.",
        Invalid::TargetBuffer => "The target buffer is 20 to 8,000 ms.",
        Invalid::InputFormat => {
            "The input format is letters, digits and underscores only, like mpegts."
        }
        Invalid::NetworkCaching => "Network caching is 100 to 60,000 ms.",
        Invalid::BrowserSize => "A browser source is 1 to 8192 pixels wide and high.",
        Invalid::BrowserFps => "A browser source's frame rate is 1 to 60.",
        Invalid::Css => "Custom CSS is at most 20,000 characters.",
        Invalid::Text => "A text source says at most 10,000 characters.",
        Invalid::FontFace => "A font's name is at most 128 characters.",
        Invalid::FontSize => "The font size is 1 to 1024.",
        Invalid::Color => "Pick a color.",
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsAudioInputDto {
    /// What mute requests and `AudioUpdate`s name it by.
    pub name: String,
    /// `null` for the global audio devices and on OBS versions before 30.
    pub uuid: Option<Uuid>,
    /// The input's kind (e.g. `ffmpeg_source`); `null` for the global devices.
    pub input_kind: Option<String>,
    /// A global audio device (OBS Settings → Audio), on every scene.
    pub global: bool,
    pub muted: bool,
    /// The fader, in dB (-100 all the way down).
    pub volume_db: f64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsAudioDto {
    /// The inspected scene (on air by default, or the requested `scene`).
    pub scene: String,
    /// Like OBS's Audio Mixer: the global devices, then the inputs with audio
    /// shown on the scene (nested scenes and groups included), each once.
    pub inputs: Vec<ObsAudioInputDto>,
}

/// The inputs on OBS's Audio Mixer for a scene (on air by default, or `scene`),
/// with their mute state.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/audio", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), ObsSceneQuery),
    responses(
        (status = OK, body = ObsAudioDto),
        (status = NOT_FOUND, description = "`scene_not_found`: no scene with that UUID", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
    ))]
pub(crate) async fn obs_audio(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
    Query(query): Query<ObsSceneQuery>,
) -> ApiResult<Json<ObsAudioDto>> {
    let (scene, inputs) = state
        .control()
        .audio(authorized.into_access().switcher.id, query.scene)
        .await
        .map_err(control_error)?;

    Ok(Json(ObsAudioDto {
        scene,
        inputs: inputs
            .into_iter()
            .map(|input| ObsAudioInputDto {
                name: input.name,
                uuid: input.uuid,
                input_kind: input.input_kind,
                global: input.global,
                muted: input.muted,
                volume_db: input.volume_db,
            })
            .collect(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetInputMuted {
    /// The input's `name` from the mixer.
    pub input: String,
    pub muted: bool,
}

/// Mute or unmute an input on OBS's Audio Mixer.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/audio/mute", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SetInputMuted,
    responses(
        (status = NO_CONTENT, description = "Done (or it already was)"),
        (status = NOT_FOUND, description = "`input_not_found`: renamed, removed or without audio", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
pub(crate) async fn set_input_muted(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl, ScopeSwitchersControl>,
    Json(request): Json<SetInputMuted>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .set_input_muted(access.switcher.id, &request.input, request.muted, &by)
        .await
        .map_err(control_error)?;

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetInputVolume {
    /// The input's `name` from the mixer.
    pub input: String,
    /// -100 (all the way down) to 26; OBS's own fader stops at 0.
    pub volume_db: f64,
}

/// Move an input's fader on OBS's Audio Mixer. Not logged in the activity
/// feed: dragging sends many.
#[utoipa::path(put, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/audio/volume", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SetInputVolume,
    responses(
        (status = NO_CONTENT, description = "Done"),
        (status = BAD_REQUEST, description = "`invalid_volume`", body = ErrorBody),
        (status = NOT_FOUND, description = "`input_not_found`: renamed, removed or without audio", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn set_input_volume(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl>,
    Json(request): Json<SetInputVolume>,
) -> ApiResult<StatusCode> {
    state
        .control()
        .set_input_volume(
            authorized.into_access().switcher.id,
            &request.input,
            request.volume_db,
        )
        .await
        .map_err(control_error)?;

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct AudioFeedQuery {
    /// `false`: only mute and fader changes, without asking OBS for levels.
    pub levels: Option<bool>,
}

/// Audio levels and mute/fader changes for the mixer, as server-sent `audio`
/// events (an `AudioUpdate` each). OBS sends levels only while someone keeps
/// one of these open (they cost the streamer's upload), about 5 a second;
/// inputs missing from a `levels` update are silent.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/audio/live", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), AudioFeedQuery),
    responses(
        (status = OK, description = "Server-sent events", content_type = "text/event-stream"),
        (status = FORBIDDEN, body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "Too Many Requests: `rate_limited` when the request exceeded a request budget (wait for `Retry-After`), or `too_many_streams` when the OAuth app's grant or user already holds the most live streams allowed (close one first).", body = ErrorBody),
    ))]
pub(crate) async fn audio_feed(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
    Query(query): Query<AudioFeedQuery>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let levels = query.levels.unwrap_or(true);
    let access = authorized.into_access();
    let slot = oauth_stream_slot(&state, &access.workspace)?;
    let switcher_id = access.switcher.id;
    let updates = state
        .nats
        .subscribe(live::audio_subject(switcher_id))
        .await
        .map_err(nats_error)?
        // Someone else may have levels on: not for a viewer who turned them off.
        .filter(move |message| {
            let wanted = levels
                || !matches!(
                    serde_json::from_slice(&message.payload),
                    Ok(live::AudioUpdate::Levels { .. })
                );
            async move { wanted }
        })
        .map(|message| {
            Event::default()
                .event("audio")
                .data(String::from_utf8_lossy(&message.payload))
        });

    // Tells obs-link someone watches, now and then until the viewer leaves
    // (the stream is dropped with the response).
    let nats = state.nats.clone();
    let demand = stream::unfold(
        tokio::time::interval(live::AUDIO_DEMAND_INTERVAL),
        move |mut interval| {
            let nats = nats.clone();
            async move {
                if !levels {
                    return None;
                }
                interval.tick().await;
                let subject = live::audio_demand_subject(switcher_id);
                if let Err(error) = nats.publish(subject, Bytes::new()).await {
                    tracing::warn!(%error, "Couldn't ask for audio levels");
                }
                Some(((), interval))
            }
        },
    )
    .filter_map(|()| async { None::<Event> });

    let feed = stream::select(updates, demand).map(Ok);
    let feed = feed.take_until(sse_stop_signal(
        state.stopping,
        state.db,
        access.workspace.oauth,
        switcher_id,
        slot,
    ));
    Ok(Sse::new(feed).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

#[cfg(not(test))]
const OAUTH_SSE_RECHECK: Duration = Duration::from_secs(10);
#[cfg(test)]
const OAUTH_SSE_RECHECK: Duration = Duration::from_millis(50);
/// Rechecks in a row that may fail before an OAuth app's stream is closed; the
/// app opens a new one, which checks its access again.
const OAUTH_SSE_MAX_FAILED_RECHECKS: u32 = 3;

/// A place among the live streams an OAuth app may hold open, or 429; the
/// dashboard's own streams don't need one.
fn oauth_stream_slot(
    state: &ApiState,
    workspace: &WorkspaceAccess,
) -> ApiResult<Option<crate::rate_limit::StreamSlot>> {
    workspace
        .oauth
        .as_ref()
        .map(|oauth| {
            state
                .limits
                .oauth_streams
                .open_or_reject(oauth.grant_id, workspace.user.id())
        })
        .transpose()
}

/// Ends with the server or, for an OAuth app, when its access ends. Holds the
/// stream's `slot` until then.
async fn sse_stop_signal(
    mut stopping: tokio::sync::watch::Receiver<bool>,
    db: db::DbPool,
    oauth: Option<OAuthPrincipal>,
    switcher_id: Uuid,
    slot: Option<crate::rate_limit::StreamSlot>,
) {
    let _slot = slot;
    tokio::select! {
        _ = stopping.wait_for(|stop| *stop) => {}
        _ = oauth_sse_stop_signal(db, oauth, switcher_id) => {}
    }
}

/// Ends an OAuth app's stream when its grant stops covering the switcher, or
/// when that can't be checked several times in a row. The access token only
/// has to be valid when the stream opens, not for as long as it stays open.
async fn oauth_sse_stop_signal(db: db::DbPool, oauth: Option<OAuthPrincipal>, switcher_id: Uuid) {
    let Some(OAuthPrincipal {
        token_id, grant_id, ..
    }) = oauth
    else {
        std::future::pending::<()>().await;
        return;
    };
    let now = tokio::time::Instant::now();
    let mut recheck = tokio::time::interval_at(now + OAUTH_SSE_RECHECK, OAUTH_SSE_RECHECK);
    recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut failed = 0;
    loop {
        recheck.tick().await;
        match db::oauth::is_grant_active_for_switcher(&db, grant_id, token_id, switcher_id).await {
            Ok(false) => break,
            Ok(true) => failed = 0,
            Err(error) => {
                failed += 1;
                tracing::warn!(%error, failed, "Could not revalidate the SSE grant");
                if failed >= OAUTH_SSE_MAX_FAILED_RECHECKS {
                    break;
                }
            }
        }
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ScreenshotQuery {
    /// Width in pixels (160 to 1280, default 640); the height keeps the aspect ratio.
    pub width: Option<u32>,
    /// JPEG quality, 1 (smallest) to 100 (best); default 60.
    pub quality: Option<u8>,
    /// A scene to show instead of the one on air (an operator's cued scene).
    /// Only for those `preview_off_air` names, streaming or not: it isn't on air.
    pub scene: Option<Uuid>,
}

/// A JPEG still of the scene on air, for the Live page's preview. Each one is
/// sent by the streamer's OBS computer, so the dashboard asks at the rate the
/// viewer picked; a frame from the last quarter second is shared between viewers.
/// While the switcher isn't streaming, only those its `preview_off_air` setting
/// names get one, and never NOALBS support.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/screenshot", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), ScreenshotQuery),
    responses(
        (status = OK, description = "The image", content_type = "image/jpeg", body = Vec<u8>),
        (status = FORBIDDEN, description = "`preview_off_air`: not streaming, and the setting leaves this viewer out", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn obs_screenshot(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView>,
    Query(query): Query<ScreenshotQuery>,
) -> ApiResult<Response> {
    let access = authorized.into_access();
    let switcher_id = access.switcher.id;
    let status = state.status_of(switcher_id).await;
    if query.scene.is_some() || !status.as_ref().is_some_and(|status| status.streaming) {
        let viewer = screenshots::viewer_for(&state, &access.workspace).await?;
        if !screenshots::allowed_off_air(access.switcher.preview_off_air, viewer) {
            return Err(ApiError::forbidden(
                "preview_off_air",
                if query.scene.is_some() {
                    "Scenes that aren't on air are only shown to those the switcher allows."
                } else {
                    "The preview is only shown while the stream is live."
                },
            ));
        }
    }
    let user_id = access.workspace.user.id();
    let name = match state.preview_watchers.due(switcher_id, user_id) {
        Announce::Recently => None,
        Announce::Again(name) => Some(name),
        Announce::New => Some(match access.workspace.via {
            Via::Member => user_display_name(&state, user_id).await?,
            _ => access.workspace.display_name(&state).await?,
        }),
    };
    if let Some(name) = name {
        let watching = live::PreviewWatching {
            switcher_id,
            user_id,
            name,
        };
        screenshots::announce(&state.nats, &state.preview_watchers, watching).await;
    }

    let (width, quality) = screenshots::settings(query.width, query.quality);
    let key = (switcher_id, query.scene, width, quality);
    let frame = match state.screenshots.fresh(key) {
        Some(frame) => frame,
        None => {
            let obs = connected_obs(&state, switcher_id).await?;
            // The scene on air, as obs-link last reported it.
            let on_air = status.and_then(|status| status.current_scene);
            let source = match (query.scene, &on_air) {
                (Some(uuid), _) => SceneSource::Uuid(uuid),
                (None, Some(scene)) => match scene.uuid {
                    Some(uuid) => SceneSource::Uuid(uuid),
                    None => SceneSource::Name(&scene.name),
                },
                (None, None) => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "obs_offline",
                        "OBS hasn't reported its scene yet.",
                    ));
                }
            };
            let uri = obs
                .scene_screenshot(source, width, i32::from(quality))
                .await
                .map_err(|error| control_error(error.into()))?;
            let frame = Bytes::from(screenshots::decode_data_uri(&uri).ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "obs_error",
                    "OBS sent an image we can't read.",
                )
            })?);
            state.screenshots.store(key, frame.clone());
            frame
        }
    };

    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        frame,
    )
        .into_response())
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PreviewWatcherDto {
    /// As the activity feed names them, without "(Web)" for members.
    pub name: String,
    /// The one asking.
    pub you: bool,
}

/// Who is watching the OBS preview: everyone who fetched a frame in the last
/// few seconds, by name.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/screenshot/watchers", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses((status = OK, body = Vec<PreviewWatcherDto>)))]
async fn preview_watchers(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView>,
) -> Json<Vec<PreviewWatcherDto>> {
    let access = authorized.into_access();
    let you = access.workspace.user.id();
    Json(
        state
            .preview_watchers
            .of(access.switcher.id)
            .into_iter()
            .map(|(user_id, name)| PreviewWatcherDto {
                name,
                you: user_id == you,
            })
            .collect(),
    )
}

/// Frames dropped (or skipped) for one cause, out of all.
#[derive(Debug, Serialize, ToSchema)]
pub struct ObsDroppedDto {
    pub frames: u64,
    pub total: u64,
}

impl From<control::Dropped> for ObsDroppedDto {
    fn from(dropped: control::Dropped) -> Self {
        Self {
            frames: dropped.frames,
            total: dropped.total,
        }
    }
}

/// OBS's stats, like its Stats dock (and NOALBS's `!serverinfo`).
#[derive(Debug, Serialize, ToSchema)]
pub struct ObsStatsDto {
    pub streaming: bool,
    /// The stream output lost its connection and is retrying.
    pub reconnecting: bool,
    /// Bytes the stream output sent so far, and for how long it has run: two
    /// readings give the bitrate.
    pub stream_bytes: u64,
    pub stream_duration_ms: u64,
    /// 0–1: how far the stream output is behind.
    pub congestion: f64,
    /// Dropped by the stream output (this stream).
    pub network: ObsDroppedDto,
    /// Missed due to rendering lag.
    pub rendering: ObsDroppedDto,
    /// Skipped due to encoding lag.
    pub encoding: ObsDroppedDto,
    /// `rendering` and `encoding` count this stream's frames; otherwise since
    /// OBS started.
    pub this_stream: bool,
    pub fps: f64,
    /// Average time to render a frame, in ms.
    pub frame_render_ms: f64,
    pub cpu_percent: f64,
    pub memory_mb: f64,
    /// Free space on the drive of OBS's recording path, in MB.
    pub disk_free_mb: f64,
}

/// OBS's stats right now: frame rate, dropped frames by cause, CPU, memory and
/// disk, plus the stream output's byte count for a bitrate between two readings.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/stats", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses(
        (status = OK, body = ObsStatsDto),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
    ))]
pub(crate) async fn obs_stats(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
) -> ApiResult<Json<ObsStatsDto>> {
    let stats = state
        .control()
        .obs_stats(authorized.into_access().switcher.id)
        .await
        .map_err(control_error)?;
    Ok(Json(ObsStatsDto {
        streaming: stats.streaming,
        reconnecting: stats.reconnecting,
        stream_bytes: stats.stream_bytes,
        stream_duration_ms: stats.stream_duration_ms,
        congestion: stats.congestion,
        network: stats.network.into(),
        rendering: stats.rendering.into(),
        encoding: stats.encoding.into(),
        this_stream: stats.this_stream,
        fps: stats.fps,
        frame_render_ms: stats.frame_render_ms,
        cpu_percent: stats.cpu_percent,
        memory_mb: stats.memory_mb,
        disk_free_mb: stats.disk_free_mb,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SwitchScene {
    pub scene_uuid: Uuid,
    /// The OBS transition to switch with, by name (see `obs/transitions`).
    /// OBS keeps it for later switches. Left out: whichever OBS has picked.
    pub transition: Option<String>,
    /// How long `transition` takes, in milliseconds (50 to 20000). Ignored
    /// without `transition`, and by a fixed one such as Cut.
    pub duration_ms: Option<u32>,
    /// Switch at once with OBS's Cut, whatever transition it has picked, and
    /// leave that pick as it was. Wins over `transition`.
    #[serde(default)]
    pub cut: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsTransitionDto {
    pub name: String,
    /// Its duration can't be set (Cut, a stinger).
    pub fixed: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ObsTransitionsDto {
    /// The one OBS switches with now.
    pub current: Option<String>,
    /// Its duration in milliseconds; none when it is fixed.
    pub duration_ms: Option<u32>,
    pub transitions: Vec<ObsTransitionDto>,
}

/// The scene transitions in the switcher's OBS.
#[utoipa::path(get, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/transitions", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses(
        (status = OK, body = ObsTransitionsDto),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
pub(crate) async fn obs_transitions(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
) -> ApiResult<Json<ObsTransitionsDto>> {
    let obs = connected_obs(&state, authorized.into_access().switcher.id).await?;
    let list = obs
        .scene_transitions()
        .await
        .map_err(|error| control_error(error.into()))?;
    let duration_ms = obs
        .scene_transition_duration()
        .await
        .map_err(|error| control_error(error.into()))?;

    Ok(Json(ObsTransitionsDto {
        current: list.current_scene_transition_name,
        duration_ms,
        transitions: list
            .transitions
            .into_iter()
            .map(|transition| ObsTransitionDto {
                name: transition.transition_name,
                fixed: transition.transition_fixed,
            })
            .collect(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetActive {
    pub active: bool,
}

/// Switch OBS to a scene.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/scene", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SwitchScene,
    responses(
        (status = NO_CONTENT, description = "Switched"),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
pub(crate) async fn switch_scene(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl, ScopeSwitchersControl>,
    Json(request): Json<SwitchScene>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    let by = access.workspace.display_name(&state).await?;
    let control = state.control();
    match request.transition.as_deref() {
        _ if request.cut => {
            control
                .cut_scene(access.switcher.id, request.scene_uuid, &by)
                .await
        }
        Some(transition) => {
            let duration_ms = request.duration_ms.map(|ms| ms.clamp(50, 20_000));
            control
                .take_scene(
                    access.switcher.id,
                    request.scene_uuid,
                    transition,
                    duration_ms,
                    &by,
                )
                .await
        }
        None => {
            control
                .pick_scene(access.switcher.id, request.scene_uuid, &by)
                .await
        }
    }
    .map_err(control_error)?;

    Ok(StatusCode::NO_CONTENT)
}

/// Start (`active: true`) or stop the stream.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/stream", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SetActive,
    responses(
        (status = NO_CONTENT, description = "Done"),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`, e.g. already streaming", body = ErrorBody),
    ))]
pub(crate) async fn set_streaming(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl, ScopeSwitchersControl>,
    Json(request): Json<SetActive>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .stream(access.switcher.id, request.active, &by)
        .await
        .map_err(control_error)?;

    Ok(StatusCode::NO_CONTENT)
}

/// Start (`active: true`) or stop recording.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/record", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SetActive,
    responses(
        (status = NO_CONTENT, description = "Done"),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
pub(crate) async fn set_recording(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl, ScopeSwitchersControl>,
    Json(request): Json<SetActive>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .record(access.switcher.id, request.active, &by)
        .await
        .map_err(control_error)?;

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FixedFeed {
    /// The scene that was on air.
    pub scene: String,
    /// The media sources told to reconnect; empty when none on the scene reads
    /// a network stream (rtmp, srt, udp, rist, rtsp).
    pub sources: Vec<String>,
}

/// Fix the feed like `!fix`: the network media sources playing on the scene on
/// air (nested scenes and groups included) reconnect. Unfreezes a feed stuck
/// after a drop.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/fix", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    responses(
        (status = OK, description = "Done (OBS reconnects the sources)", body = FixedFeed),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
pub(crate) async fn fix_feed(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl, ScopeSwitchersControl>,
) -> ApiResult<Json<FixedFeed>> {
    let access = authorized.into_access();
    let by = access.workspace.display_name(&state).await?;
    let (scene, sources) = state
        .control()
        .fix(access.switcher.id, &by)
        .await
        .map_err(control_error)?;

    Ok(Json(FixedFeed { scene, sources }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ReloadSource {
    pub name: String,
}

/// Reload one browser source, except NOALBS Cloud's own OBS link.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/source/reload", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = ReloadSource,
    responses(
        (status = NO_CONTENT, description = "Reloaded"),
        (status = NOT_FOUND, description = "`source_not_found`", body = ErrorBody),
        (status = CONFLICT, description = "`not_browser_source` or `link_source`", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn reload_source(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl>,
    Json(request): Json<ReloadSource>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    let by = access.workspace.display_name(&state).await?;
    state
        .control()
        .reload_browser_source(access.switcher.id, &request.name, state.links.page(), &by)
        .await
        .map_err(control_error)?;

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ReloadedBrowserSources {
    /// The scene that was on air.
    pub scene: String,
    /// The browser sources successfully told to reload; empty when none.
    pub sources: Vec<String>,
}

/// Reload browser sources on the scene on air (or `scene`), including nested
/// scenes and groups, silently skipping NOALBS Cloud's own OBS link source.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/browser-sources/reload", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path), ObsSceneQuery),
    responses(
        (status = OK, description = "Reloaded browser sources", body = ReloadedBrowserSources),
        (status = NOT_FOUND, description = "`scene_not_found`", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "`obs_offline`", body = ErrorBody),
        (status = BAD_GATEWAY, description = "`obs_error`", body = ErrorBody),
    ))]
async fn reload_browser_sources(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl>,
    Query(query): Query<ObsSceneQuery>,
) -> ApiResult<Json<ReloadedBrowserSources>> {
    let access = authorized.into_access();
    let by = access.workspace.display_name(&state).await?;
    let (scene, sources) = state
        .control()
        .reload_browser_sources(access.switcher.id, query.scene, state.links.page(), &by)
        .await
        .map_err(control_error)?;

    Ok(Json(ReloadedBrowserSources { scene, sources }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetAutoSwitch {
    pub enabled: bool,
}

/// Turn automatic switching on or off. Operators may do this mid-stream.
#[utoipa::path(put, path = "/workspaces/{workspace_id}/switchers/{switcher_id}/auto-switch", tag = "live",
    params(("workspace_id" = Uuid, Path), ("switcher_id" = Uuid, Path)),
    request_body = SetAutoSwitch,
    responses((status = NO_CONTENT, description = "Saved"), (status = FORBIDDEN, body = ErrorBody)))]
pub(crate) async fn set_auto_switch(
    State(state): State<ApiState>,
    authorized: SwitcherAuthorized<SwitcherControl, ScopeSwitchersControl>,
    Json(request): Json<SetAutoSwitch>,
) -> ApiResult<StatusCode> {
    let access = authorized.into_access();
    state
        .control()
        .set_auto_switch(
            &access.switcher,
            request.enabled,
            access.workspace.display_name(&state),
        )
        .await?;

    Ok(StatusCode::NO_CONTENT)
}
