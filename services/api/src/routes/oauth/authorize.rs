use axum::{
    Json,
    extract::{
        Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    middleware,
};
use chrono::Utc;
use common::tokens;
use db::{
    oauth::{self, NewAuthorizationCode, OAuthApp, OAuthScope},
    workspaces::WorkspaceRoleEnum,
};
use serde::{Deserialize, Serialize};
use url::Url;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::validation::{grant_access, registered_redirect, scopes, valid_challenge};
use crate::{
    app::ApiState,
    permissions::{AuthEnv, CurrentUser},
    routes::{ApiError, ApiResult},
};

pub fn consent_openapi() -> OpenApiRouter<ApiState> {
    OpenApiRouter::new()
        .routes(routes!(authorize))
        .routes(routes!(approve))
        .routes(routes!(deny))
        .layer(middleware::from_fn(super::protocol::no_store))
}

#[derive(Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub(super) struct AuthorizeRequest {
    #[schema(value_type = String, required = false)]
    client_id: Option<String>,
    #[schema(value_type = String, required = false)]
    redirect_uri: Option<String>,
    #[schema(value_type = String, required = false)]
    scope: Option<String>,
    state: Option<String>,
    #[schema(value_type = String, required = false)]
    code_challenge: Option<String>,
    #[schema(value_type = String, required = false)]
    code_challenge_method: Option<String>,
    #[schema(value_type = String, required = false)]
    response_type: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct ApproveRequest {
    #[serde(flatten)]
    authorize: AuthorizeRequest,
    workspace_id: Uuid,
    all_switchers: bool,
    #[serde(default)]
    switcher_ids: Vec<Uuid>,
    granted_scopes: Vec<OAuthScope>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct DenyRequest {
    client_id: String,
    redirect_uri: String,
    state: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Consent {
    app: ConsentApp,
    requested_scopes: Vec<OAuthScope>,
    state: Option<String>,
    redirect_uri: String,
    workspaces: Vec<ConsentWorkspace>,
}

#[derive(Serialize, ToSchema)]
struct ConsentApp {
    id: Uuid,
    client_id: String,
    name: String,
    description: String,
    website_url: Option<String>,
    privacy_policy_url: Option<String>,
    contact_email: Option<String>,
    unverified: bool,
}

#[derive(Serialize, ToSchema)]
struct ConsentWorkspace {
    id: Uuid,
    name: String,
    slug: String,
    role: ConsentRole,
    can_authorize: bool,
    blocked_reason: Option<&'static str>,
    grantable_scopes: Vec<OAuthScope>,
    switchers: Vec<ConsentSwitcher>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum ConsentRole {
    Owner,
    Admin,
    Operator,
    Organization,
}

#[derive(Serialize, ToSchema)]
struct ConsentSwitcher {
    id: Uuid,
    name: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct ConsentRedirect {
    redirect_url: String,
}

async fn app_redirect(
    db: &db::DbPool,
    client_id: &str,
    redirect: &str,
) -> ApiResult<(OAuthApp, Url)> {
    let app = oauth::get_app_by_client_id(db, client_id)
        .await?
        .filter(|app| app.disabled_at.is_none())
        .ok_or_else(|| ApiError::bad_request("invalid_client", "Unknown or disabled app"))?;
    let url = registered_redirect(redirect, &app.redirect_uris).ok_or_else(|| {
        ApiError::bad_request(
            "invalid_redirect_uri",
            "Redirect URI is not registered for this app",
        )
    })?;
    Ok((app, url))
}

impl AuthorizeRequest {
    async fn validate(&self, db: &db::DbPool) -> ApiResult<(OAuthApp, Url, Vec<OAuthScope>)> {
        let (app, url) = app_redirect(
            db,
            self.client_id.as_deref().unwrap_or_default(),
            self.redirect_uri.as_deref().unwrap_or_default(),
        )
        .await?;
        let requested = self.requested_scopes().map_err(|error| {
            let redirect_url = redirect_url(
                url.clone(),
                "error",
                error.code(),
                Some(error.message()),
                self.state.as_deref(),
            );
            error.with_redirect_url(redirect_url)
        })?;
        Ok((app, url, requested))
    }

    fn requested_scopes(&self) -> ApiResult<Vec<OAuthScope>> {
        let response_type = self
            .response_type
            .as_deref()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::bad_request("invalid_request", "response_type is required"))?;
        if response_type != "code" {
            return Err(ApiError::bad_request(
                "unsupported_response_type",
                "Only response_type=code is supported",
            ));
        }
        if self.code_challenge_method.as_deref() != Some("S256")
            || !self.code_challenge.as_deref().is_some_and(valid_challenge)
        {
            return Err(ApiError::bad_request(
                "invalid_request",
                "A valid S256 code challenge is required",
            ));
        }
        let scope = self
            .scope
            .as_deref()
            .ok_or_else(|| ApiError::bad_request("invalid_request", "scope is required"))?;
        scopes(scope).ok_or_else(|| {
            ApiError::bad_request("invalid_scope", "At least one supported scope is required")
        })
    }
}

#[utoipa::path(get, path = "/oauth/authorize", tag = "oauth", params(AuthorizeRequest),
    responses((status = OK, body = Consent), (status = BAD_REQUEST, body = crate::routes::ErrorBody)))]
pub(super) async fn authorize(
    State(env): State<AuthEnv>,
    user: CurrentUser,
    query: Result<Query<AuthorizeRequest>, QueryRejection>,
) -> ApiResult<Json<Consent>> {
    let Query(request) = query.map_err(|_| {
        ApiError::bad_request("invalid_request", "Invalid authorize request parameters")
    })?;
    let (app, _, requested_scopes) = request.validate(&env.db).await?;
    let mut workspaces = Vec::new();
    for workspace in db::workspaces::list_summaries_including_org_team(&env.db, user.id()).await? {
        let access = grant_access(&env.db, workspace.id, user.id()).await?;
        let role = if workspace.organization_role.is_some() {
            ConsentRole::Organization
        } else {
            match workspace.role {
                Some(WorkspaceRoleEnum::Owner) => ConsentRole::Owner,
                Some(WorkspaceRoleEnum::Admin) => ConsentRole::Admin,
                Some(WorkspaceRoleEnum::Operator) => ConsentRole::Operator,
                None => continue,
            }
        };
        let switchers = db::switchers::list_summaries(&env.db, workspace.id)
            .await?
            .into_iter()
            .map(|switcher| ConsentSwitcher {
                id: switcher.id,
                name: switcher.name,
            })
            .collect();
        workspaces.push(ConsentWorkspace {
            id: workspace.id,
            name: workspace.name,
            slug: workspace.url_slug,
            role,
            can_authorize: requested_scopes
                .iter()
                .any(|scope| access.scopes.contains(scope)),
            blocked_reason: access.admins_only_blocked.then_some("admins_only"),
            grantable_scopes: access.scopes,
            switchers,
        });
    }
    Ok(Json(Consent {
        app: ConsentApp {
            id: app.id,
            client_id: app.client_id,
            name: app.name,
            description: app.description,
            website_url: app.website_url,
            privacy_policy_url: app.privacy_policy_url,
            contact_email: app.contact_email,
            unverified: true,
        },
        requested_scopes,
        state: request.state,
        redirect_uri: request.redirect_uri.unwrap_or_default(),
        workspaces,
    }))
}

#[utoipa::path(post, path = "/oauth/authorize/approve", tag = "oauth", request_body = ApproveRequest,
    responses((status = OK, body = ConsentRedirect), (status = BAD_REQUEST, body = crate::routes::ErrorBody),
        (status = FORBIDDEN, body = crate::routes::ErrorBody)))]
