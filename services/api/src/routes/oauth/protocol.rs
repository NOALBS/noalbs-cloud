use std::time::Duration;

use axum::{
    Form, Json, Router,
    extract::{FromRef, FromRequest, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use common::tokens;
use db::oauth::{self, ClientType, OAuthApp, OAuthScope, RefreshOutcome};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use subtle::ConstantTimeEq;
use utoipa::{OpenApi, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use super::validation::{grant_access, pkce_challenge, scopes};
use crate::{app::ApiState, permissions::AuthEnv, rate_limit::RequestLimits, routes::ErrorCode};

#[derive(Clone)]
pub(crate) struct Issuer(pub(super) String);

impl FromRef<ApiState> for Issuer {
    fn from_ref(state: &ApiState) -> Self {
        Self(state.dashboard_url.clone())
    }
}

pub(crate) fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    AuthEnv: FromRef<S>,
    Issuer: FromRef<S>,
    RequestLimits: FromRef<S>,
{
    Router::new()
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
        .route("/oauth/validate", get(validate))
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route_layer(middleware::from_fn(no_store))
        .route_layer(middleware::from_fn(super::cors::allow))
}

pub(super) async fn no_store(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

#[derive(Debug)]
struct OAuthError {
    status: StatusCode,
    error: &'static str,
    description: &'static str,
    challenge: Option<&'static str>,
    retry_after: Option<u64>,
}

impl OAuthError {
    fn bad_request(error: &'static str, description: &'static str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            error,
            description,
            challenge: None,
            retry_after: None,
        }
    }

    fn invalid_request(description: &'static str) -> Self {
        Self::bad_request("invalid_request", description)
    }

    fn invalid_client(basic: bool) -> Self {
        let mut error = Self::bad_request(
            "invalid_client",
            "Invalid client credentials or disabled app",
        );
        if basic {
            error.status = StatusCode::UNAUTHORIZED;
            error.challenge = Some("Basic realm=\"OAuth\"");
        }
        error
    }

    fn invalid_grant() -> Self {
        Self::bad_request(
            "invalid_grant",
            "Invalid, expired or revoked grant credentials",
        )
    }

    fn invalid_token() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            error: "invalid_token",
            description: "An active bearer token is required",
            challenge: Some("Bearer error=\"invalid_token\""),
            retry_after: None,
        }
    }

    fn rate_limited(wait: Duration) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            error: "slow_down",
            description: "Too many token requests; try again later",
            challenge: None,
            retry_after: Some(wait.as_secs() + u64::from(wait.subsec_nanos() > 0)),
        }
    }
}

impl IntoResponse for OAuthError {
    fn into_response(self) -> Response {
        let mut response = (
            self.status,
            Json(json!({
                "error": self.error,
                "error_description": self.description,
            })),
        )
            .into_response();
        response.extensions_mut().insert(ErrorCode(self.error));
        if let Some(challenge) = self.challenge {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static(challenge),
            );
        }
        if let Some(seconds) = self.retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}

impl From<db::Error> for OAuthError {
    fn from(error: db::Error) -> Self {
        tracing::error!(%error, "OAuth database operation failed");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: "server_error",
            description: "An unexpected error occurred",
            challenge: None,
            retry_after: None,
        }
    }
}

#[derive(Deserialize, ToSchema)]
struct TokenRequest {
    /// Either authorization_code or refresh_token.
    grant_type: String,
    client_id: Option<String>,
    client_secret: Option<String>,
    /// Required for authorization_code.
    code: Option<String>,
    /// Required for authorization_code; must match the authorization request.
    redirect_uri: Option<String>,
    /// Required for authorization_code.
    code_verifier: Option<String>,
    /// Required for refresh_token.
    refresh_token: Option<String>,
    /// Optional on refresh; if provided, must match the grant's full scope.
    scope: Option<String>,
}

#[derive(Deserialize)]
struct RevokeRequest {
    client_id: Option<String>,
    client_secret: Option<String>,
    token: String,
}

#[derive(Serialize, ToSchema)]
struct TokenResponse {
    access_token: String,
    token_type: &'static str,
    expires_in: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    scope: String,
}

