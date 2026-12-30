use axum::{
    Json,
    extract::{FromRef, Path, Query, State},
    http::StatusCode,
    middleware,
};
use axum_extra::extract::cookie::Key;
use chrono::{DateTime, Utc};
use common::tokens;
use db::{
    oauth::{self, ClientType, NewOAuthApp, OAuthApp, OAuthGrantSummary, UpdateOAuthApp},
    workspaces,
};
use serde::{Deserialize, Deserializer, Serialize};
use url::Url;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{protocol::no_store, validation};
use crate::{
    permissions::{AccountManage, AuthEnv, CurrentUser, Staff, WorkspaceAuthorized},
    routes::{ApiError, ApiResult, ErrorBody},
};

/// Apps one user may register (staff aside).
pub const MAX_OWNED_APPS: i64 = 25;

pub(crate) fn router<S>() -> OpenApiRouter<S>
where
    S: Clone + Send + Sync + 'static,
    AuthEnv: FromRef<S>,
    Key: FromRef<S>,
{
    OpenApiRouter::new()
        .routes(routes!(list_apps, create_app))
        .routes(routes!(get_app, update_app, delete_app))
        .routes(routes!(rotate_secret))
        .routes(routes!(list_grants))
        .routes(routes!(revoke_grant))
        .routes(routes!(list_workspace_grants))
        .routes(routes!(revoke_workspace_grant))
        .routes(routes!(update_workspace_oauth_settings))
        .routes(routes!(staff_list_apps))
        .routes(routes!(staff_disable_app))
        .routes(routes!(staff_enable_app))
        .layer(middleware::from_fn(no_store))
}

#[derive(Serialize, ToSchema)]
struct OAuthAppDto {
    id: Uuid,
    owner_user_id: Uuid,
    client_id: String,
    client_type: ClientType,
    name: String,
    description: String,
    website_url: Option<String>,
    privacy_policy_url: Option<String>,
    contact_email: Option<String>,
    redirect_uris: Vec<String>,
    developer_terms_accepted_at: DateTime<Utc>,
    disabled_at: Option<DateTime<Utc>>,
    disabled_reason: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<OAuthApp> for OAuthAppDto {
    fn from(app: OAuthApp) -> Self {
        Self {
            id: app.id,
            owner_user_id: app.owner_user_id,
            client_id: app.client_id,
            client_type: app.client_type,
            name: app.name,
            description: app.description,
            website_url: app.website_url,
            privacy_policy_url: app.privacy_policy_url,
            contact_email: app.contact_email,
            redirect_uris: app.redirect_uris,
            developer_terms_accepted_at: app.developer_terms_accepted_at,
            disabled_at: app.disabled_at,
            disabled_reason: app.disabled_reason,
            created_at: app.created_at,
            updated_at: app.updated_at,
        }
    }
}

#[derive(Deserialize, ToSchema)]
struct OAuthAppFields {
    name: String,
    #[serde(default)]
    description: String,
    website_url: Option<String>,
    privacy_policy_url: Option<String>,
    contact_email: Option<String>,
    redirect_uris: Vec<String>,
}

impl OAuthAppFields {
    fn validate(mut self) -> ApiResult<Self> {
        self.name = validate_name(self.name)?;
        validate_description(&self.description)?;
        validate_urls(
            self.website_url.as_deref(),
            self.privacy_policy_url.as_deref(),
        )?;
        self.contact_email = self.contact_email.map(validate_email).transpose()?;
        validate_redirects(&self.redirect_uris)?;
        Ok(self)
    }
}

fn validate_name(name: String) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > 100
        || name.chars().any(char::is_control)
        || validation::impersonates_noalbs(name)
    {
        return Err(ApiError::bad_request(
            "invalid_app_name",
            "Enter an app name of 1 to 100 characters that doesn't imitate NOALBS",
        ));
    }
    Ok(name.to_owned())
}

fn validate_description(description: &str) -> ApiResult<()> {
    if description.chars().count() > 500 || description.contains('\0') {
        return Err(ApiError::bad_request(
            "invalid_description",
            "Enter a description of at most 500 characters",
        ));
    }
    Ok(())
}