pub(super) async fn approve(
    State(env): State<AuthEnv>,
    user: CurrentUser,
    body: Result<Json<ApproveRequest>, JsonRejection>,
) -> ApiResult<Json<ConsentRedirect>> {
    let Json(request) = body.map_err(|_| {
        ApiError::bad_request("invalid_request", "Invalid authorize approval request")
    })?;
    let (app, url, requested_scopes) = request.authorize.validate(&env.db).await?;
    let access = grant_access(&env.db, request.workspace_id, user.id()).await?;
    if access.admins_only_blocked {
        return Err(ApiError::forbidden(
            "admins_only_apps",
            "This workspace only allows admins to connect apps",
        ));
    }
    if request.granted_scopes.is_empty()
        || request
            .granted_scopes
            .iter()
            .any(|scope| !requested_scopes.contains(scope))
    {
        return Err(ApiError::bad_request(
            "invalid_scope",
            "Select one or more of the requested scopes",
        ));
    }
    if request
        .granted_scopes
        .iter()
        .any(|scope| !access.scopes.contains(scope))
    {
        return Err(ApiError::forbidden(
            "scope_not_grantable",
            "Your workspace permissions do not allow these scopes",
        ));
    }
    let mut switcher_ids = request.switcher_ids;
    switcher_ids.sort_unstable();
    switcher_ids.dedup();
    if request.all_switchers {
        if !switcher_ids.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_switchers",
                "Do not select switchers for an entire workspace grant",
            ));
        }
    } else {
        let switchers = db::switchers::list_summaries(&env.db, request.workspace_id).await?;
        if switcher_ids.is_empty()
            || switcher_ids
                .iter()
                .any(|id| !switchers.iter().any(|switcher| switcher.id == *id))
        {
            return Err(ApiError::bad_request(
                "invalid_switchers",
                "Select switchers in this workspace",
            ));
        }
    }
    let granted_scopes = OAuthScope::ALL
        .iter()
        .filter(|scope| request.granted_scopes.contains(scope))
        .map(|scope| scope.to_string())
        .collect::<Vec<_>>();
    let code = tokens::oauth_authorization_code();
    oauth::approve_authorization(
        &env.db,
        &NewAuthorizationCode {
            code_hash: &tokens::hash_text(&code),
            app_id: app.id,
            user_id: user.id(),
            workspace_id: request.workspace_id,
            redirect_uri: request
                .authorize
                .redirect_uri
                .as_deref()
                .unwrap_or_default(),
            code_challenge: request
                .authorize
                .code_challenge
                .as_deref()
                .unwrap_or_default(),
            scopes: &granted_scopes,
            all_switchers: request.all_switchers,
            switcher_ids: &switcher_ids,
            expires_at: Utc::now() + oauth::AUTH_CODE_TTL,
        },
    )
    .await?;
    Ok(redirect(
        url,
        "code",
        &code,
        request.authorize.state.as_deref(),
    ))
}

