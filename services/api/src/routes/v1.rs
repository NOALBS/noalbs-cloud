//! Public `/api/v1` router (mounted at `/v1` inside the API service, since the
//! reverse proxy strips `/api`).
//!
//! Routes here opt into OAuth2 `Authorization: Bearer` authentication via the
//! [`AllowBearerAuth`] request extension and each handler's `Scope*` marker.
//! Handlers are reused directly from the existing route modules rather than
//! duplicating business logic.

use axum::{
    extract::{FromRef, Request},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use db::oauth::OAuthScope;
use utoipa::{
    OpenApi,
    openapi::{
        Ref, RefOr, Server,
        content::Content,
        extensions::Extensions,
        header::Header,
        path::{Operation, PathItem},
        response::Response as OpenApiResponse,
        schema::{Components, ObjectBuilder, Schema, Type},
        security::{
            AuthorizationCode, Flow, HttpAuthScheme, HttpBuilder, OAuth2, SecurityRequirement,
            SecurityScheme,
        },
    },
};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    app::ApiState,
    permissions::AllowBearerAuth,
    routes::{ApiError, ErrorBody, ErrorCode},
};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "NOALBS Cloud Public API",
        version = "1",
        description = "OAuth2-authenticated public API for NOALBS Cloud workspaces and switchers."
    ),
    components(schemas(
        ErrorBody, live::SwitcherStatus, live::BelaboxStatus, live::MoblinStatus,
        live::StatsSample, live::SwitcherEvent, live::AudioUpdate
    )),
    tags(
        (name = "workspaces", description = "Workspace identity and settings."),
        (name = "plans", description = "Workspace plan and feature limits, without billing details."),
        (name = "switchers", description = "List and inspect switchers; configure automatic switching."),
        (name = "live", description = "Live status, audio, and activity, including server-sent events."),
        (name = "feed", description = "Read OBS scenes, audio and stats, and control the live feed."),
        (name = "history", description = "Previous streams and their recorded events and stats."),
        (name = "markers", description = "Markers recorded during a stream."),
        (name = "aitum", description = "Inspect and control Aitum Multistream destinations."),
        (name = "belabox", description = "Control BELABOX streaming, networking, and device configuration."),
        (name = "moblin", description = "Control Moblin and read its connection details."),
        (name = "stream-info", description = "Read and update broadcast metadata, categories, and presets."),
        (name = "scene-rules", description = "Manage the rules that select scenes from stream-server combinations."),
        (name = "stream-servers", description = "Manage stream servers, their priority, and scene overrides."),
        (name = "chat", description = "Manage chat settings, commands, channels, and ignored chatters.")
    )
)]
struct V1ApiDoc;

const OAUTH2_SCHEME: &str = "oauth2";
const PRODUCTION_ISSUER: &str = "https://noalbs.com";

fn add_security_schemes(components: &mut Components, issuer: &str) {
    let scopes = OAuthScope::ALL
        .iter()
        .map(|scope| {
            let description = match scope {
                OAuthScope::WorkspaceRead => "Read workspace name, plan, and settings",
                OAuthScope::SwitchersRead => "Read switchers, live status, scenes, events, stream history, and normal stats",
                OAuthScope::SwitchersControl => "Switch scenes, control streaming/recording, auto-switch, fix feed, and mute audio",
                OAuthScope::StreamInfoWrite => "Read and update stream title, category, broadcasts, and presets",
                OAuthScope::DevicesControl => "Remote control BELABOX and Moblin devices",
                OAuthScope::SwitchersManage => "Manage triggers, behaviour, scenes config, scene rules, stream servers, and chat settings",
                OAuthScope::SecretsRead => "Read stats URLs, stream keys/credentials, raw stats, and Moblin connection details",
            };
            (scope.as_str(), description)
        })
        .collect();
    let mut oauth2 = OAuth2::new([Flow::AuthorizationCode(AuthorizationCode::new(
        format!("{issuer}/oauth/authorize"),
        format!("{issuer}/api/oauth/token"),
        scopes,
    ))]);
    oauth2.description = Some("OAuth2 authorization code with PKCE (S256). Send the access token in the Authorization: Bearer header.".into());
    components.add_security_scheme(OAUTH2_SCHEME, SecurityScheme::OAuth2(oauth2));
    components.add_security_scheme(
        "bearerAuth",
        SecurityScheme::Http(
            HttpBuilder::new()
                .scheme(HttpAuthScheme::Bearer)
                .bearer_format("opaque")
                .description(Some(
                    "An OAuth2 access token. Each operation still requires its declared scope.",
                ))
                .build(),
        ),
    );
}

fn operation_mut<'a>(item: &'a mut PathItem, method: &Method) -> Option<&'a mut Operation> {
    match *method {
        Method::GET => item.get.as_mut(),
        Method::PUT => item.put.as_mut(),
        Method::POST => item.post.as_mut(),
        Method::DELETE => item.delete.as_mut(),
        Method::OPTIONS => item.options.as_mut(),
        Method::HEAD => item.head.as_mut(),
        Method::PATCH => item.patch.as_mut(),
        Method::TRACE => item.trace.as_mut(),
        _ if method.as_str() == "QUERY" => item.query.as_mut(),
        _ => item.additional_operations.get_mut(method.as_str()),
    }
}

fn describe_auth_response(
    operation: &mut Operation,
    status: &str,
    description: &str,
    challenge: &str,
) {
    let response = operation
        .responses
        .responses
        .entry(status.into())
        .or_insert_with(|| OpenApiResponse::new("").into());
    let RefOr::T(response) = response else {
        return;
    };
    if !response.description.is_empty() {
        response.description.push_str("\n\n");
    }
    response.description.push_str(description);
    response
        .content
        .entry("application/json".into())
        .or_insert_with(|| Content::new(Some(Ref::from_schema_name("ErrorBody"))).into());
    response
        .headers
        .entry("WWW-Authenticate".into())
        .or_insert_with(|| {
            let mut header = Header::new(ObjectBuilder::new().schema_type(Type::String).build());
            header.description = Some(challenge.into());
            header.into()
        });
}

const GRANT_RATE_LIMIT_HEADERS: [(&str, &str); 3] = [
    (
        "X-RateLimit-Limit",
        "Maximum requests in the OAuth grant's burst budget.",
    ),
    (
        "X-RateLimit-Remaining",
        "Whole requests left in the OAuth grant's budget. The rate-limit headers are only sent for a valid access token or on a 429.",
    ),
    (
        "X-RateLimit-Reset",
        "Unix timestamp in seconds when the OAuth grant's budget is projected to be full again if no more requests are made.",
    ),
];

fn rate_limit_header(description: &str) -> Header {
    let mut header = Header::new(ObjectBuilder::new().schema_type(Type::Integer).build());
    header.description = Some(description.into());
    header
}

fn describe_rate_limit(operation: &mut Operation) {
    let responses = &mut operation.responses.responses;
    let rejected = responses.entry("429".into()).or_insert_with(|| {
        OpenApiResponse::new(
            "Too Many Requests: `rate_limited`. The request exceeded the OAuth grant's budget or another applicable request limit. Wait for `Retry-After` before retrying.",
        ).into()
    });
    if let RefOr::T(response) = rejected {
        response
            .content
            .entry("application/json".into())
            .or_insert_with(|| Content::new(Some(Ref::from_schema_name("ErrorBody"))).into());
        response
            .headers
            .entry("Retry-After".into())
            .or_insert_with(|| rate_limit_header("Seconds to wait before retrying.").into());
    }
    for response in responses.values_mut() {
        if let RefOr::T(response) = response {
            for (name, description) in GRANT_RATE_LIMIT_HEADERS {
                response
                    .headers
                    .entry(name.into())
                    .or_insert_with(|| rate_limit_header(description).into());
            }
        }
    }
}