fn validate_urls(website: Option<&str>, privacy: Option<&str>) -> ApiResult<()> {
    if [website, privacy]
        .into_iter()
        .flatten()
        .any(|url| !valid_https_url(url))
    {
        return Err(ApiError::bad_request(
            "invalid_app_url",
            "Website and privacy policy must be valid HTTPS URLs of at most 500 characters",
        ));
    }
    Ok(())
}

fn validate_email(email: String) -> ApiResult<String> {
    let email = email.trim();
    let valid = email.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && !local.starts_with('.')
            && !local.ends_with('.')
            && !local.contains("..")
            && !domain.contains('%')
            && matches!(url::Host::parse(domain), Ok(url::Host::Domain(domain))
            if domain.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            }))
    });
    if !valid
        || email.chars().count() > 320
        || email.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ApiError::bad_request(
            "invalid_contact_email",
            "Enter a valid contact email",
        ));
    }
    Ok(email.to_owned())
}

fn validate_redirects(redirects: &[String]) -> ApiResult<()> {
    if redirects.is_empty()
        || redirects
            .iter()
            .any(|uri| validation::redirect_uri(uri).is_none())
    {
        return Err(ApiError::bad_request(
            "invalid_redirect_uri",
            "Register at least one HTTPS or loopback HTTP (127.0.0.1 or [::1]) redirect URI without a fragment",
        ));
    }
    Ok(())
}

fn valid_https_url(value: &str) -> bool {
    value.chars().count() <= 500
        && !value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        && value.strip_prefix("https://").is_some_and(|rest| {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            !authority.is_empty()
                && !authority.contains('@')
                && Url::parse(value).is_ok_and(|url| url.has_host())
        })
}

#[derive(Deserialize, ToSchema)]
struct CreateOAuthApp {
    #[serde(flatten)]
    fields: OAuthAppFields,
    client_type: ClientType,
    developer_terms_accepted: bool,
}

#[derive(Deserialize, ToSchema)]
struct PatchOAuthApp {
    name: Option<String>,
    description: Option<String>,
    #[serde(default, deserialize_with = "patch_metadata")]
    website_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "patch_metadata")]
    privacy_policy_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "patch_metadata")]
    contact_email: Option<Option<String>>,
    redirect_uris: Option<Vec<String>>,
}

fn patch_metadata<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(value).map(Some)
}

#[derive(Serialize, ToSchema)]
struct CreatedOAuthApp {
    #[serde(flatten)]
    app: OAuthAppDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct RotatedOAuthAppSecret {
    client_secret: String,
}

#[derive(Serialize, ToSchema)]
struct OAuthGrantDto {
    id: Uuid,
    app_id: Uuid,
    app_name: String,
    app_website_url: Option<String>,
    app_disabled_at: Option<DateTime<Utc>>,
    user_id: Uuid,
    workspace_id: Uuid,
    workspace_name: String,
    scopes: Vec<String>,
    all_switchers: bool,
    switcher_ids: Vec<Uuid>,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    revoked_reason: Option<String>,
}

impl From<OAuthGrantSummary> for OAuthGrantDto {
    fn from(grant: OAuthGrantSummary) -> Self {
        Self {
            id: grant.id,
            app_id: grant.app_id,
            app_name: grant.app_name,
            app_website_url: grant.app_website_url,
            app_disabled_at: grant.app_disabled_at,
            user_id: grant.user_id,
            workspace_id: grant.workspace_id,
            workspace_name: grant.workspace_name,
            scopes: grant.scopes,
            all_switchers: grant.all_switchers,
            switcher_ids: grant.switcher_ids,
            created_at: grant.created_at,
            last_used_at: grant.last_used_at,
            revoked_at: grant.revoked_at,
            revoked_reason: grant.revoked_reason,
        }
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct OAuthGrantFilter {
    include_revoked: Option<bool>,
}

#[derive(Serialize, ToSchema)]
struct WorkspaceOAuthGrantDto {
    #[serde(flatten)]
    grant: OAuthGrantDto,
    user_name: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct WorkspaceOAuthGrants {
    apps_admins_only: bool,
    grants: Vec<WorkspaceOAuthGrantDto>,
}

#[derive(Deserialize, Serialize, ToSchema)]
struct WorkspaceOAuthSettings {
    apps_admins_only: bool,
}

#[derive(Deserialize, ToSchema)]
struct DisableOAuthApp {
    reason: String,
}

async fn owned_app(db: &db::DbPool, app_id: Uuid, user_id: Uuid) -> ApiResult<OAuthApp> {
    oauth::get_app_by_id(db, app_id)
        .await?
        .filter(|app| app.owner_user_id == user_id)
        .ok_or_else(|| ApiError::not_found("App not found"))
}

fn done(updated: bool, not_found: &'static str) -> ApiResult<StatusCode> {
    if updated {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(not_found))
    }
}

#[utoipa::path(get, path = "/oauth/apps", tag = "oauth",
    responses((status = OK, body = [OAuthAppDto]), (status = UNAUTHORIZED, body = ErrorBody)))]
async fn list_apps(
    State(env): State<AuthEnv>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<OAuthAppDto>>> {
    Ok(Json(
        oauth::list_apps_for_owner(&env.db, user.id())
            .await?
            .into_iter()
            .map(Into::into)
            .collect(),
    ))
}

#[utoipa::path(post, path = "/oauth/apps", tag = "oauth", request_body = CreateOAuthApp,
    responses(
        (status = CREATED, body = CreatedOAuthApp),
        (status = BAD_REQUEST, body = ErrorBody),
        (status = FORBIDDEN, description = "`app_limit`: you own the most apps allowed", body = ErrorBody),
    ))]