#[derive(ToSchema)]
#[allow(dead_code)]
struct OAuthErrorBody {
    #[schema(example = "slow_down")]
    error: String,
    error_description: String,
}

async fn body<T: DeserializeOwned>(request: Request) -> Result<T, OAuthError> {
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim);
    if content_type.is_some_and(|value| value.eq_ignore_ascii_case("application/json")) {
        Json::<T>::from_request(request, &())
            .await
            .map(|Json(value)| value)
            .map_err(|_| OAuthError::invalid_request("Invalid JSON request body"))
    } else {
        Form::<T>::from_request(request, &())
            .await
            .map(|Form(value)| value)
            .map_err(|_| OAuthError::invalid_request("Invalid form request body"))
    }
}

fn authorization(headers: &HeaderMap) -> Option<(&str, &str)> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let header = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    let (scheme, value) = header.split_once(' ')?;
    let value = value.trim_start_matches(' ');
    (!value.is_empty() && !value.contains(char::is_whitespace)).then_some((scheme, value))
}

fn decode_basic_component(value: &str) -> String {
    let mut form = url::form_urlencoded::parse(value.as_bytes());
    match form.next() {
        Some((decoded, _)) if !value.contains(['&', '=']) => decoded.into_owned(),
        _ => value.to_owned(),
    }
}

struct ClientCredentials {
    id: String,
    secret: Option<String>,
    basic: bool,
}

fn client_credentials(
    headers: &HeaderMap,
    body_id: Option<String>,
    body_secret: Option<String>,
) -> Result<ClientCredentials, OAuthError> {
    let basic = headers.contains_key(header::AUTHORIZATION);
    let (id, secret) = if basic {
        if body_id.is_some() || body_secret.is_some() {
            return Err(OAuthError::invalid_request(
                "Use only one client authentication method",
            ));
        }
        let (_, value) = authorization(headers)
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Basic"))
            .ok_or_else(|| OAuthError::invalid_client(true))?;
        let value = STANDARD
            .decode(value)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or_else(|| OAuthError::invalid_client(true))?;
        let (id, secret) = value
            .split_once(':')
            .ok_or_else(|| OAuthError::invalid_client(true))?;
        (
            decode_basic_component(id),
            Some(decode_basic_component(secret)),
        )
    } else {
        (
            body_id.ok_or_else(|| OAuthError::invalid_client(false))?,
            body_secret,
        )
    };

    Ok(ClientCredentials { id, secret, basic })
}

fn authenticate(
    app: Option<OAuthApp>,
    credentials: ClientCredentials,
) -> Result<OAuthApp, OAuthError> {
    let ClientCredentials { secret, basic, .. } = credentials;
    let app = app
        .filter(|app| app.disabled_at.is_none())
        .ok_or_else(|| OAuthError::invalid_client(basic))?;
    let valid = match (
        app.client_type,
        secret.as_deref(),
        app.client_secret_hash.as_deref(),
    ) {
        (ClientType::Public, None, _) => true,
        (ClientType::Confidential, Some(secret), Some(hash)) => {
            bool::from(hash.as_bytes().ct_eq(tokens::hash_text(secret).as_bytes()))
        }
        _ => false,
    };
    if !valid {
        return Err(OAuthError::invalid_client(basic));
    }
    Ok(app)
}

fn required<'a>(value: Option<&'a str>, message: &'static str) -> Result<&'a str, OAuthError> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| OAuthError::invalid_request(message))
}