/// Attaches RFC 6750 `WWW-Authenticate: Bearer` challenges to `/v1` auth errors
/// so OAuth2 clients can distinguish missing credentials, invalid/expired tokens,
/// and insufficient scopes without affecting cookie-only dashboard routes.
async fn bearer_challenge(request: Request, next: Next) -> Response {
    let has_bearer = crate::permissions::has_bearer_header(request.headers());
    let mut response = next.run(request).await;
    if response.status() == StatusCode::UNAUTHORIZED && !has_bearer {
        response = ApiError::unauthorized(
            "Missing access token. Send an OAuth access token in the Authorization header.",
        )
        .into_response();
    }
    let code = response.extensions().get::<ErrorCode>().map(|c| c.0);
    let challenge = match response.status() {
        StatusCode::UNAUTHORIZED => Some(if has_bearer {
            HeaderValue::from_static(r#"Bearer error="invalid_token""#)
        } else {
            HeaderValue::from_static("Bearer")
        }),
        StatusCode::FORBIDDEN if code == Some("insufficient_scope") => Some(
            HeaderValue::from_static(r#"Bearer error="insufficient_scope""#),
        ),
        _ => None,
    };
    if let Some(value) = challenge {
        response
            .headers_mut()
            .entry(header::WWW_AUTHENTICATE)
            .or_insert(value);
    }
    response
}

macro_rules! v1_path {
    (W, $suffix:literal) => {
        concat!("/workspaces/{workspace_id}", $suffix)
    };
    (S, $suffix:literal) => {
        concat!(
            "/workspaces/{workspace_id}/switchers/{switcher_id}",
            $suffix
        )
    };
}

macro_rules! v1_routes {
    ($($scope:ident { $($method:ident $prefix:ident $suffix:literal => $handler:path,)* })*) => {
        pub(crate) const V1_ROUTES: &[(Method, &str, OAuthScope)] = &[
            $($( (Method::$method, v1_path!($prefix, $suffix), OAuthScope::$scope), )*)*
        ];

        fn scoped_router() -> OpenApiRouter<ApiState> {
            OpenApiRouter::with_openapi(V1ApiDoc::openapi())
                $($( .routes(routes!($handler)) )*)*
        }
    };
}

v1_routes! {
    WorkspaceRead {
        GET W "" => crate::routes::workspaces::get_workspace,
        GET W "/plan" => crate::routes::plans::workspace_plan_v1,
    }
    SwitchersRead {
        GET W "/switchers" => crate::routes::switchers::list_switchers,
        GET S "" => crate::routes::switchers::get_switcher,
        GET S "/events" => crate::routes::feed::list_events,
        GET S "/obs/scenes" => crate::routes::feed::obs_scenes,
        GET S "/obs/scene-layout" => crate::routes::feed::scene_layout,
        GET S "/obs/transitions" => crate::routes::feed::obs_transitions,
        GET S "/obs/audio" => crate::routes::feed::obs_audio,
        GET S "/live" => crate::routes::feed::live_feed,
        GET S "/obs/audio/live" => crate::routes::feed::audio_feed,
        GET S "/obs/stats" => crate::routes::feed::obs_stats,
        GET S "/streams" => crate::routes::history::list_streams,
        GET S "/streams/{stream_id}" => crate::routes::history::get_stream,
        GET S "/streams/{stream_id}/markers" => crate::routes::markers::list_markers,
        GET S "/aitum/destinations" => crate::routes::aitum::destinations,
    }
    SwitchersControl {
        POST S "/obs/scene" => crate::routes::feed::switch_scene,
        POST S "/obs/stream" => crate::routes::feed::set_streaming,
        POST S "/obs/record" => crate::routes::feed::set_recording,
        PUT S "/auto-switch" => crate::routes::feed::set_auto_switch,
        POST S "/obs/fix" => crate::routes::feed::fix_feed,
        POST S "/obs/audio/mute" => crate::routes::feed::set_input_muted,
        POST S "/aitum/stream" => crate::routes::aitum::set_stream,
    }
    StreamInfoWrite {
        GET S "/stream-info" => crate::routes::stream_info::capabilities,
        PATCH S "/stream-info" => crate::routes::stream_info::update,
        GET S "/stream-info/{channel_id}" => crate::routes::stream_info::current,
        POST S "/stream-info/categories" => crate::routes::stream_info::categories,
        GET S "/stream-info/{channel_id}/broadcasts" => crate::routes::stream_info::broadcasts,
        GET S "/stream-info/presets" => crate::routes::stream_info::list_presets,
        POST S "/stream-info/presets" => crate::routes::stream_info::create_preset,
        PUT S "/stream-info/presets/{preset_id}" => crate::routes::stream_info::replace_preset,
        DELETE S "/stream-info/presets/{preset_id}" => crate::routes::stream_info::delete_preset,
    }
    DevicesControl {
        GET S "/belabox/details" => crate::routes::belabox::get_belabox_details,
        POST S "/belabox/stream" => crate::routes::belabox::set_belabox_streaming,
        PUT S "/belabox/bitrate" => crate::routes::belabox::set_belabox_bitrate,
        PUT S "/belabox/interfaces/{name}" => crate::routes::belabox::set_belabox_interface,
        PUT S "/belabox/settings" => crate::routes::belabox::set_belabox_settings,
        POST S "/belabox/wifi/scan" => crate::routes::belabox::scan_belabox_wifi,
        POST S "/belabox/wifi/connect" => crate::routes::belabox::connect_belabox_wifi,
        POST S "/belabox/wifi/disconnect" => crate::routes::belabox::disconnect_belabox_wifi,
        PUT S "/belabox/wifi/{device}/hotspot" => crate::routes::belabox::set_belabox_hotspot,
        POST S "/belabox/modems/{modem_id}/scan" => crate::routes::belabox::scan_belabox_modem,
        POST S "/belabox/wifi/networks" => crate::routes::belabox::add_belabox_wifi,
        DELETE S "/belabox/wifi/networks/{uuid}" => crate::routes::belabox::forget_belabox_wifi,
        PUT S "/belabox/wifi/{device}/hotspot/config" => crate::routes::belabox::set_belabox_hotspot_config,
        PUT S "/belabox/modems/{modem_id}" => crate::routes::belabox::set_belabox_modem,
        POST S "/moblin/stream" => crate::routes::moblin::set_moblin_streaming,
        POST S "/moblin/record" => crate::routes::moblin::set_moblin_recording,
        POST S "/moblin/mute" => crate::routes::moblin::set_moblin_muted,
        POST S "/moblin/torch" => crate::routes::moblin::set_moblin_torch,
        POST S "/moblin/stealth-mode" => crate::routes::moblin::set_moblin_stealth_mode,
        PUT S "/moblin/bitrate-preset" => crate::routes::moblin::set_moblin_bitrate_preset,
        PUT S "/moblin/scene" => crate::routes::moblin::set_moblin_scene,
        PUT S "/moblin/zoom" => crate::routes::moblin::set_moblin_zoom,
        PUT S "/moblin/zoom-preset" => crate::routes::moblin::set_moblin_zoom_preset,
        PUT S "/moblin/connection-priorities" => crate::routes::moblin::set_moblin_connection_priorities,
        PUT S "/moblin/connections/{connection_id}" => crate::routes::moblin::set_moblin_connection,
    }
    SwitchersManage {
        PUT S "/triggers" => crate::routes::switchers::set_triggers,
        PUT S "/behaviour" => crate::routes::switchers::set_behaviour,
        PUT S "/scenes" => crate::routes::switchers::set_scenes,
        GET S "/scene-rules" => crate::routes::scene_rules::list_scene_rules,
        POST S "/scene-rules" => crate::routes::scene_rules::create_scene_rule,
        PUT S "/scene-rules/{scene_rule_id}" => crate::routes::scene_rules::update_scene_rule,
        DELETE S "/scene-rules/{scene_rule_id}" => crate::routes::scene_rules::delete_scene_rule,
        PUT S "/scene-rules/order" => crate::routes::scene_rules::reorder_scene_rules,
        GET S "/stream-servers" => crate::routes::stream_servers::list_stream_servers,
        POST S "/stream-servers" => crate::routes::stream_servers::create_stream_server,
        PATCH S "/stream-servers/{stream_server_id}" => crate::routes::stream_servers::update_stream_server,
        DELETE S "/stream-servers/{stream_server_id}" => crate::routes::stream_servers::delete_stream_server,
        PUT S "/stream-servers/{stream_server_id}/overrides" => crate::routes::stream_servers::set_overrides,
        PUT S "/stream-servers/order" => crate::routes::stream_servers::reorder_stream_servers,
        GET S "/chat" => crate::routes::chat::get_chat,
        PUT S "/chat/settings" => crate::routes::chat::set_chat_settings,
        PUT S "/chat/commands/{command}" => crate::routes::chat::set_command,
        POST S "/chat/aliases" => crate::routes::chat::add_alias,
        DELETE S "/chat/aliases/{alias}" => crate::routes::chat::remove_alias,
        DELETE S "/chat/channels/{channel_id}" => crate::routes::chat::unlink_channel,
        PUT S "/chat/channels/{channel_id}" => crate::routes::chat::set_channel_link,
        POST S "/chat/ignored" => crate::routes::chat::ignore_chatter,
        DELETE S "/chat/ignored/{platform}/{user_id}" => crate::routes::chat::unignore_chatter,
    }
    SecretsRead {
        GET S "/streams/{stream_id}/raw" => crate::routes::history::stream_raw,
        GET S "/moblin/connection" => crate::routes::switchers::moblin_connection,
    }
}

fn describe_operation(path: &str, operation: &mut Operation) {
    let Some(suffix) = path.strip_prefix(v1_path!(S, "")) else {
        return;
    };
    if suffix == "/belabox/details" {
        let description = operation.description.get_or_insert_with(String::new);
        if !description.is_empty() {
            description.push_str("\n\n");
        }
        description.push_str(
            "Without `secrets:read`, the response omits WiFi, modem, relay, and SRTLA configuration details, and the result of the last WiFi or hotspot request.",
        );
    }
    let tag = match suffix {
        "/live" | "/obs/audio/live" | "/events" => "live",
        "/auto-switch" => "feed",
        "/aitum/destinations" => {
            operation.summary =
                Some("List Aitum Multistream destinations and their output status.".into());
            "aitum"
        }
        "/aitum/stream" => {
            operation.summary =
                Some("Start or stop streaming to an Aitum Multistream destination.".into());
            "aitum"
        }
        "/streams/{stream_id}/markers" => "markers",
        _ if suffix.starts_with("/obs/") => "feed",
        _ if suffix.starts_with("/scene-rules") => "scene-rules",
        _ if suffix.starts_with("/stream-servers") => "stream-servers",
        _ if suffix.starts_with("/moblin/") => "moblin",
        _ => return,
    };
    operation.tags = Some(vec![tag.into()]);

    let events: &[(&str, &str, bool)] = match suffix {
        "/live" => &[
            ("status", "SwitcherStatus", true),
            ("belabox", "BelaboxStatus", true),
            ("moblin", "MoblinStatus", true),
            ("stats", "StatsSample", false),
            ("event", "SwitcherEvent", false),
        ],
        "/obs/audio/live" => &[("audio", "AudioUpdate", false)],
        _ => return,
    };
    let Some(RefOr::T(response)) = operation.responses.responses.get_mut("200") else {
        return;
    };
    let mut content = Content::new(Some(ObjectBuilder::new().schema_type(Type::String).build()));
    response.description = "Server-sent events with JSON in each data field. See x-sse-events for payload schemas. The stream stays open after the access token expires and closes when the grant is revoked, the app is disabled, or the user loses access to the switcher. Opening or reconnecting costs one request from the grant budget; events and keepalives do not count.".into();
    let payloads = serde_json::Value::Object(
        events
            .iter()
            .map(|(event, schema, nullable)| {
                let reference =
                    serde_json::json!({"$ref": format!("#/components/schemas/{schema}")});
                let payload = if *nullable {
                    serde_json::json!({"oneOf": [reference, {"type": "null"}]})
                } else {
                    reference
                };
                (event.to_string(), payload)
            })
            .collect(),
    );
    content.extensions = Some(Extensions::from_iter([("x-sse-events", payloads)]));
    response
        .content
        .insert("text/event-stream".into(), content.into());
}

fn enrich_openapi(document: &mut utoipa::openapi::OpenApi, issuer: &str) {
    let mut server = Server::new(format!("{issuer}/api/v1"));
    server.description = Some("NOALBS Cloud Public API v1".into());
    document.servers = Some(vec![server]);
    let components = document.components.get_or_insert_with(Components::new);
    add_security_schemes(components, issuer);

    for (method, path, scope) in V1_ROUTES {
        let operation = document
            .paths
            .paths
            .get_mut(*path)
            .and_then(|item| operation_mut(item, method))
            .unwrap_or_else(|| panic!("missing public OpenAPI operation: {method} {path}"));
        operation.security = Some(vec![SecurityRequirement::new(
            OAUTH2_SCHEME,
            [scope.as_str()],
        )]);
        describe_operation(path, operation);
        describe_auth_response(
            operation,
            "401",
            "Unauthorized: the access token is missing, invalid, or expired. See the `WWW-Authenticate: Bearer` challenge.",
            "Bearer challenge. An invalid or expired token returns `Bearer error=\"invalid_token\"`.",
        );
        let forbidden = if path.contains("{switcher_id}") {
            "Forbidden: the user's current permissions or the grant do not allow this request. A missing scope returns `insufficient_scope`; an excluded switcher returns `switcher_not_in_grant`; a different workspace returns `workspace_not_in_grant`."
        } else {
            "Forbidden: the user's current permissions or the grant do not allow this request. A missing scope returns `insufficient_scope`; a different workspace returns `workspace_not_in_grant`."
        };
        describe_auth_response(
            operation,
            "403",
            forbidden,
            "For a missing scope only: `WWW-Authenticate: Bearer error=\"insufficient_scope\"`.",
        );
        describe_rate_limit(operation);
    }
}

/// Scope-tagged routes for the public API.
pub fn router() -> OpenApiRouter<ApiState> {
    let mut router = scoped_router();
    let components = router
        .get_openapi_mut()
        .components
        .as_mut()
        .expect("public OpenAPI components");
    allow_redacted_fields(
        components,
        "BelaboxDetails",
        &[
            "wifi",
            "modems",
            "relay_servers",
            "relay_accounts",
            "result",
        ],
    );
    allow_redacted_fields(
        components,
        "BelaboxStreamSettings",
        &[
            "relay_server",
            "relay_account",
            "srtla_address",
            "srtla_port",
        ],
    );
    with_bearer_auth(router)
}

fn allow_redacted_fields(components: &mut Components, schema: &str, fields: &[&str]) {
    let Some(RefOr::T(Schema::Object(object))) = components.schemas.get_mut(schema) else {
        panic!("expected a public {schema} object schema");
    };
    object
        .required
        .retain(|property| !fields.contains(&property.as_str()));
}

pub(crate) fn mount(router: OpenApiRouter<ApiState>, state: &ApiState) -> axum::Router<ApiState> {
    let (router, mut openapi) = router.split_for_parts();
    enrich_openapi(&mut openapi, &state.dashboard_url);
    let router = router.route(
        "/openapi.json",
        axum::routing::get(move || async move { axum::Json(openapi) }),
    );
    crate::rate_limit::v1_layers(
        router,
        crate::permissions::AuthEnv::from_ref(state),
        crate::rate_limit::RequestLimits::from_ref(state),
    )
}

fn with_bearer_auth(router: OpenApiRouter<ApiState>) -> OpenApiRouter<ApiState> {
    router
        .layer(middleware::from_fn(bearer_challenge))
        .layer(axum::Extension(AllowBearerAuth))
}

pub fn openapi() -> utoipa::openapi::OpenApi {
    let mut openapi = router().into_openapi();
    enrich_openapi(&mut openapi, PRODUCTION_ISSUER);
    openapi
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, sync::Arc};

    use axum::{
        Json, Router,
        extract::{FromRef, State},
        http::{Method, StatusCode, header},
        response::IntoResponse,
        routing::{get, post},
    };
    use axum_extra::extract::cookie::{Cookie, Key, PrivateCookieJar};
    use chrono::{Duration, Utc};
    use common::tokens;
    use db::oauth::{ClientType, NewOAuthApp, OAuthScope};
    use db::organizations::{Limits as OrgLimits, OrganizationRole};
    use db::support::SupportLevel;
    use db::workspaces::WorkspaceRoleEnum;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use uuid::Uuid;

    use crate::{
        app::ApiState,
        auth_cache::AuthCache,
        permissions::{
            AllowBearerAuth, AuthEnv, CurrentUser, SESSION_COOKIE_NAME, ScopeSwitchersControl,
            ScopeSwitchersManage, ScopeSwitchersRead, SwitcherAuthorized, SwitcherControl,
            SwitcherManage, SwitcherView, WorkspaceAuthorized,
        },
        routes::{ApiResult, switchers::SwitcherDto},
    };

    use super::V1_ROUTES;

    #[derive(Clone)]
    struct TestState {
        db: PgPool,
        auth: Arc<AuthCache>,
        cookie_key: Key,
    }

    impl FromRef<TestState> for AuthEnv {
        fn from_ref(state: &TestState) -> Self {
            Self {
                db: state.db.clone(),
                auth: state.auth.clone(),
            }
        }
    }

    impl FromRef<TestState> for Key {
        fn from_ref(state: &TestState) -> Self {
            state.cookie_key.clone()
        }
    }

    async fn test_list_switchers(
        State(state): State<TestState>,
        authorized: WorkspaceAuthorized<SwitcherView, ScopeSwitchersRead>,
    ) -> ApiResult<Json<Vec<Uuid>>> {
        let access = authorized.into_access();
        let ids = db::switchers::list_summaries(&state.db, access.workspace_id)
            .await?
            .into_iter()
            .filter(|switcher| access.allows_switcher(switcher.id))
            .map(|switcher| switcher.id)
            .collect();
        Ok(Json(ids))
    }

    async fn test_get_switcher(
        authorized: SwitcherAuthorized<SwitcherView, ScopeSwitchersRead>,
    ) -> Json<SwitcherDto> {
        Json(authorized.into_access().switcher.into())
    }

    async fn test_switch_scene(
        State(state): State<TestState>,
        authorized: SwitcherAuthorized<SwitcherControl, ScopeSwitchersControl>,
    ) -> ApiResult<Json<Value>> {
        let access = authorized.into_access();
        let by = access.workspace.display_name_with_db(&state.db).await?;
        Ok(Json(json!({
            "switcher_id": access.switcher.id,
            "by": by,
            "is_staff": access.workspace.user.is_staff(),
        })))
    }

    async fn test_manage_switcher(
        authorized: SwitcherAuthorized<SwitcherManage, ScopeSwitchersManage>,
    ) -> Json<Uuid> {
        Json(authorized.into_access().switcher.id)
    }

    async fn test_untagged_workspace(authorized: WorkspaceAuthorized<SwitcherView>) -> Json<Uuid> {
        Json(authorized.into_access().workspace_id)
    }

    async fn test_current_user(user: CurrentUser) -> Json<Uuid> {
        Json(user.id())
    }

    struct TestServer {
        base_url: String,
        client: reqwest::Client,
        cookie_key: Key,
    }

    impl TestServer {
        async fn start(pool: PgPool) -> Self {
            let cookie_key = Key::generate();
            let state = TestState {
                db: pool,
                auth: Arc::new(AuthCache::new()),
                cookie_key: cookie_key.clone(),
            };

            let v1 = Router::new()
                .route(
                    "/workspaces/{workspace_id}/switchers",
                    get(test_list_switchers),
                )
                .route(
                    "/workspaces/{workspace_id}/switchers/{switcher_id}",
                    get(test_get_switcher),
                )
                .route(
                    "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/scene",
                    post(test_switch_scene),
                )
                .route(
                    "/workspaces/{workspace_id}/switchers/{switcher_id}/manage",
                    post(test_manage_switcher),
                )
                .route(
                    "/workspaces/{workspace_id}/untagged",
                    get(test_untagged_workspace),
                )
                .layer(axum::middleware::from_fn(super::bearer_challenge))
                .layer(axum::Extension(AllowBearerAuth));

            let app = Router::new()
                .nest("/v1", v1)
                // Non-v1 routes using the exact same scope-tagged handlers:
                // must reject bearer tokens and continue working with cookies.
                .route(
                    "/workspaces/{workspace_id}/switchers",
                    get(test_list_switchers),
                )
                .route(
                    "/workspaces/{workspace_id}/switchers/{switcher_id}",
                    get(test_get_switcher),
                )
                .route("/auth/me", get(test_current_user))
                .with_state(state);

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });

            Self {
                base_url: format!("http://{addr}"),
                client: reqwest::Client::new(),
                cookie_key,
            }
        }

        fn session_cookie_header(&self, session_id: Uuid) -> String {
            let jar = PrivateCookieJar::new(self.cookie_key.clone())
                .add(Cookie::new(SESSION_COOKIE_NAME, session_id.to_string()));
            let response = jar.into_response();
            let encrypted = response
                .headers()
                .get(header::SET_COOKIE)
                .and_then(|value| value.to_str().ok())
                .expect("encrypted session cookie");
            encrypted
                .split(';')
                .next()
                .expect("cookie name=value")
                .to_owned()
        }

        async fn get_bearer(&self, path: &str, token: &str) -> (StatusCode, Value) {
            let response = self
                .client
                .get(format!("{}{path}", self.base_url))
                .bearer_auth(token)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let body: Value = response.json().await.unwrap();
            (status, body)
        }

        async fn post_bearer(&self, path: &str, token: &str) -> (StatusCode, Value) {
            let response = self
                .client
                .post(format!("{}{path}", self.base_url))
                .bearer_auth(token)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let body: Value = response.json().await.unwrap();
            (status, body)
        }

        async fn get_cookie(&self, path: &str, session_id: Uuid) -> (StatusCode, Value) {
            let response = self
                .client
                .get(format!("{}{path}", self.base_url))
                .header(
                    reqwest::header::COOKIE,
                    self.session_cookie_header(session_id),
                )
                .send()
                .await
                .unwrap();
            let status = response.status();
            let body: Value = response.json().await.unwrap();
            (status, body)
        }
    }

    async fn create_app(pool: &PgPool, owner: Uuid, name: &str) -> db::oauth::OAuthApp {
        db::oauth::create_app(
            pool,
            &NewOAuthApp {
                owner_user_id: owner,
                client_id: &tokens::oauth_client_id(),
                client_type: ClientType::Public,
                client_secret_hash: None,
                name,
                description: "Test app",
                website_url: Some("https://example.com"),
                privacy_policy_url: Some("https://example.com/privacy"),
                contact_email: Some("dev@example.com"),
                redirect_uris: &["http://127.0.0.1/cb".to_owned()],
                developer_terms_accepted_at: Utc::now(),
            },
        )
        .await
        .unwrap()
    }

    async fn issue_grant_token(
        pool: &PgPool,
        app_id: Uuid,
        user_id: Uuid,
        workspace_id: Uuid,
        scopes: &[OAuthScope],
        all_switchers: bool,
        switcher_ids: &[Uuid],
    ) -> (Uuid, String) {
        let scope_strings: Vec<String> = scopes.iter().map(|s| s.as_str().to_owned()).collect();
        let grant = db::oauth::create_or_replace_grant(
            pool,
            app_id,
            user_id,
            workspace_id,
            &scope_strings,
            all_switchers,
            switcher_ids,
        )
        .await
        .unwrap();
        let raw_access = tokens::oauth_access_token();
        let raw_refresh = tokens::oauth_refresh_token();
        let now = Utc::now();
        db::oauth::issue_tokens(
            pool,
            grant.id,
            &tokens::hash_text(&raw_access),
            now + db::oauth::ACCESS_TOKEN_TTL,
            &tokens::hash_text(&raw_refresh),
            now + Duration::days(90),
        )
        .await
        .unwrap();
        (grant.id, raw_access)
    }

    async fn add_member(
        pool: &PgPool,
        workspace_id: Uuid,
        inviter: Uuid,
        user_id: Uuid,
        role: WorkspaceRoleEnum,
    ) {
        let invite_token = tokens::generate();
        let hash = tokens::hash(&invite_token);
        db::invites::create(
            pool,
            workspace_id,
            role,
            inviter,
            &hash,
            Utc::now() + Duration::days(1),
        )
        .await
        .unwrap();
        db::invites::accept(pool, &hash, user_id).await.unwrap();
    }

    #[test]
    fn v1_openapi_defines_oauth2_and_bearer_schemes() {
        let spec = serde_json::to_value(super::openapi()).unwrap();
        let schemes = &spec["components"]["securitySchemes"];
        assert_eq!(schemes["oauth2"]["type"], "oauth2");
        let flow = &schemes["oauth2"]["flows"]["authorizationCode"];
        assert_eq!(schemes["oauth2"]["flows"].as_object().unwrap().len(), 1);
        assert_eq!(spec["servers"][0]["url"], "https://noalbs.com/api/v1");
        assert_eq!(
            flow["authorizationUrl"],
            "https://noalbs.com/oauth/authorize"
        );
        assert_eq!(flow["tokenUrl"], "https://noalbs.com/api/oauth/token");
        let scopes = flow["scopes"].as_object().unwrap();
        assert_eq!(scopes.len(), 7);
        for scope in OAuthScope::ALL {
            assert!(!scopes[scope.as_str()].as_str().unwrap().trim().is_empty());
        }
        assert_eq!(schemes["bearerAuth"]["type"], "http");
        assert_eq!(schemes["bearerAuth"]["scheme"], "bearer");
        assert_eq!(schemes["bearerAuth"]["bearerFormat"], "opaque");
    }

    #[test]
    fn v1_openapi_accepts_redacted_belabox_details() {
        let v1 = serde_json::to_value(super::openapi()).unwrap();
        let dashboard = serde_json::to_value(crate::app::openapi()).unwrap();
        let schemas = &v1["components"]["schemas"];
        let dashboard_schemas = &dashboard["components"]["schemas"];
        for (name, fields) in [
            (
                "BelaboxDetails",
                &[
                    "wifi",
                    "modems",
                    "relay_servers",
                    "relay_accounts",
                    "result",
                ][..],
            ),
            (
                "BelaboxStreamSettings",
                &[
                    "relay_server",
                    "relay_account",
                    "srtla_address",
                    "srtla_port",
                ][..],
            ),
        ] {
            let schema = &schemas[name];
            let required = schema["required"].as_array().unwrap();
            let full = &dashboard_schemas[name];
            assert_eq!(schema["properties"], full["properties"], "{name}");
            let expected: Vec<_> = full["required"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|field| !fields.contains(&field.as_str().unwrap()))
                .collect();
            assert_eq!(required.iter().collect::<Vec<_>>(), expected, "{name}");
            for field in fields {
                assert!(
                    schema["properties"].get(field).is_some(),
                    "missing {name}.{field}"
                );
                assert!(
                    !required.contains(&json!(field)),
                    "redacted {name}.{field} is required"
                );
            }
        }
    }

    #[test]
    fn v1_openapi_matches_scoped_route_table() {
        let v1_doc = super::openapi();
        let paths = &v1_doc.paths.paths;
        assert!(paths.contains_key("/workspaces/{workspace_id}/switchers"));
        assert!(paths.contains_key("/workspaces/{workspace_id}/switchers/{switcher_id}"));
        assert!(paths.contains_key("/workspaces/{workspace_id}/switchers/{switcher_id}/obs/scene"));
        let plan_path = "/workspaces/{workspace_id}/plan";
        let public_plan = serde_json::to_value(&v1_doc.paths.paths[plan_path]).unwrap();
        assert_eq!(
            public_plan["get"]["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/PublicWorkspacePlanDto"
        );
        let declared: BTreeSet<_> = V1_ROUTES
            .iter()
            .map(|(method, path, _)| (method.as_str().to_ascii_lowercase(), *path))
            .collect();
        assert_eq!(declared.len(), V1_ROUTES.len(), "duplicate route metadata");

        let mut documented = BTreeSet::new();
        for (path, item) in paths {
            for (method, operation) in [
                ("get", &item.get),
                ("put", &item.put),
                ("post", &item.post),
                ("delete", &item.delete),
                ("options", &item.options),
                ("head", &item.head),
                ("patch", &item.patch),
                ("trace", &item.trace),
                ("query", &item.query),
            ] {
                if operation.is_some() {
                    documented.insert((method.to_owned(), path.as_str()));
                }
            }
            documented.extend(
                item.additional_operations
                    .keys()
                    .map(|method| (method.to_ascii_lowercase(), path.as_str())),
            );
        }
        assert_eq!(documented, declared, "v1 OpenAPI and scope metadata differ");

        let tags: BTreeSet<_> = v1_doc
            .tags
            .as_ref()
            .unwrap()
            .iter()
            .map(|tag| {
                assert!(
                    tag.description
                        .as_deref()
                        .is_some_and(|description| !description.trim().is_empty()),
                    "missing description for {}",
                    tag.name
                );
                tag.name.as_str()
            })
            .collect();
        let mut used_tags = BTreeSet::new();
        let spec = serde_json::to_value(&v1_doc).unwrap();
        for (method, path, scope) in V1_ROUTES {
            let operation = &spec["paths"][path][method.as_str().to_ascii_lowercase()];
            assert_eq!(
                operation["security"],
                json!([{"oauth2": [scope.as_str()]}]),
                "{method} {path}"
            );
            assert!(
                ["description", "summary"].iter().any(|field| {
                    operation[field]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty())
                }),
                "{method} {path} lacks a description or summary"
            );
            let operation_tags = operation["tags"].as_array().unwrap();
            assert!(!operation_tags.is_empty(), "{method} {path} has no tags");
            used_tags.extend(operation_tags.iter().map(|tag| tag.as_str().unwrap()));
            let auth = &operation["responses"]["401"];
            assert!(
                auth["description"]
                    .as_str()
                    .unwrap()
                    .contains("WWW-Authenticate: Bearer")
            );
            assert!(auth["headers"]["WWW-Authenticate"].is_object());
            let forbidden = &operation["responses"]["403"];
            let description = forbidden["description"].as_str().unwrap();
            assert!(
                description.contains("insufficient_scope"),
                "{method} {path}"
            );
            assert!(
                description.contains("workspace_not_in_grant"),
                "{method} {path}"
            );
            if path.contains("{switcher_id}") {
                assert!(
                    description.contains("switcher_not_in_grant"),
                    "{method} {path}"
                );
            }
            assert!(forbidden["headers"]["WWW-Authenticate"].is_object());
            let responses = operation["responses"].as_object().unwrap();
            let rejected = &responses["429"];
            assert!(
                rejected["description"]
                    .as_str()
                    .unwrap()
                    .contains("rate_limited"),
                "{method} {path}"
            );
            assert_eq!(
                rejected["content"]["application/json"]["schema"]["$ref"],
                "#/components/schemas/ErrorBody",
                "{method} {path}"
            );
            assert_eq!(
                rejected["headers"]["Retry-After"]["schema"]["type"], "integer",
                "{method} {path}"
            );
            for (status, response) in responses {
                for header in [
                    "X-RateLimit-Limit",
                    "X-RateLimit-Remaining",
                    "X-RateLimit-Reset",
                ] {
                    assert_eq!(
                        response["headers"][header]["schema"]["type"], "integer",
                        "{method} {path}: {status} {header}"
                    );
                }
            }
        }
        assert_eq!(tags, used_tags);

        let dashboard_doc = crate::app::openapi();
        let dashboard_plan = serde_json::to_value(&dashboard_doc.paths.paths[plan_path]).unwrap();
        assert_eq!(
            dashboard_plan["get"]["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/WorkspacePlanDto"
        );
        assert!(
            !dashboard_doc
                .paths
                .paths
                .keys()
                .any(|p| p.starts_with("/v1/")),
            "dashboard OpenAPI should remain unchanged"
        );
    }

    #[test]
    fn v1_openapi_documents_redacted_belabox_details_and_sse_payloads() {
        let spec = serde_json::to_value(super::openapi()).unwrap();
        let schemas = &spec["components"]["schemas"];
        let dashboard = serde_json::to_value(crate::app::openapi()).unwrap();
        let dashboard_details = &dashboard["components"]["schemas"]["BelaboxDetails"];
        for (name, fields) in [
            (
                "BelaboxDetails",
                &[
                    "wifi",
                    "modems",
                    "relay_servers",
                    "relay_accounts",
                    "result",
                ][..],
            ),
            (
                "BelaboxStreamSettings",
                &[
                    "relay_server",
                    "relay_account",
                    "srtla_address",
                    "srtla_port",
                ][..],
            ),
        ] {
            let schema = &schemas[name];
            let required = schema["required"].as_array().unwrap();
            for field in fields {
                assert!(
                    schema["properties"].get(field).is_some(),
                    "missing {name}.{field}"
                );
                assert!(
                    !required.contains(&json!(field)),
                    "redacted {name}.{field} is required"
                );
            }
        }
        assert!(
            schemas["BelaboxDetails"]["required"]
                .as_array()
                .unwrap()
                .contains(&json!("streaming"))
        );
        assert!(
            dashboard_details["required"]
                .as_array()
                .unwrap()
                .contains(&json!("wifi"))
        );

        for (path, events) in [
            (
                v1_path!(S, "/live"),
                &[
                    ("status", "SwitcherStatus", true),
                    ("belabox", "BelaboxStatus", true),
                    ("moblin", "MoblinStatus", true),
                    ("stats", "StatsSample", false),
                    ("event", "SwitcherEvent", false),
                ][..],
            ),
            (
                v1_path!(S, "/obs/audio/live"),
                &[("audio", "AudioUpdate", false)][..],
            ),
        ] {
            let content =
                &spec["paths"][path]["get"]["responses"]["200"]["content"]["text/event-stream"];
            assert_eq!(content["schema"]["type"], "string");
            for (name, schema, nullable) in events {
                assert!(schemas.get(schema).is_some(), "missing {schema}");
                let reference = json!({"$ref": format!("#/components/schemas/{schema}")});
                let payload = if *nullable {
                    json!({"oneOf": [reference, {"type": "null"}]})
                } else {
                    reference
                };
                assert_eq!(content["x-sse-events"][name], payload);
            }
        }
    }

    #[test]
    fn dashboard_openapi_matches_checked_in_json_byte_for_byte() {
        let checked_in = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../web/dashboard/openapi.json",
        ))
        .unwrap();
        let generated = crate::app::openapi().to_pretty_json().unwrap() + "\n";
        assert!(
            generated == checked_in,
            "dashboard OpenAPI differs from web/dashboard/openapi.json"
        );
    }

    // The route tests need empty JetStream feeds and a live audio subscription.
    async fn route_test_nats() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let (read, mut write) = socket.into_split();
            write
                .write_all(b"INFO {\"max_payload\":1048576,\"jetstream\":true}\r\n")
                .await
                .unwrap();
            let mut read = BufReader::new(read);
            let mut line = String::new();
            let mut subscriptions = Vec::new();
            while read.read_line(&mut line).await.unwrap() != 0 {
                let words: Vec<_> = line.split_ascii_whitespace().collect();
                match words.as_slice() {
                    ["PING"] => write.write_all(b"PONG\r\n").await.unwrap(),
                    ["SUB", subject, sid] => {
                        subscriptions.push((subject.to_string(), sid.to_string()));
                    }
                    ["UNSUB", sid] => subscriptions.retain(|(_, id)| id != sid),
                    ["HPUB", _, _, _, len] => {
                        let mut body = vec![0; len.parse::<usize>().unwrap() + 2];
                        read.read_exact(&mut body).await.unwrap();
                    }
                    ["PUB", subject, len] => {
                        let len = len.parse::<usize>().unwrap();
                        let mut body = vec![0; len + 2];
                        read.read_exact(&mut body).await.unwrap();
                        for (_, sid) in subscriptions.iter().filter(|(sub, _)| sub == subject) {
                            write
                                .write_all(format!("MSG {subject} {sid} {len}\r\n").as_bytes())
                                .await
                                .unwrap();
                            write.write_all(&body).await.unwrap();
                        }
                    }
                    ["PUB", subject, reply, len] => {
                        let mut body = vec![0; len.parse::<usize>().unwrap() + 2];
                        read.read_exact(&mut body).await.unwrap();
                        let time = "2026-01-01T00:00:00Z";
                        let response = if let Some(name) =
                            subject.strip_prefix("$JS.API.STREAM.INFO.")
                        {
                            let config = async_nats::jetstream::stream::Config {
                                name: name.to_owned(),
                                max_messages_per_subject: 1,
                                ..Default::default()
                            };
                            json!({
                                "config": config, "created": time,
                                "state": {"messages": 0, "bytes": 0, "first_seq": 0,
                                    "first_ts": time, "last_seq": 0, "last_ts": time,
                                    "consumer_count": 0}
                            })
                        } else if let Some(consumer) =
                            subject.strip_prefix("$JS.API.CONSUMER.CREATE.")
                        {
                            let stream_name = consumer.split('.').next().unwrap();
                            let request: Value =
                                serde_json::from_slice(&body[..body.len() - 2]).unwrap();
                            let sequence = json!({"consumer_seq": 0, "stream_seq": 0});
                            json!({
                                "stream_name": stream_name, "name": Uuid::new_v4(), "created": time,
                                "config": request["config"],
                                "delivered": sequence, "ack_floor": sequence,
                                "num_ack_pending": 0, "num_redelivered": 0,
                                "num_waiting": 0, "num_pending": 0
                            })
                        } else if subject.starts_with("$JS.API.STREAM.MSG.GET.") {
                            json!({"error": {"code": 404, "err_code": 10037, "description": "no message found"}})
                        } else {
                            line.clear();
                            continue;
                        };
                        let response = response.to_string();
                        let (_, sid) = subscriptions
                            .iter()
                            .find(|(sub, _)| {
                                sub.strip_suffix('*')
                                    .is_some_and(|prefix| reply.starts_with(prefix))
                                    || sub == reply
                            })
                            .unwrap();
                        write
                            .write_all(
                                format!("MSG {reply} {sid} {}\r\n{response}\r\n", response.len())
                                    .as_bytes(),
                            )
                            .await
                            .unwrap();
                    }
                    ["CONNECT", ..] | ["UNSUB", ..] => {}
                    _ => panic!("unexpected NATS operation: {line}"),
                }
                line.clear();
            }
        });
        (format!("nats://{addr}"), task)
    }

    fn route_path(template: &str, workspace: Uuid, switcher: Uuid) -> String {
        let mut path = "/v1".to_owned();
        for (i, segment) in template.split('/').enumerate().skip(1) {
            path.push('/');
            match segment {
                "{workspace_id}" => path.push_str(&workspace.to_string()),
                "{switcher_id}" => path.push_str(&switcher.to_string()),
                "{platform}" => path.push_str("twitch"),
                "{command}" => path.push_str("bitrate"),
                _ if segment.starts_with('{') => {
                    path.push_str(&Uuid::from_u128(0x100 + i as u128).to_string());
                }
                _ => path.push_str(segment),
            }
        }
        path
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn v1_sse_caps_open_streams_per_grant_and_user(pool: PgPool) {
        let (nats, nats_task) = route_test_nats().await;
        let (_stop, stopping) = tokio::sync::watch::channel(false);
        let mut state = ApiState::for_route_tests(pool.clone(), &nats, stopping).await;
        Arc::get_mut(&mut state.limits).unwrap().oauth_streams =
            crate::rate_limit::OpenStreams::new(1, 2);
        let api = Router::new()
            .nest("/v1", super::mount(super::router(), &state))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let client = reqwest::Client::new();

        let owner = db::users::create(&pool).await.unwrap().id;
        let workspace = db::workspaces::create(&pool, owner, "caps", "Caps")
            .await
            .unwrap()
            .id;
        let switcher = db::switchers::create(&pool, workspace, "Live", b"live")
            .await
            .unwrap()
            .id;
        let live = format!("{base}/v1/workspaces/{workspace}/switchers/{switcher}/live");
        let audio = format!("{base}/v1/workspaces/{workspace}/switchers/{switcher}/obs/audio/live");
        let mut tokens = Vec::new();
        for name in ["First", "Second", "Third"] {
            let app = create_app(&pool, owner, name).await;
            let (_, token) = issue_grant_token(
                &pool,
                app.id,
                owner,
                workspace,
                &[OAuthScope::SwitchersRead],
                false,
                &[switcher],
            )
            .await;
            tokens.push(token);
        }

        let open = |url: &str, token: &str| client.get(url).bearer_auth(token).send();
        let first = open(&live, &tokens[0]).await.unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        for url in [&live, &audio] {
            let over = open(url, &tokens[0]).await.unwrap();
            assert_eq!(over.status(), StatusCode::TOO_MANY_REQUESTS);
            let body: Value = over.json().await.unwrap();
            assert_eq!(body["error"]["code"], "too_many_streams");
        }
        let second = open(&audio, &tokens[1]).await.unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        let over_user = open(&live, &tokens[2]).await.unwrap();
        assert_eq!(over_user.status(), StatusCode::TOO_MANY_REQUESTS);

        drop(first);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let reopened = open(&live, &tokens[2]).await.unwrap();
                if reopened.status() == StatusCode::OK {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("closing a stream should free its place");

        drop(second);
        server.abort();
        nats_task.abort();
    }

    #[derive(Clone, Copy, Debug)]
    enum SseStop {
        Expires,
        RevokeGrant,
        DisableApp,
        RemoveSwitcher,
        RemoveMember,
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn v1_sse_outlives_the_token_and_ends_on_lost_access(pool: PgPool) {
        use std::time::Duration as StdDuration;
        use tokio::time::timeout;

        let (nats, nats_task) = route_test_nats().await;
        let (_stop, stopping) = tokio::sync::watch::channel(false);
        let mut state = ApiState::for_route_tests(pool.clone(), &nats, stopping).await;
        Arc::get_mut(&mut state.limits).unwrap().oauth_grants =
            crate::rate_limit::Limiter::new(2, StdDuration::from_secs(3600));
        let publisher = state.nats.clone();
        let api = Router::new()
            .nest("/v1", super::mount(super::router(), &state))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let client = reqwest::Client::new();

        let owner = db::users::create(&pool).await.unwrap().id;
        let workspace = db::workspaces::create(&pool, owner, "sse", "SSE")
            .await
            .unwrap()
            .id;
        let switcher = db::switchers::create(&pool, workspace, "Live", b"live")
            .await
            .unwrap()
            .id;
        let live = format!("{base}/v1/workspaces/{workspace}/switchers/{switcher}/live");
        let audio = format!("{base}/v1/workspaces/{workspace}/switchers/{switcher}/obs/audio/live");

        for scenario in [
            SseStop::Expires,
            SseStop::RevokeGrant,
            SseStop::DisableApp,
            SseStop::RemoveSwitcher,
            SseStop::RemoveMember,
        ] {
            let app = create_app(&pool, owner, &format!("{scenario:?}")).await;
            let grant = db::oauth::create_or_replace_grant(
                &pool,
                app.id,
                owner,
                workspace,
                &[OAuthScope::SwitchersRead.as_str().to_owned()],
                false,
                &[switcher],
            )
            .await
            .unwrap();
            let raw = tokens::oauth_access_token();
            let expires = matches!(scenario, SseStop::Expires);
            let expiry = Utc::now()
                + if expires {
                    Duration::seconds(1)
                } else {
                    db::oauth::ACCESS_TOKEN_TTL
                };
            let token =
                db::oauth::issue_access_token(&pool, grant.id, &tokens::hash_text(&raw), expiry)
                    .await
                    .unwrap();
            let refresh_hash = tokens::hash_text(&format!("refresh {scenario:?}"));
            sqlx::query(
                "INSERT INTO oauth_tokens (grant_id, token_kind, token_hash, expires_at)
                 VALUES ($1, 'refresh', $2, now() + interval '90 days')",
            )
            .bind(grant.id)
            .bind(&refresh_hash)
            .execute(&pool)
            .await
            .unwrap();
            assert!(
                db::oauth::is_access_token_active(&pool, token.id)
                    .await
                    .unwrap()
            );
            let last_used: Option<chrono::DateTime<Utc>> =
                sqlx::query_scalar("SELECT last_used_at FROM oauth_tokens WHERE id = $1")
                    .bind(token.id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(last_used, None);

            let is_live = matches!(scenario, SseStop::RemoveSwitcher);
            let mut response = timeout(
                StdDuration::from_secs(5),
                client
                    .get(if is_live { &live } else { &audio })
                    .bearer_auth(&raw)
                    .send(),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{scenario:?}");
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "text/event-stream"
            );

            let traffic = if is_live {
                timeout(StdDuration::from_secs(1), async {
                    let mut initial = Vec::new();
                    while !String::from_utf8_lossy(&initial).contains("event: moblin") {
                        initial.extend(
                            response
                                .chunk()
                                .await
                                .unwrap()
                                .expect("live stream closed early"),
                        );
                    }
                })
                .await
                .expect("no initial live events");
                None
            } else if matches!(scenario, SseStop::DisableApp) {
                let publisher = publisher.clone();
                let traffic = tokio::spawn(async move {
                    let mut tick = tokio::time::interval(StdDuration::from_millis(15));
                    loop {
                        tick.tick().await;
                        publisher
                            .publish(live::audio_subject(switcher), "{}".into())
                            .await
                            .unwrap();
                    }
                });
                let first = timeout(StdDuration::from_secs(1), response.chunk())
                    .await
                    .unwrap()
                    .unwrap()
                    .expect("audio stream closed early");
                assert!(String::from_utf8_lossy(&first).contains("event: audio"));
                Some(traffic)
            } else {
                assert!(
                    timeout(StdDuration::from_millis(100), response.chunk())
                        .await
                        .is_err(),
                    "idle audio stream closed before revocation"
                );
                None
            };

            match scenario {
                SseStop::Expires => {
                    tokio::time::sleep((expiry - Utc::now()).to_std().unwrap_or_default()).await;
                    assert!(db::oauth::delete_expired_tokens(&pool).await.unwrap() >= 1);
                    assert!(
                        timeout(StdDuration::from_millis(300), response.chunk())
                            .await
                            .is_err(),
                        "stream closed when its token expired"
                    );
                    // The app revoking its refresh token ends the stream, although
                    // the access token row it was opened with is already gone.
                    assert!(
                        db::oauth::revoke_token_by_hash(&pool, app.id, &refresh_hash)
                            .await
                            .unwrap()
                    );
                }
                SseStop::RevokeGrant => {
                    assert!(
                        db::oauth::revoke_grant(&pool, grant.id, "test")
                            .await
                            .unwrap()
                    );
                }
                SseStop::DisableApp => {
                    assert!(
                        db::oauth::set_app_disabled(&pool, app.id, Some("test"))
                            .await
                            .unwrap()
                    );
                }
                SseStop::RemoveSwitcher => {
                    let removed =
                        sqlx::query("DELETE FROM oauth_grant_switchers WHERE grant_id = $1")
                            .bind(grant.id)
                            .execute(&pool)
                            .await
                            .unwrap();
                    assert_eq!(removed.rows_affected(), 1);
                }
                SseStop::RemoveMember => {
                    assert!(
                        db::workspaces::remove_member(&pool, workspace, owner)
                            .await
                            .unwrap()
                    );
                }
            }
            timeout(StdDuration::from_secs(4), async {
                while response.chunk().await.unwrap().is_some() {}
            })
            .await
            .unwrap_or_else(|_| panic!("{scenario:?}: SSE did not close"));
            if let Some(traffic) = traffic {
                traffic.abort();
            }
            assert_eq!(
                db::oauth::is_access_token_active(&pool, token.id)
                    .await
                    .unwrap(),
                matches!(scenario, SseStop::RemoveSwitcher | SseStop::RemoveMember),
            );
            if matches!(scenario, SseStop::RemoveMember) {
                db::workspaces::add_member(
                    &pool,
                    workspace,
                    owner,
                    db::workspaces::WorkspaceRoleEnum::Owner,
                )
                .await
                .unwrap();
            }
        }

        let app = create_app(&pool, owner, "Query string").await;
        let (_, raw) = issue_grant_token(
            &pool,
            app.id,
            owner,
            workspace,
            &[OAuthScope::SwitchersRead],
            true,
            &[],
        )
        .await;
        for url in [&live, &audio] {
            for param in ["access_token", "token"] {
                let response = client
                    .get(url)
                    .query(&[(param, &raw)])
                    .send()
                    .await
                    .map_err(reqwest::Error::without_url)
                    .unwrap();
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{param}");
                assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
            }
        }

        let open_stream = |url: &str| {
            timeout(
                StdDuration::from_secs(3),
                client.get(url).bearer_auth(&raw).send(),
            )
        };
        let mut live_stream = open_stream(&live).await.unwrap().unwrap();
        assert_eq!(live_stream.status(), StatusCode::OK);
        assert_eq!(live_stream.headers()["x-ratelimit-limit"], "2");
        assert_eq!(live_stream.headers()["x-ratelimit-remaining"], "1");
        timeout(StdDuration::from_secs(3), async {
            let mut events = Vec::new();
            while !String::from_utf8_lossy(&events).contains("event: moblin") {
                events.extend(live_stream.chunk().await.unwrap().unwrap());
            }
            assert!(String::from_utf8_lossy(&events).contains("event: status"));
        })
        .await
        .unwrap();

        let mut audio_stream = open_stream(&audio).await.unwrap().unwrap();
        assert_eq!(audio_stream.status(), StatusCode::OK);
        assert_eq!(audio_stream.headers()["x-ratelimit-remaining"], "0");
        for url in [&live, &audio] {
            let rejected = open_stream(url).await.unwrap().unwrap();
            assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(rejected.headers()["x-ratelimit-limit"], "2");
            assert_eq!(rejected.headers()["x-ratelimit-remaining"], "0");
            assert!(rejected.headers().contains_key("x-ratelimit-reset"));
            assert!(
                rejected.headers()[header::RETRY_AFTER]
                    .to_str()
                    .unwrap()
                    .parse::<u64>()
                    .unwrap()
                    > 0
            );
            assert_eq!(rejected.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
            assert_eq!(
                rejected.json::<Value>().await.unwrap()["error"]["code"],
                "rate_limited"
            );
        }
        timeout(StdDuration::from_secs(3), async {
            for _ in 0..2 {
                publisher
                    .publish(live::audio_subject(switcher), "{}".into())
                    .await
                    .unwrap();
                let event = audio_stream.chunk().await.unwrap().unwrap();
                assert!(String::from_utf8_lossy(&event).contains("event: audio"));
            }
        })
        .await
        .unwrap();
        server.abort();
        nats_task.abort();
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn every_real_v1_route_enforces_scope_and_grant_boundary(pool: PgPool) {
        let (nats, nats_task) = route_test_nats().await;
        let (_stop, stopping) = tokio::sync::watch::channel(false);
        let mut state = ApiState::for_route_tests(pool.clone(), &nats, stopping).await;
        state.dashboard_url = "https://staging.example".into();
        let untagged = super::with_bearer_auth(utoipa_axum::router::OpenApiRouter::new().route(
            "/workspaces/{workspace_id}/untagged",
            get(test_untagged_workspace),
        ));
        let api = Router::new()
            .merge(crate::routes::oauth::protocol::router())
            .nest("/v1", super::mount(super::router().merge(untagged), &state))
            .layer(axum::middleware::from_fn_with_state(
                crate::rate_limit::RequestLimits::from_ref(&state),
                crate::rate_limit::limit_requests,
            ))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let client = reqwest::Client::new();

        let metadata: Value = client
            .get(format!("{base}/.well-known/oauth-authorization-server"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let spec: Value = client
            .get(format!("{base}/v1/openapi.json"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(metadata["issuer"], "https://staging.example");
        assert_eq!(spec["servers"][0]["url"], "https://staging.example/api/v1");
        let flow = &spec["components"]["securitySchemes"]["oauth2"]["flows"]["authorizationCode"];
        assert_eq!(flow["authorizationUrl"], metadata["authorization_endpoint"]);
        assert_eq!(flow["tokenUrl"], metadata["token_endpoint"]);

        let owner = db::users::create(&pool).await.unwrap().id;
        let workspace = db::workspaces::create(&pool, owner, "target", "Target")
            .await
            .unwrap()
            .id;
        let other_workspace = db::workspaces::create(&pool, owner, "other", "Other")
            .await
            .unwrap()
            .id;
        let allowed = db::switchers::create(&pool, workspace, "Allowed", b"allowed")
            .await
            .unwrap()
            .id;
        let excluded = db::switchers::create(&pool, workspace, "Excluded", b"excluded")
            .await
            .unwrap()
            .id;
        let app = create_app(&pool, owner, "All scopes").await;
        let (_, scoped) = issue_grant_token(
            &pool,
            app.id,
            owner,
            workspace,
            OAuthScope::ALL,
            false,
            &[allowed],
        )
        .await;
        let mut missing_scope_tokens = std::collections::HashMap::new();
        for &scope in OAuthScope::ALL {
            let app = create_app(&pool, owner, &format!("Without {scope}")).await;
            let other_scopes: Vec<_> = OAuthScope::ALL
                .iter()
                .copied()
                .filter(|candidate| *candidate != scope)
                .collect();
            let (_, token) = issue_grant_token(
                &pool,
                app.id,
                owner,
                workspace,
                &other_scopes,
                false,
                &[allowed],
            )
            .await;
            missing_scope_tokens.insert(scope.as_str(), token);
        }

        for (method, template, scope) in V1_ROUTES {
            let path = route_path(template, workspace, allowed);
            let preflight = client
                .request(Method::OPTIONS, format!("{base}{path}"))
                .header(header::ORIGIN, "https://app.example")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, method.as_str())
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "Authorization")
                .send()
                .await
                .unwrap();
            assert_eq!(
                preflight.status(),
                StatusCode::NO_CONTENT,
                "{method} {template}"
            );
            assert_eq!(
                preflight.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
                "*"
            );
            assert!(
                preflight.headers()[header::ACCESS_CONTROL_ALLOW_HEADERS]
                    .to_str()
                    .unwrap()
                    .contains("Authorization")
            );
            assert!(!preflight.headers().contains_key("x-ratelimit-remaining"));

            let response = client
                .request(method.clone(), format!("{base}{path}"))
                .header(header::ORIGIN, "https://app.example")
                .bearer_auth(&missing_scope_tokens[scope.as_str()])
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{method} {template}"
            );
            assert_eq!(
                response.headers().get(header::WWW_AUTHENTICATE).unwrap(),
                r#"Bearer error="insufficient_scope""#,
                "{method} {template}"
            );
            assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
            let exposed = response.headers()[header::ACCESS_CONTROL_EXPOSE_HEADERS]
                .to_str()
                .unwrap();
            assert!(
                exposed.contains("WWW-Authenticate") && exposed.contains("X-RateLimit-Remaining")
            );
            for name in [
                "x-ratelimit-limit",
                "x-ratelimit-remaining",
                "x-ratelimit-reset",
            ] {
                assert!(
                    response.headers()[name]
                        .to_str()
                        .unwrap()
                        .parse::<u64>()
                        .is_ok(),
                    "{method} {template}: {name}"
                );
            }
            let body: Value = response.json().await.unwrap();
            assert_eq!(
                body["error"]["code"], "insufficient_scope",
                "{method} {template}"
            );

            let (path, code) = if template.contains("{switcher_id}") {
                (
                    route_path(template, workspace, excluded),
                    "switcher_not_in_grant",
                )
            } else {
                (
                    route_path(template, other_workspace, allowed),
                    "workspace_not_in_grant",
                )
            };
            let response = client
                .request(method.clone(), format!("{base}{path}"))
                .bearer_auth(&scoped)
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{method} {template}"
            );
            assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
            assert!(response.headers().contains_key("x-ratelimit-remaining"));
            let body: Value = response.json().await.unwrap();
            assert_eq!(body["error"]["code"], code, "{method} {template}");
        }

        let response = client
            .request(
                Method::GET,
                format!("{base}/v1/workspaces/{workspace}/untagged"),
            )
            .bearer_auth(&scoped)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers()[header::WWW_AUTHENTICATE],
            r#"Bearer error="invalid_token""#
        );
        server.abort();
        nats_task.abort();
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn settings_updates_return_only_the_updated_part(pool: PgPool) {
        let (nats, nats_task) = route_test_nats().await;
        let (_stop, stopping) = tokio::sync::watch::channel(false);
        let state = ApiState::for_route_tests(pool.clone(), &nats, stopping).await;
        let api = Router::new()
            .nest("/v1", super::mount(super::router(), &state))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let client = reqwest::Client::new();

        let owner = db::users::create(&pool).await.unwrap().id;
        let workspace = db::workspaces::create(&pool, owner, "parts", "Parts")
            .await
            .unwrap()
            .id;
        let switcher = db::switchers::create(&pool, workspace, "Main", b"parts")
            .await
            .unwrap()
            .id;
        let app = create_app(&pool, owner, "Manage only").await;
        let (_, token) = issue_grant_token(
            &pool,
            app.id,
            owner,
            workspace,
            &[OAuthScope::SwitchersManage],
            true,
            &[],
        )
        .await;

        let scene = Uuid::new_v4();
        let updates = [
            (
                "triggers",
                json!({ "low": 900, "offline": 200, "rtt": null, "rtt_offline": 4000 }),
            ),
            (
                "scenes",
                json!({
                    "live": scene, "low": null, "offline": Uuid::new_v4(), "starting": null,
                    "ending": null, "privacy": null, "refresh": null,
                }),
            ),
            (
                "behaviour",
                json!({
                    "bitrate_switcher_enabled": false,
                    "only_switch_when_streaming": false,
                    "instantly_switch_on_recover": false,
                    "auto_switch_notification": true,
                    "dashboard_switch_notification": true,
                    "retry_attempts": 7,
                    "auto_stop_on_raid": true,
                    "announce_raid": true,
                    "switch_to_offline_on_raid": true,
                    "record_while_streaming": true,
                    "recording_scene_ids": [scene],
                    "switch_to_starting": true,
                    "switch_to_live": true,
                    "offline_timeout": 30,
                    "ending_timeout": null,
                }),
            ),
        ];
        for (part, request) in updates {
            let response = client
                .put(format!(
                    "{base}/v1/workspaces/{workspace}/switchers/{switcher}/{part}"
                ))
                .bearer_auth(&token)
                .json(&request)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{part}");
            assert_eq!(response.json::<Value>().await.unwrap(), request, "{part}");

            let stored: SwitcherDto = db::switchers::get(&pool, switcher)
                .await
                .unwrap()
                .unwrap()
                .into();
            assert_eq!(
                serde_json::to_value(stored).unwrap()[part],
                request,
                "{part}"
            );
        }
        server.abort();
        nats_task.abort();
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn tenant_isolation_scopes_and_switcher_boundaries(pool: PgPool) {
        let server = TestServer::start(pool.clone()).await;

        let alice = db::users::create(&pool).await.unwrap().id;
        sqlx::query(
            "INSERT INTO oauth2_connections (user_id, provider, access_token, provider_id, provider_username)
             VALUES ($1, 'TWITCH'::oauth2_provider, 'tok', 'alice-1', 'Alice')",
        )
        .bind(alice)
        .execute(&pool)
        .await
        .unwrap();

        let ws_a = db::workspaces::create(&pool, alice, "ws-a", "Workspace A")
            .await
            .unwrap()
            .id;
        let ws_b = db::workspaces::create(&pool, alice, "ws-b", "Workspace B")
            .await
            .unwrap()
            .id;
        let sw_a1 = db::switchers::create(&pool, ws_a, "Main", b"tok-a1")
            .await
            .unwrap()
            .id;
        let sw_a2 = db::switchers::create(&pool, ws_a, "Backup", b"tok-a2")
            .await
            .unwrap()
            .id;
        let sw_b1 = db::switchers::create(&pool, ws_b, "Other", b"tok-b1")
            .await
            .unwrap()
            .id;

        let app = create_app(&pool, alice, "Stream Deck").await;

        // Grant covering only ws_a + [sw_a1] with switchers:read only.
        let (_, token) = issue_grant_token(
            &pool,
            app.id,
            alice,
            ws_a,
            &[OAuthScope::SwitchersRead],
            false,
            &[sw_a1],
        )
        .await;

        // List switchers returns only sw_a1 (boundary enforced).
        let (status, body) = server
            .get_bearer(&format!("/v1/workspaces/{ws_a}/switchers"), &token)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!([sw_a1]));

        // Reading sw_a1 succeeds; reading sw_a2 (outside grant) is 403 switcher_not_in_grant.
        let (status, body) = server
            .get_bearer(&format!("/v1/workspaces/{ws_a}/switchers/{sw_a1}"), &token)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["id"], json!(sw_a1));

        let (status, body) = server
            .get_bearer(&format!("/v1/workspaces/{ws_a}/switchers/{sw_a2}"), &token)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "switcher_not_in_grant");

        // Tenant isolation: Alice owns ws_b, yet a ws_a token is rejected on ws_b.
        let (status, body) = server
            .get_bearer(&format!("/v1/workspaces/{ws_b}/switchers/{sw_b1}"), &token)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "workspace_not_in_grant");

        // Missing scope: switchers:read cannot hit switchers:control.
        let (status, body) = server
            .post_bearer(
                &format!("/v1/workspaces/{ws_a}/switchers/{sw_a1}/obs/scene"),
                &token,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "insufficient_scope");

        // Grant with all_switchers = true and switchers:control sees future switchers
        // and formats activity display_name as "Name (App name)".
        let (_, all_token) = issue_grant_token(
            &pool,
            app.id,
            alice,
            ws_a,
            &[OAuthScope::SwitchersRead, OAuthScope::SwitchersControl],
            true,
            &[],
        )
        .await;
        let sw_a3 = db::switchers::create(&pool, ws_a, "Future", b"tok-a3")
            .await
            .unwrap()
            .id;

        let (status, body) = server
            .get_bearer(&format!("/v1/workspaces/{ws_a}/switchers"), &all_token)
            .await;
        assert_eq!(status, StatusCode::OK);
        let listed: Vec<Uuid> = serde_json::from_value(body).unwrap();
        assert!(listed.contains(&sw_a1));
        assert!(listed.contains(&sw_a2));
        assert!(listed.contains(&sw_a3));

        let (status, body) = server
            .post_bearer(
                &format!("/v1/workspaces/{ws_a}/switchers/{sw_a3}/obs/scene"),
                &all_token,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["by"], "Alice (Stream Deck)");
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn role_downgrade_removal_admins_only_suspension_and_no_staff_support(pool: PgPool) {
        let server = TestServer::start(pool.clone()).await;

        let owner = db::users::create(&pool).await.unwrap().id;
        let member = db::users::create(&pool).await.unwrap().id;
        let staff = db::users::create(&pool).await.unwrap().id;
        sqlx::query("UPDATE users SET staff = true WHERE id = $1")
            .bind(staff)
            .execute(&pool)
            .await
            .unwrap();

        let ws = db::workspaces::create(&pool, owner, "studio", "Studio")
            .await
            .unwrap()
            .id;
        let sw = db::switchers::create(&pool, ws, "Main", b"tok-main")
            .await
            .unwrap()
            .id;
        add_member(&pool, ws, owner, member, WorkspaceRoleEnum::Admin).await;

        let app = create_app(&pool, owner, "Remote").await;
        let (_, member_token) = issue_grant_token(
            &pool,
            app.id,
            member,
            ws,
            &[
                OAuthScope::SwitchersRead,
                OAuthScope::SwitchersControl,
                OAuthScope::SwitchersManage,
            ],
            true,
            &[],
        )
        .await;

        // As Admin, member can manage and control.
        let (status, _) = server
            .post_bearer(
                &format!("/v1/workspaces/{ws}/switchers/{sw}/manage"),
                &member_token,
            )
            .await;
        assert_eq!(status, StatusCode::OK);

        // Downgrade to Operator: immediately loses SwitcherManage, keeps SwitcherControl.
        db::workspaces::update_member_role(&pool, ws, member, WorkspaceRoleEnum::Operator)
            .await
            .unwrap();
        let (status, body) = server
            .post_bearer(
                &format!("/v1/workspaces/{ws}/switchers/{sw}/manage"),
                &member_token,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "forbidden");

        let (status, _) = server
            .post_bearer(
                &format!("/v1/workspaces/{ws}/switchers/{sw}/obs/scene"),
                &member_token,
            )
            .await;
        assert_eq!(status, StatusCode::OK);

        // Turn on "only admins can connect apps": operator's grant stops working immediately,
        // while owner's grant still works.
        db::workspaces::set_apps_admins_only(&pool, ws, true)
            .await
            .unwrap();
        let (status, body) = server
            .get_bearer(
                &format!("/v1/workspaces/{ws}/switchers/{sw}"),
                &member_token,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "admins_only_apps");

        let (_, owner_token) = issue_grant_token(
            &pool,
            app.id,
            owner,
            ws,
            &[OAuthScope::SwitchersRead, OAuthScope::SwitchersControl],
            true,
            &[],
        )
        .await;
        let (status, _) = server
            .get_bearer(&format!("/v1/workspaces/{ws}/switchers/{sw}"), &owner_token)
            .await;
        assert_eq!(status, StatusCode::OK);

        // Turn admins-only back off and remove member: all access ends immediately.
        db::workspaces::set_apps_admins_only(&pool, ws, false)
            .await
            .unwrap();
        db::workspaces::remove_member(&pool, ws, member)
            .await
            .unwrap();
        let (status, body) = server
            .get_bearer(
                &format!("/v1/workspaces/{ws}/switchers/{sw}"),
                &member_token,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "forbidden");

        // Suspended workspace: read still works, control returns 403 workspace_suspended.
        db::workspaces::set_suspension(&pool, ws, Some("Abuse"))
            .await
            .unwrap();
        let (status, _) = server
            .get_bearer(&format!("/v1/workspaces/{ws}/switchers/{sw}"), &owner_token)
            .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = server
            .post_bearer(
                &format!("/v1/workspaces/{ws}/switchers/{sw}/obs/scene"),
                &owner_token,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "workspace_suspended");
        db::workspaces::set_suspension(&pool, ws, None)
            .await
            .unwrap();

        // Staff user with an active support grant (not a member) NEVER gets Via::Support
        // via a bearer token, and even a staff member's bearer token has staff = false.
        db::support::grant(
            &pool,
            ws,
            SupportLevel::Control,
            owner,
            Utc::now() + Duration::hours(1),
        )
        .await
        .unwrap();
        let (_, staff_token) = issue_grant_token(
            &pool,
            app.id,
            staff,
            ws,
            &[OAuthScope::SwitchersRead, OAuthScope::SwitchersControl],
            true,
            &[],
        )
        .await;
        let (status, body) = server
            .get_bearer(&format!("/v1/workspaces/{ws}/switchers/{sw}"), &staff_token)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "forbidden");

        // If staff IS added as a member, bearer works as a normal member with is_staff = false.
        add_member(&pool, ws, owner, staff, WorkspaceRoleEnum::Admin).await;
        let (status, body) = server
            .post_bearer(
                &format!("/v1/workspaces/{ws}/switchers/{sw}/obs/scene"),
                &staff_token,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["is_staff"], json!(false));
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn org_team_member_can_use_bearer_on_client_workspace(pool: PgPool) {
        let server = TestServer::start(pool.clone()).await;

        let org_admin = db::users::create(&pool).await.unwrap().id;
        let org = db::organizations::create(
            &pool,
            "Agency",
            "agency",
            OrgLimits {
                max_switchers: 20,
                max_stream_servers: 10,
                max_workspace_members: 10,
                history_days: 30,
            },
            org_admin,
        )
        .await
        .unwrap();
        let team_member = db::users::create(&pool).await.unwrap().id;
        let invite_token = tokens::generate();
        let hash = tokens::hash(&invite_token);
        db::organizations::create_invite(
            &pool,
            org.id,
            OrganizationRole::Member,
            Some(org_admin),
            &hash,
            Utc::now() + Duration::days(1),
        )
        .await
        .unwrap();
        db::organizations::accept_invite(&pool, &hash, team_member)
            .await
            .unwrap();

        let client_ws = db::organizations::create_client(
            &pool,
            org.id,
            org_admin,
            "Client 1",
            "client-1",
            Some(5),
        )
        .await
        .unwrap()
        .id;
        db::workspaces::set_apps_admins_only(&pool, client_ws, true)
            .await
            .unwrap();
        let sw = db::switchers::create(&pool, client_ws, "Main", b"tok-c1")
            .await
            .unwrap()
            .id;

        let app = create_app(&pool, team_member, "Agency Tool").await;
        let (_, token) = issue_grant_token(
            &pool,
            app.id,
            team_member,
            client_ws,
            &[OAuthScope::SwitchersRead],
            true,
            &[],
        )
        .await;

        let (status, body) = server
            .get_bearer(
                &format!("/v1/workspaces/{client_ws}/switchers/{sw}"),
                &token,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["id"], json!(sw));
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn revoked_expired_disabled_app_and_route_restrictions(pool: PgPool) {
        let server = TestServer::start(pool.clone()).await;

        let owner = db::users::create(&pool).await.unwrap().id;
        let ws = db::workspaces::create(&pool, owner, "ws", "Workspace")
            .await
            .unwrap()
            .id;
        let sw = db::switchers::create(&pool, ws, "Main", b"tok")
            .await
            .unwrap()
            .id;
        let app = create_app(&pool, owner, "Deck").await;

        let (grant_id, token) = issue_grant_token(
            &pool,
            app.id,
            owner,
            ws,
            &[OAuthScope::SwitchersRead],
            true,
            &[],
        )
        .await;

        // Bearer rejected on non-v1 route (even though handler declares ScopeSwitchersRead).
        let (status, _) = server
            .get_bearer(&format!("/workspaces/{ws}/switchers/{sw}"), &token)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Bearer rejected on untagged route under /v1.
        let (status, _) = server
            .get_bearer(&format!("/v1/workspaces/{ws}/untagged"), &token)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Bearer rejected on CurrentUser route.
        let (status, _) = server.get_bearer("/auth/me", &token).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Cookie auth is completely unchanged on non-v1 and CurrentUser routes.
        let connection_id: Uuid = sqlx::query_scalar(
            "INSERT INTO oauth2_connections (user_id, provider, access_token, provider_id, provider_username)
             VALUES ($1, 'TWITCH'::oauth2_provider, 'tok', 'owner-1', 'Owner')
             RETURNING id",
        )
        .bind(owner)
        .fetch_one(&pool)
        .await
        .unwrap();
        let session =
            db::sessions::create(&pool, connection_id, Utc::now() + Duration::days(1), None)
                .await
                .unwrap();
        let (status, body) = server
            .get_cookie(&format!("/workspaces/{ws}/switchers/{sw}"), session.id)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["id"], json!(sw));

        let (status, body) = server.get_cookie("/auth/me", session.id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!(owner));

        // Disabled app immediately invalidates bearer tokens.
        db::oauth::set_app_disabled(&pool, app.id, Some("abuse"))
            .await
            .unwrap();
        let (status, _) = server
            .get_bearer(&format!("/v1/workspaces/{ws}/switchers/{sw}"), &token)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Re-enabling app restores it.
        db::oauth::set_app_disabled(&pool, app.id, None)
            .await
            .unwrap();
        let (status, _) = server
            .get_bearer(&format!("/v1/workspaces/{ws}/switchers/{sw}"), &token)
            .await;
        assert_eq!(status, StatusCode::OK);

        // Revoked grant invalidates bearer token.
        db::oauth::revoke_grant(&pool, grant_id, "user_revoked")
            .await
            .unwrap();
        let (status, _) = server
            .get_bearer(&format!("/v1/workspaces/{ws}/switchers/{sw}"), &token)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Expired token is rejected.
        let (grant2, _) = issue_grant_token(
            &pool,
            app.id,
            owner,
            ws,
            &[OAuthScope::SwitchersRead],
            true,
            &[],
        )
        .await;
        let expired_raw = tokens::oauth_access_token();
        db::oauth::issue_access_token(
            &pool,
            grant2,
            &tokens::hash_text(&expired_raw),
            Utc::now() - Duration::seconds(1),
        )
        .await
        .unwrap();
        let (status, _) = server
            .get_bearer(&format!("/v1/workspaces/{ws}/switchers/{sw}"), &expired_raw)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // RFC 6750 WWW-Authenticate headers on /v1 auth failures.
        let unauthed = server
            .client
            .get(format!(
                "{}/v1/workspaces/{ws}/switchers/{sw}",
                server.base_url
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(unauthed.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            unauthed
                .headers()
                .get(header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok()),
            Some("Bearer")
        );
        let body: serde_json::Value = unauthed.json().await.unwrap();
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("Missing access token")
        );

        let basic_resp = server
            .client
            .get(format!(
                "{}/v1/workspaces/{ws}/switchers/{sw}",
                server.base_url
            ))
            .header(header::AUTHORIZATION, "Basic dXNlcjpwYXNz")
            .send()
            .await
            .unwrap();
        assert_eq!(basic_resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            basic_resp
                .headers()
                .get(header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok()),
            Some("Bearer")
        );

        let expired_resp = server
            .client
            .get(format!(
                "{}/v1/workspaces/{ws}/switchers/{sw}",
                server.base_url
            ))
            .header(header::AUTHORIZATION, format!("Bearer {expired_raw}"))
            .send()
            .await
            .unwrap();
        assert_eq!(expired_resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            expired_resp
                .headers()
                .get(header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok()),
            Some(r#"Bearer error="invalid_token""#)
        );

        let (_, read_only_token) = issue_grant_token(
            &pool,
            app.id,
            owner,
            ws,
            &[OAuthScope::SwitchersRead],
            true,
            &[],
        )
        .await;
        let scope_resp = server
            .client
            .post(format!(
                "{}/v1/workspaces/{ws}/switchers/{sw}/obs/scene",
                server.base_url
            ))
            .header(header::AUTHORIZATION, format!("Bearer {read_only_token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(scope_resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            scope_resp
                .headers()
                .get(header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok()),
            Some(r#"Bearer error="insufficient_scope""#)
        );
    }
}