async fn create_app(
    State(env): State<AuthEnv>,
    user: CurrentUser,
    Json(request): Json<CreateOAuthApp>,
) -> ApiResult<(StatusCode, Json<CreatedOAuthApp>)> {
    if !request.developer_terms_accepted {
        return Err(ApiError::bad_request(
            "developer_terms_required",
            "Accept the developer terms to register an app",
        ));
    }
    let fields = request.fields.validate()?;
    let secret =
        (request.client_type == ClientType::Confidential).then(tokens::oauth_client_secret);
    let secret_hash = secret.as_deref().map(tokens::hash_text);
    let app = NewOAuthApp {
        owner_user_id: user.id(),
        client_id: &tokens::oauth_client_id(),
        client_type: request.client_type,
        client_secret_hash: secret_hash.as_deref(),
        name: &fields.name,
        description: &fields.description,
        website_url: fields.website_url.as_deref(),
        privacy_policy_url: fields.privacy_policy_url.as_deref(),
        contact_email: fields.contact_email.as_deref(),
        redirect_uris: &fields.redirect_uris,
        developer_terms_accepted_at: Utc::now(),
    };
    let app = if user.is_staff() {
        oauth::create_app(&env.db, &app).await?
    } else {
        oauth::create_app_within_limit(&env.db, &app, MAX_OWNED_APPS)
            .await?
            .ok_or_else(|| {
                ApiError::forbidden(
                    "app_limit",
                    format!("You can register at most {MAX_OWNED_APPS} apps"),
                )
            })?
    };
    Ok((
        StatusCode::CREATED,
        Json(CreatedOAuthApp {
            app: app.into(),
            client_secret: secret,
        }),
    ))
}

#[utoipa::path(get, path = "/oauth/apps/{app_id}", tag = "oauth", params(("app_id" = Uuid, Path)),
    responses((status = OK, body = OAuthAppDto), (status = NOT_FOUND, body = ErrorBody)))]
async fn get_app(
    State(env): State<AuthEnv>,
    user: CurrentUser,
    Path(app_id): Path<Uuid>,
) -> ApiResult<Json<OAuthAppDto>> {
    Ok(Json(owned_app(&env.db, app_id, user.id()).await?.into()))
}

#[utoipa::path(patch, path = "/oauth/apps/{app_id}", tag = "oauth", params(("app_id" = Uuid, Path)),
    request_body = PatchOAuthApp,
    responses((status = OK, body = OAuthAppDto), (status = BAD_REQUEST, body = ErrorBody),
        (status = NOT_FOUND, body = ErrorBody)))]