#[utoipa::path(post, path = "/oauth/token", tag = "oauth",
    request_body(content = TokenRequest, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = OK, description = "Token exchange succeeded", body = TokenResponse),
        (status = TOO_MANY_REQUESTS, description = "Token request rate limit exceeded; the OAuth error is slow_down and Retry-After gives the wait in seconds", body = OAuthErrorBody,
            headers(("Retry-After" = u64, description = "Seconds until another request can be attempted")))
    )
)]
async fn token(
    State(env): State<AuthEnv>,
    State(limits): State<RequestLimits>,
    request: Request,
) -> Result<Json<TokenResponse>, OAuthError> {
    let ip = limits.ip(&request);
    let headers = request.headers().clone();
    let parsed = body::<TokenRequest>(request).await.and_then(|mut params| {
        let credentials = client_credentials(
            &headers,
            params.client_id.take(),
            params.client_secret.take(),
        )?;
        Ok((params, credentials))
    });
    let client_id = parsed.as_ref().ok().map(|(_, client)| client.id.as_str());
    limits
        .oauth_token(client_id, ip)
        .await
        .map_err(OAuthError::rate_limited)?;
    let (params, credentials) = parsed?;
    let app = oauth::get_app_by_client_id(&env.db, &credentials.id).await?;
    let app = authenticate(app, credentials)?;
    let now = Utc::now();
    let access_token = tokens::oauth_access_token();
    let refresh_token = tokens::oauth_refresh_token();
    let access_hash = tokens::hash_text(&access_token);
    let refresh_hash = tokens::hash_text(&refresh_token);
    let access_expires_at = now + oauth::ACCESS_TOKEN_TTL;
    let refresh_expires_at = now + oauth::REFRESH_TOKEN_IDLE_TTL;
    let (granted, include_refresh) = match params.grant_type.as_str() {
        "authorization_code" => {
            let code = required(params.code.as_deref(), "An authorization code is required")?;
            let proof = (|| {
                let redirect =
                    required(params.redirect_uri.as_deref(), "redirect_uri is required")?;
                let verifier =
                    required(params.code_verifier.as_deref(), "code_verifier is required")?;
                let challenge = pkce_challenge(verifier).ok_or_else(OAuthError::invalid_grant)?;
                Ok::<_, OAuthError>((redirect, challenge))
            })();
            let Some(code) =
                oauth::get_granted_code(&env.db, &tokens::hash_text(code), app.id).await?
            else {
                proof?;
                return Err(OAuthError::invalid_grant());
            };
            let grant = if code.used_at.is_none()
                && let Ok((redirect, challenge)) = &proof
                && code.redirect_uri == *redirect
                && code.code_challenge == *challenge
                && code.code_challenge_method == "S256"
                && let Some(id) = code.grant_id
            {
                oauth::get_grant(&env.db, id)
                    .await?
                    .filter(|grant| grant.revoked_at.is_none())
            } else {
                None
            };
            let grant = if let Some(grant) = grant {
                let active_user = db::users::get_by_id(&env.db, code.user_id)
                    .await?
                    .is_some_and(|user| user.disabled_at.is_none());
                let access = grant_access(&env.db, code.workspace_id, code.user_id).await?;
                (active_user
                    && grant.scopes.iter().all(|scope| {
                        OAuthScope::parse(scope).is_some_and(|scope| access.scopes.contains(&scope))
                    }))
                .then_some(grant)
            } else {
                None
            };
            match oauth::exchange_granted_code(
                &env.db,
                code.id,
                app.id,
                grant.is_some(),
                &access_hash,
                access_expires_at,
                &refresh_hash,
                refresh_expires_at,
            )
            .await?
            {
                oauth::CodeExchange::Issued => {
                    (grant.ok_or_else(OAuthError::invalid_grant)?.scopes, true)
                }
                oauth::CodeExchange::Replayed => return Err(OAuthError::invalid_grant()),
                oauth::CodeExchange::Invalid => {
                    proof?;
                    return Err(OAuthError::invalid_grant());
                }
            }
        }
        "refresh_token" => {
            let refresh = required(params.refresh_token.as_deref(), "refresh_token is required")?;
            let requested_scopes = params
                .scope
                .as_deref()
                .map(|scope| {
                    scopes(scope).ok_or_else(|| {
                        OAuthError::bad_request("invalid_scope", "Unsupported scope")
                    })
                })
                .transpose()?;
            let token_hash = tokens::hash_text(refresh);
            let allowed = if let Some((user_id, workspace_id, granted)) =
                oauth::refresh_subject(&env.db, app.id, &token_hash).await?
            {
                // Every scope must still fit the member's role; a staff suspension only
                // hides control scopes in validate and does not end the grant.
                let access = grant_access(&env.db, workspace_id, user_id).await?;
                granted.iter().all(|scope| {
                    OAuthScope::parse(scope)
                        .is_some_and(|scope| access.role_scopes.contains(&scope))
                })
            } else {
                false
            };
            let public = app.client_type == ClientType::Public;
            match oauth::refresh_tokens_checked(
                &env.db,
                app.id,
                &token_hash,
                &access_hash,
                access_expires_at,
                public.then_some(refresh_hash.as_str()),
                refresh_expires_at,
                requested_scopes.as_deref(),
                allowed,
            )
            .await?
            {
                RefreshOutcome::Refreshed {
                    scopes,
                    refresh_token,
                    ..
                } => (scopes, refresh_token.is_some()),
                RefreshOutcome::InvalidScope => {
                    return Err(OAuthError::bad_request(
                        "invalid_scope",
                        "Per-token scope narrowing is not supported; omit scope or request the grant's full scopes",
                    ));
                }
                RefreshOutcome::Invalid | RefreshOutcome::ReusedRevoked { .. } => {
                    return Err(OAuthError::invalid_grant());
                }
            }
        }
        _ => {
            return Err(OAuthError::bad_request(
                "unsupported_grant_type",
                "Only authorization_code and refresh_token are supported",
            ));
        }
    };
    Ok(Json(TokenResponse {
        access_token,
        token_type: "Bearer",
        expires_in: oauth::ACCESS_TOKEN_TTL.num_seconds(),
        refresh_token: include_refresh.then_some(refresh_token),
        scope: granted.join(" "),
    }))
}