#[utoipa::path(post, path = "/oauth/authorize/deny", tag = "oauth", request_body = DenyRequest,
    responses((status = OK, body = ConsentRedirect), (status = BAD_REQUEST, body = crate::routes::ErrorBody)))]
pub(super) async fn deny(
    State(env): State<AuthEnv>,
    _user: CurrentUser,
    body: Result<Json<DenyRequest>, JsonRejection>,
) -> ApiResult<Json<ConsentRedirect>> {
    let Json(request) = body.map_err(|_| {
        ApiError::bad_request("invalid_request", "Invalid authorize denial request")
    })?;
    let (_, url) = app_redirect(&env.db, &request.client_id, &request.redirect_uri).await?;
    Ok(redirect(
        url,
        "error",
        "access_denied",
        request.state.as_deref(),
    ))
}

fn redirect(url: Url, key: &str, value: &str, state: Option<&str>) -> Json<ConsentRedirect> {
    Json(ConsentRedirect {
        redirect_url: redirect_url(url, key, value, None, state),
    })
}

fn redirect_url(
    mut url: Url,
    key: &str,
    value: &str,
    description: Option<&str>,
    state: Option<&str>,
) -> String {
    {
        let mut query = url.query_pairs_mut();
        query.append_pair(key, value);
        if let Some(description) = description {
            query.append_pair("error_description", description);
        }
        if let Some(state) = state {
            query.append_pair("state", state);
        }
    }
    url.into()
}