async fn update_app(
    State(env): State<AuthEnv>,
    user: CurrentUser,
    Path(app_id): Path<Uuid>,
    Json(request): Json<PatchOAuthApp>,
) -> ApiResult<Json<OAuthAppDto>> {
    let name = request.name.map(validate_name).transpose()?;
    if let Some(description) = request.description.as_deref() {
        validate_description(description)?;
    }
    let website = request.website_url.as_ref().map(Option::as_deref);
    let privacy = request.privacy_policy_url.as_ref().map(Option::as_deref);
    validate_urls(website.flatten(), privacy.flatten())?;
    let email = request
        .contact_email
        .map(|email| email.map(validate_email).transpose())
        .transpose()?;
    if let Some(redirects) = request.redirect_uris.as_deref() {
        validate_redirects(redirects)?;
    }
    let updated = oauth::update_app(
        &env.db,
        app_id,
        user.id(),
        &UpdateOAuthApp {
            name: name.as_deref(),
            description: request.description.as_deref(),
            website_url: website,
            privacy_policy_url: privacy,
            contact_email: email.as_ref().map(Option::as_deref),
            redirect_uris: request.redirect_uris.as_deref(),
        },
    )
    .await?
    .ok_or_else(|| ApiError::not_found("App not found"))?;
    Ok(Json(updated.into()))
}

#[utoipa::path(post, path = "/oauth/apps/{app_id}/rotate-secret", tag = "oauth", params(("app_id" = Uuid, Path)),
    responses((status = OK, body = RotatedOAuthAppSecret), (status = BAD_REQUEST, body = ErrorBody),
        (status = NOT_FOUND, body = ErrorBody)))]
async fn rotate_secret(
    State(env): State<AuthEnv>,
    user: CurrentUser,
    Path(app_id): Path<Uuid>,
) -> ApiResult<Json<RotatedOAuthAppSecret>> {
    let app = owned_app(&env.db, app_id, user.id()).await?;
    if app.client_type != ClientType::Confidential {
        return Err(ApiError::bad_request(
            "public_client",
            "Public apps do not have a client secret",
        ));
    }
    let client_secret = tokens::oauth_client_secret();
    if !oauth::rotate_app_secret(
        &env.db,
        app_id,
        user.id(),
        &tokens::hash_text(&client_secret),
    )
    .await?
    {
        return Err(ApiError::not_found("App not found"));
    }
    Ok(Json(RotatedOAuthAppSecret { client_secret }))
}

#[utoipa::path(delete, path = "/oauth/apps/{app_id}", tag = "oauth", params(("app_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = ErrorBody)))]
async fn delete_app(
    State(env): State<AuthEnv>,
    user: CurrentUser,
    Path(app_id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    done(
        oauth::delete_app(&env.db, app_id, user.id()).await?,
        "App not found",
    )
}

#[utoipa::path(get, path = "/oauth/grants", tag = "oauth", params(OAuthGrantFilter),
    responses((status = OK, body = [OAuthGrantDto]), (status = UNAUTHORIZED, body = ErrorBody)))]
async fn list_grants(
    State(env): State<AuthEnv>,
    user: CurrentUser,
    Query(filter): Query<OAuthGrantFilter>,
) -> ApiResult<Json<Vec<OAuthGrantDto>>> {
    Ok(Json(
        oauth::list_grants_for_user(&env.db, user.id(), filter.include_revoked.unwrap_or(false))
            .await?
            .into_iter()
            .map(Into::into)
            .collect(),
    ))
}

#[utoipa::path(delete, path = "/oauth/grants/{grant_id}", tag = "oauth", params(("grant_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = ErrorBody)))]
async fn revoke_grant(
    State(env): State<AuthEnv>,
    user: CurrentUser,
    Path(grant_id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    done(
        oauth::revoke_grant_for_user(&env.db, grant_id, user.id(), "user_revoked").await?,
        "Active grant not found",
    )
}

#[utoipa::path(get, path = "/workspaces/{workspace_id}/oauth/grants", tag = "oauth",
    params(("workspace_id" = Uuid, Path)),
    responses((status = OK, body = WorkspaceOAuthGrants), (status = FORBIDDEN, body = ErrorBody)))]