#[derive(OpenApi)]
#[openapi(paths(token))]
struct ProtocolDoc;

pub(crate) fn openapi() -> OpenApiRouter<ApiState> {
    OpenApiRouter::with_openapi(ProtocolDoc::openapi())
}

async fn revoke(State(env): State<AuthEnv>, request: Request) -> Result<StatusCode, OAuthError> {
    let headers = request.headers().clone();
    let params = body::<RevokeRequest>(request).await?;
    let token = required(Some(&params.token), "token is required")?;
    let credentials = client_credentials(&headers, params.client_id, params.client_secret)?;
    let app = oauth::get_app_by_client_id(&env.db, &credentials.id).await?;
    let app = authenticate(app, credentials)?;
    oauth::revoke_token_by_hash(&env.db, app.id, &tokens::hash_text(token)).await?;
    Ok(StatusCode::OK)
}

async fn validate(
    State(env): State<AuthEnv>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, OAuthError> {
    let token = authorization(&headers)
        .filter(|(scheme, value)| {
            scheme.eq_ignore_ascii_case("Bearer")
                && value.starts_with(tokens::OAUTH_ACCESS_TOKEN_PREFIX)
        })
        .map(|(_, token)| token)
        .ok_or_else(OAuthError::invalid_token)?;
    let active = oauth::lookup_active_access_token(&env.db, &tokens::hash_text(token))
        .await?
        .ok_or_else(OAuthError::invalid_token)?;
    let access = grant_access(&env.db, active.workspace_id, active.user.id).await?;
    let scopes: Vec<_> = active
        .scopes
        .iter()
        .filter(|scope| {
            OAuthScope::parse(scope).is_some_and(|scope| access.scopes.contains(&scope))
        })
        .collect();
    if scopes.is_empty() {
        return Err(OAuthError::invalid_token());
    }
    let app = oauth::get_app_by_id(&env.db, active.app_id)
        .await?
        .filter(|app| app.disabled_at.is_none())
        .ok_or_else(OAuthError::invalid_token)?;
    Ok(Json(json!({
        "workspace_id": active.workspace_id,
        "all_switchers": active.all_switchers,
        "switcher_ids": active.switcher_ids,
        "scopes": scopes,
        "expires_at": active.expires_at,
        "app": { "id": app.id, "client_id": app.client_id, "name": app.name },
        "user_id": active.user.id,
    })))
}

async fn metadata(State(Issuer(issuer)): State<Issuer>) -> Json<serde_json::Value> {
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/authorize"),
        "token_endpoint": format!("{issuer}/api/oauth/token"),
        "revocation_endpoint": format!("{issuer}/api/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post", "none"],
        "revocation_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post", "none"],
        "scopes_supported": OAuthScope::ALL,
    }))
}