async fn list_workspace_grants(
    State(env): State<AuthEnv>,
    authorized: WorkspaceAuthorized<AccountManage>,
) -> ApiResult<Json<WorkspaceOAuthGrants>> {
    let access = authorized.into_access();
    access.members_only()?;
    let workspace = workspaces::get_by_id(&env.db, access.workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Workspace not found"))?;
    let grants = oauth::list_grants_for_workspace(&env.db, workspace.id, true)
        .await?
        .into_iter()
        .map(|summary| WorkspaceOAuthGrantDto {
            grant: summary.grant.into(),
            user_name: summary.user_name,
        })
        .collect();
    Ok(Json(WorkspaceOAuthGrants {
        apps_admins_only: workspace.apps_admins_only,
        grants,
    }))
}

#[utoipa::path(delete, path = "/workspaces/{workspace_id}/oauth/grants/{grant_id}", tag = "oauth",
    params(("workspace_id" = Uuid, Path), ("grant_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = FORBIDDEN, body = ErrorBody), (status = NOT_FOUND, body = ErrorBody)))]
async fn revoke_workspace_grant(
    State(env): State<AuthEnv>,
    authorized: WorkspaceAuthorized<AccountManage>,
    Path(path): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let (_, grant_id) = path;
    let access = authorized.into_access();
    access.members_only()?;
    done(
        oauth::revoke_grant_for_workspace(
            &env.db,
            grant_id,
            access.workspace_id,
            "workspace_admin_revoked",
        )
        .await?,
        "Active grant not found",
    )
}

#[utoipa::path(patch, path = "/workspaces/{workspace_id}/oauth/settings", tag = "oauth",
    params(("workspace_id" = Uuid, Path)), request_body = WorkspaceOAuthSettings,
    responses((status = OK, body = WorkspaceOAuthSettings), (status = FORBIDDEN, body = ErrorBody)))]
async fn update_workspace_oauth_settings(
    State(env): State<AuthEnv>,
    authorized: WorkspaceAuthorized<AccountManage>,
    Json(settings): Json<WorkspaceOAuthSettings>,
) -> ApiResult<Json<WorkspaceOAuthSettings>> {
    let access = authorized.into_access();
    access.members_only()?;
    if !workspaces::set_apps_admins_only(&env.db, access.workspace_id, settings.apps_admins_only)
        .await?
    {
        return Err(ApiError::not_found("Workspace not found"));
    }
    Ok(Json(settings))
}

#[utoipa::path(get, path = "/admin/oauth/apps", tag = "oauth",
    responses((status = OK, body = [OAuthAppDto]), (status = FORBIDDEN, body = ErrorBody)))]
async fn staff_list_apps(
    State(env): State<AuthEnv>,
    _staff: Staff,
) -> ApiResult<Json<Vec<OAuthAppDto>>> {
    Ok(Json(
        oauth::list_all_apps(&env.db)
            .await?
            .into_iter()
            .map(Into::into)
            .collect(),
    ))
}

#[utoipa::path(post, path = "/admin/oauth/apps/{app_id}/disable", tag = "oauth",
    params(("app_id" = Uuid, Path)), request_body = DisableOAuthApp,
    responses((status = NO_CONTENT), (status = BAD_REQUEST, body = ErrorBody),
        (status = FORBIDDEN, body = ErrorBody), (status = NOT_FOUND, body = ErrorBody)))]
async fn staff_disable_app(
    State(env): State<AuthEnv>,
    _staff: Staff,
    Path(app_id): Path<Uuid>,
    Json(request): Json<DisableOAuthApp>,
) -> ApiResult<StatusCode> {
    let reason = request.reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 || reason.contains('\0') {
        return Err(ApiError::bad_request(
            "invalid_reason",
            "Enter a reason of 1 to 500 characters",
        ));
    }
    done(
        oauth::set_app_disabled(&env.db, app_id, Some(reason)).await?,
        "App not found",
    )
}

#[utoipa::path(post, path = "/admin/oauth/apps/{app_id}/enable", tag = "oauth",
    params(("app_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = FORBIDDEN, body = ErrorBody), (status = NOT_FOUND, body = ErrorBody)))]
async fn staff_enable_app(
    State(env): State<AuthEnv>,
    _staff: Staff,
    Path(app_id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    done(
        oauth::set_app_disabled(&env.db, app_id, None).await?,
        "App not found",
    )
}
