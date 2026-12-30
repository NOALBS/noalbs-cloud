//! OAuth2 authorization server storage: registered apps, user-to-workspace
//! grants (whole workspace or selected switchers), single-use PKCE authorization
//! codes, and hashed access/refresh tokens.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{error::Result, users::User};

/// How long an authorization code stays exchangeable.
pub const AUTH_CODE_TTL: TimeDelta = TimeDelta::seconds(60);
/// How long an access token is valid (4 hours).
pub const ACCESS_TOKEN_TTL: TimeDelta = TimeDelta::hours(4);
/// How long a refresh token stays valid without being used.
pub const REFRESH_TOKEN_IDLE_TTL: TimeDelta = TimeDelta::days(90);

/// Every OAuth2 scope supported in v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum OAuthScope {
    /// Workspace name, plan, and settings; no member names or emails.
    #[serde(rename = "workspace:read")]
    WorkspaceRead,
    /// Switchers, status, scenes, events, past streams, and normal stats.
    #[serde(rename = "switchers:read")]
    SwitchersRead,
    /// Scenes, stream/record start/stop, auto-switch, fix, and mute.
    #[serde(rename = "switchers:control")]
    SwitchersControl,
    /// Stream title, category, and presets.
    #[serde(rename = "stream-info:write")]
    StreamInfoWrite,
    /// BELABOX and Moblin remote control.
    #[serde(rename = "devices:control")]
    DevicesControl,
    /// Triggers, scene rules, stream servers, and chat settings.
    #[serde(rename = "switchers:manage")]
    SwitchersManage,
    /// Stats URLs, stream keys, and raw stats.
    #[serde(rename = "secrets:read")]
    SecretsRead,
}

impl OAuthScope {
    pub const ALL: &'static [Self] = &[
        Self::WorkspaceRead,
        Self::SwitchersRead,
        Self::SwitchersControl,
        Self::StreamInfoWrite,
        Self::DevicesControl,
        Self::SwitchersManage,
        Self::SecretsRead,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceRead => "workspace:read",
            Self::SwitchersRead => "switchers:read",
            Self::SwitchersControl => "switchers:control",
            Self::StreamInfoWrite => "stream-info:write",
            Self::DevicesControl => "devices:control",
            Self::SwitchersManage => "switchers:manage",
            Self::SecretsRead => "secrets:read",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "workspace:read" => Some(Self::WorkspaceRead),
            "switchers:read" => Some(Self::SwitchersRead),
            "switchers:control" => Some(Self::SwitchersControl),
            "stream-info:write" => Some(Self::StreamInfoWrite),
            "devices:control" => Some(Self::DevicesControl),
            "switchers:manage" => Some(Self::SwitchersManage),
            "secrets:read" => Some(Self::SecretsRead),
            _ => None,
        }
    }
}

impl fmt::Display for OAuthScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OAuthScope {
    type Err = ();

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Self::parse(s).ok_or(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ClientType {
    Confidential,
    Public,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    Access,
    Refresh,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OAuthApp {
    pub id: Uuid,
    pub owner_user_id: Uuid,
    pub client_id: String,
    pub client_type: ClientType,
    pub client_secret_hash: Option<String>,
    pub name: String,
    pub description: String,
    pub website_url: Option<String>,
    pub privacy_policy_url: Option<String>,
    pub contact_email: Option<String>,
    pub redirect_uris: Vec<String>,
    pub developer_terms_accepted_at: DateTime<Utc>,
    pub disabled_at: Option<DateTime<Utc>>,
    pub disabled_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub struct NewOAuthApp<'a> {
    pub owner_user_id: Uuid,
    pub client_id: &'a str,
    pub client_type: ClientType,
    pub client_secret_hash: Option<&'a str>,
    pub name: &'a str,
    pub description: &'a str,
    pub website_url: Option<&'a str>,
    pub privacy_policy_url: Option<&'a str>,
    pub contact_email: Option<&'a str>,
    pub redirect_uris: &'a [String],
    pub developer_terms_accepted_at: DateTime<Utc>,
}

pub struct UpdateOAuthApp<'a> {
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    pub website_url: Option<Option<&'a str>>,
    pub privacy_policy_url: Option<Option<&'a str>>,
    pub contact_email: Option<Option<&'a str>>,
    pub redirect_uris: Option<&'a [String]>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OAuthGrant {
    pub id: Uuid,
    pub app_id: Uuid,
    pub user_id: Uuid,
    pub workspace_id: Uuid,
    pub scopes: Vec<String>,
    pub all_switchers: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub revoked_reason: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OAuthGrantSummary {
    pub id: Uuid,
    pub app_id: Uuid,
    pub app_name: String,
    pub app_website_url: Option<String>,
    pub app_disabled_at: Option<DateTime<Utc>>,
    pub user_id: Uuid,
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub scopes: Vec<String>,
    pub all_switchers: bool,
    pub switcher_ids: Vec<Uuid>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub revoked_reason: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WorkspaceOAuthGrantSummary {
    #[sqlx(flatten)]
    pub grant: OAuthGrantSummary,
    pub user_name: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OAuthAuthorizationCode {
    pub id: Uuid,
    pub grant_id: Option<Uuid>,
    pub code_hash: String,
    pub app_id: Uuid,
    pub user_id: Uuid,
    pub workspace_id: Uuid,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub code_challenge_method: String,
    pub scopes: Vec<String>,
    pub all_switchers: bool,
    pub switcher_ids: Vec<Uuid>,
    pub expires_at: DateTime<Utc>,
    pub used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

pub struct NewAuthorizationCode<'a> {
    pub code_hash: &'a str,
    pub app_id: Uuid,
    pub user_id: Uuid,
    pub workspace_id: Uuid,
    pub redirect_uri: &'a str,
    pub code_challenge: &'a str,
    pub scopes: &'a [String],
    pub all_switchers: bool,
    pub switcher_ids: &'a [Uuid],
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OAuthToken {
    pub id: Uuid,
    pub grant_id: Uuid,
    pub token_kind: TokenKind,
    pub token_hash: String,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub rotated_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

/// An active access token resolved for Bearer authentication.
#[derive(Debug, Clone)]
pub struct ActiveAccessToken {
    pub token_id: Uuid,
    pub grant_id: Uuid,
    pub app_id: Uuid,
    pub app_name: String,
    pub workspace_id: Uuid,
    pub scopes: Vec<String>,
    pub all_switchers: bool,
    pub switcher_ids: Vec<Uuid>,
    pub user: User,
    pub expires_at: DateTime<Utc>,
}

/// Result of exchanging a refresh token for a new access token (and, for public
/// clients, a rotated refresh token).
#[derive(Debug, Clone)]
pub enum RefreshOutcome {
    Refreshed {
        grant_id: Uuid,
        user_id: Uuid,
        workspace_id: Uuid,
        scopes: Vec<String>,
        access_token: OAuthToken,
        /// `Some` when the refresh token rotated (public client); `None` when
        /// the client keeps its existing refresh token (confidential client).
        refresh_token: Option<OAuthToken>,
    },
    /// Token not found, wrong app, expired, revoked, app disabled, or user disabled.
    Invalid,
    /// A refresh requested a scope outside the original grant.
    InvalidScope,
    /// A previously rotated refresh token was presented again; the entire grant
    /// and all of its tokens have been revoked.
    ReusedRevoked { grant_id: Uuid },
}

#[tracing::instrument(skip(executor, app))]
pub async fn create_app<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    app: &NewOAuthApp<'_>,
) -> Result<OAuthApp> {
    let created = sqlx::query_as::<_, OAuthApp>(
        "
        INSERT INTO oauth_apps (
            owner_user_id, client_id, client_type, client_secret_hash,
            name, description, website_url, privacy_policy_url, contact_email,
            redirect_uris, developer_terms_accepted_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        RETURNING *
        ",
    )
    .bind(app.owner_user_id)
    .bind(app.client_id)
    .bind(app.client_type)
    .bind(app.client_secret_hash)
    .bind(app.name)
    .bind(app.description)
    .bind(app.website_url)
    .bind(app.privacy_policy_url)
    .bind(app.contact_email)
    .bind(app.redirect_uris)
    .bind(app.developer_terms_accepted_at)
    .fetch_one(executor)
    .await?;

    Ok(created)
}

/// Creates an app unless its owner already has `max_owned`; `None` then.
/// Locks the owner's row, so two requests at once can't both squeeze in.
#[tracing::instrument(skip(pool, app))]
pub async fn create_app_within_limit(
    pool: &PgPool,
    app: &NewOAuthApp<'_>,
    max_owned: i64,
) -> Result<Option<OAuthApp>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(app.owner_user_id)
        .execute(&mut *tx)
        .await?;
    let owned =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM oauth_apps WHERE owner_user_id = $1")
            .bind(app.owner_user_id)
            .fetch_one(&mut *tx)
            .await?;
    if owned >= max_owned {
        return Ok(None);
    }
    let created = create_app(&mut *tx, app).await?;
    tx.commit().await?;
    Ok(Some(created))
}

#[tracing::instrument(skip(pool))]
pub async fn get_app_by_id(pool: &PgPool, app_id: Uuid) -> Result<Option<OAuthApp>> {
    let app = sqlx::query_as::<_, OAuthApp>("SELECT * FROM oauth_apps WHERE id = $1")
        .bind(app_id)
        .fetch_optional(pool)
        .await?;
    Ok(app)
}

#[tracing::instrument(skip(pool))]
pub async fn get_app_by_client_id(pool: &PgPool, client_id: &str) -> Result<Option<OAuthApp>> {
    let app = sqlx::query_as::<_, OAuthApp>("SELECT * FROM oauth_apps WHERE client_id = $1")
        .bind(client_id)
        .fetch_optional(pool)
        .await?;
    Ok(app)
}

#[tracing::instrument(skip(pool))]
pub async fn list_apps_for_owner(pool: &PgPool, owner_user_id: Uuid) -> Result<Vec<OAuthApp>> {
    let apps = sqlx::query_as::<_, OAuthApp>(
        "SELECT * FROM oauth_apps WHERE owner_user_id = $1 ORDER BY created_at DESC, id",
    )
    .bind(owner_user_id)
    .fetch_all(pool)
    .await?;
    Ok(apps)
}

#[tracing::instrument(skip(pool))]
pub async fn list_all_apps(pool: &PgPool) -> Result<Vec<OAuthApp>> {
    Ok(
        sqlx::query_as("SELECT * FROM oauth_apps ORDER BY created_at DESC, id")
            .fetch_all(pool)
            .await?,
    )
}

#[tracing::instrument(skip(pool, update))]
pub async fn update_app(
    pool: &PgPool,
    app_id: Uuid,
    owner_user_id: Uuid,
    update: &UpdateOAuthApp<'_>,
) -> Result<Option<OAuthApp>> {
    let app = sqlx::query_as::<_, OAuthApp>(
        "
        UPDATE oauth_apps
        SET name = COALESCE($3, name),
            description = COALESCE($4, description),
            website_url = CASE WHEN $5 THEN $6 ELSE website_url END,
            privacy_policy_url = CASE WHEN $7 THEN $8 ELSE privacy_policy_url END,
            contact_email = CASE WHEN $9 THEN $10 ELSE contact_email END,
            redirect_uris = COALESCE($11, redirect_uris)
        WHERE id = $1 AND owner_user_id = $2
        RETURNING *
        ",
    )
    .bind(app_id)
    .bind(owner_user_id)
    .bind(update.name)
    .bind(update.description)
    .bind(update.website_url.is_some())
    .bind(update.website_url.flatten())
    .bind(update.privacy_policy_url.is_some())
    .bind(update.privacy_policy_url.flatten())
    .bind(update.contact_email.is_some())
    .bind(update.contact_email.flatten())
    .bind(update.redirect_uris)
    .fetch_optional(pool)
    .await?;
    Ok(app)
}

#[tracing::instrument(skip(pool, new_secret_hash))]
pub async fn rotate_app_secret(
    pool: &PgPool,
    app_id: Uuid,
    owner_user_id: Uuid,
    new_secret_hash: &str,
) -> Result<bool> {
    let result = sqlx::query(
        "
        UPDATE oauth_apps
        SET client_secret_hash = $3
        WHERE id = $1 AND owner_user_id = $2 AND client_type = 'confidential'
        ",
    )
    .bind(app_id)
    .bind(owner_user_id)
    .bind(new_secret_hash)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Disables (`Some(reason)`) or re-enables (`None`) an OAuth app (staff action).
#[tracing::instrument(skip(pool, reason))]
pub async fn set_app_disabled(pool: &PgPool, app_id: Uuid, reason: Option<&str>) -> Result<bool> {
    let result = sqlx::query(
        "
        UPDATE oauth_apps
        SET disabled_at = CASE WHEN $2::text IS NULL THEN NULL ELSE COALESCE(disabled_at, now()) END,
            disabled_reason = $2
        WHERE id = $1
        ",
    )
    .bind(app_id)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

#[tracing::instrument(skip(pool))]
pub async fn delete_app(pool: &PgPool, app_id: Uuid, owner_user_id: Uuid) -> Result<bool> {
    let result = sqlx::query("DELETE FROM oauth_apps WHERE id = $1 AND owner_user_id = $2")
        .bind(app_id)
        .bind(owner_user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Creates an active grant for `(app_id, user_id, workspace_id)`. Any previous
/// active grant for the same triple is revoked (`replaced`) together with its
/// tokens so at most one active grant exists per user/app/workspace.
///
/// When `all_switchers` is `false`, only `switcher_ids` that actually belong to
/// `workspace_id` are attached to the grant.
#[tracing::instrument(skip(pool))]
pub async fn create_or_replace_grant(
    pool: &PgPool,
    app_id: Uuid,
    user_id: Uuid,
    workspace_id: Uuid,
    scopes: &[String],
    all_switchers: bool,
    switcher_ids: &[Uuid],
) -> Result<OAuthGrant> {
    let mut tx = pool.begin().await?;
    let grant = replace_grant(
        &mut tx,
        app_id,
        user_id,
        workspace_id,
        scopes,
        all_switchers,
        switcher_ids,
    )
    .await?;
    tx.commit().await?;
    Ok(grant)
}

async fn replace_grant(
    tx: &mut sqlx::PgConnection,
    app_id: Uuid,
    user_id: Uuid,
    workspace_id: Uuid,
    scopes: &[String],
    all_switchers: bool,
    switcher_ids: &[Uuid],
) -> Result<OAuthGrant> {
    let replaced_ids: Vec<Uuid> = sqlx::query_scalar(
        "
        UPDATE oauth_grants
        SET revoked_at = now(), revoked_reason = 'replaced'
        WHERE app_id = $1 AND user_id = $2 AND workspace_id = $3 AND revoked_at IS NULL
        RETURNING id
        ",
    )
    .bind(app_id)
    .bind(user_id)
    .bind(workspace_id)
    .fetch_all(&mut *tx)
    .await?;

    if !replaced_ids.is_empty() {
        sqlx::query(
            "UPDATE oauth_tokens SET revoked_at = now() WHERE grant_id = ANY($1) AND revoked_at IS NULL",
        )
        .bind(&replaced_ids)
        .execute(&mut *tx)
        .await?;
    }

    let grant = sqlx::query_as::<_, OAuthGrant>(
        "
        INSERT INTO oauth_grants (app_id, user_id, workspace_id, scopes, all_switchers)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING *
        ",
    )
    .bind(app_id)
    .bind(user_id)
    .bind(workspace_id)
    .bind(scopes)
    .bind(all_switchers)
    .fetch_one(&mut *tx)
    .await?;

    if !all_switchers && !switcher_ids.is_empty() {
        sqlx::query(
            "
            INSERT INTO oauth_grant_switchers (grant_id, switcher_id)
            SELECT $1, switchers.id
            FROM switchers
            WHERE switchers.workspace_id = $2 AND switchers.id = ANY($3)
            ON CONFLICT DO NOTHING
            ",
        )
        .bind(grant.id)
        .bind(workspace_id)
        .bind(switcher_ids)
        .execute(&mut *tx)
        .await?;
    }

    Ok(grant)
}

#[tracing::instrument(skip(pool))]
pub async fn get_grant(pool: &PgPool, grant_id: Uuid) -> Result<Option<OAuthGrant>> {
    let grant = sqlx::query_as::<_, OAuthGrant>("SELECT * FROM oauth_grants WHERE id = $1")
        .bind(grant_id)
        .fetch_optional(pool)
        .await?;
    Ok(grant)
}

#[tracing::instrument(skip(pool))]
pub async fn grant_switcher_ids(pool: &PgPool, grant_id: Uuid) -> Result<Vec<Uuid>> {
    let ids = sqlx::query_scalar::<_, Uuid>(
        "SELECT switcher_id FROM oauth_grant_switchers WHERE grant_id = $1 ORDER BY switcher_id",
    )
    .bind(grant_id)
    .fetch_all(pool)
    .await?;
    Ok(ids)
}

#[tracing::instrument(skip(pool))]
pub async fn list_grants_for_user(
    pool: &PgPool,
    user_id: Uuid,
    include_revoked: bool,
) -> Result<Vec<OAuthGrantSummary>> {
    let grants = sqlx::query_as::<_, OAuthGrantSummary>(
        "
        SELECT g.id, g.app_id, a.name AS app_name, a.website_url AS app_website_url,
               a.disabled_at AS app_disabled_at,
               g.user_id, g.workspace_id,
               CASE WHEN EXISTS (
                   SELECT 1 FROM workspace_members m WHERE m.workspace_id = w.id AND m.user_id = $1
               ) OR EXISTS (
                   SELECT 1 FROM organization_members m
                   WHERE m.organization_id = w.organization_id AND m.user_id = $1
               ) THEN w.name ELSE 'Former workspace' END AS workspace_name,
               g.scopes, g.all_switchers,
               ARRAY(
                   SELECT gs.switcher_id
                   FROM oauth_grant_switchers AS gs
                   WHERE gs.grant_id = g.id
                   ORDER BY gs.switcher_id
               ) AS switcher_ids,
               g.created_at, g.last_used_at, g.revoked_at, g.revoked_reason
        FROM oauth_grants AS g
        JOIN oauth_apps AS a ON a.id = g.app_id
        JOIN workspaces AS w ON w.id = g.workspace_id
        WHERE g.user_id = $1
          AND ($2 OR g.revoked_at IS NULL)
        ORDER BY g.created_at DESC, g.id
        ",
    )
    .bind(user_id)
    .bind(include_revoked)
    .fetch_all(pool)
    .await?;
    Ok(grants)
}

#[tracing::instrument(skip(pool))]
pub async fn list_grants_for_workspace(
    pool: &PgPool,
    workspace_id: Uuid,
    include_revoked: bool,
) -> Result<Vec<WorkspaceOAuthGrantSummary>> {
    let grants = sqlx::query_as::<_, WorkspaceOAuthGrantSummary>(
        "
        SELECT g.id, g.app_id, a.name AS app_name, a.website_url AS app_website_url,
               a.disabled_at AS app_disabled_at,
               profile.provider_username AS user_name,
               g.user_id, g.workspace_id, w.name AS workspace_name,
               g.scopes, g.all_switchers,
               ARRAY(
                   SELECT gs.switcher_id
                   FROM oauth_grant_switchers AS gs
                   WHERE gs.grant_id = g.id
                   ORDER BY gs.switcher_id
               ) AS switcher_ids,
               g.created_at, g.last_used_at, g.revoked_at, g.revoked_reason
        FROM oauth_grants AS g
        JOIN oauth_apps AS a ON a.id = g.app_id
        JOIN workspaces AS w ON w.id = g.workspace_id
        LEFT JOIN LATERAL (
            SELECT provider_username
            FROM oauth2_connections
            WHERE user_id = g.user_id
            ORDER BY updated_at DESC
            LIMIT 1
        ) AS profile ON true
        WHERE g.workspace_id = $1
          AND ($2 OR g.revoked_at IS NULL)
        ORDER BY g.created_at DESC, g.id
        ",
    )
    .bind(workspace_id)
    .bind(include_revoked)
    .fetch_all(pool)
    .await?;
    Ok(grants)
}

/// Revokes a grant and all of its active tokens. `false` if already revoked or missing.
#[tracing::instrument(skip(pool))]
pub async fn revoke_grant(pool: &PgPool, grant_id: Uuid, reason: &str) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "
        UPDATE oauth_grants
        SET revoked_at = now(), revoked_reason = $2
        WHERE id = $1 AND revoked_at IS NULL
        ",
    )
    .bind(grant_id)
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE oauth_tokens SET revoked_at = now() WHERE grant_id = $1 AND revoked_at IS NULL",
    )
    .bind(grant_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[tracing::instrument(skip(pool))]
pub async fn revoke_grant_for_user(
    pool: &PgPool,
    grant_id: Uuid,
    user_id: Uuid,
    reason: &str,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "
        UPDATE oauth_grants
        SET revoked_at = now(), revoked_reason = $3
        WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL
        ",
    )
    .bind(grant_id)
    .bind(user_id)
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE oauth_tokens SET revoked_at = now() WHERE grant_id = $1 AND revoked_at IS NULL",
    )
    .bind(grant_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[tracing::instrument(skip(pool))]
pub async fn revoke_grant_for_workspace(
    pool: &PgPool,
    grant_id: Uuid,
    workspace_id: Uuid,
    reason: &str,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "
        UPDATE oauth_grants
        SET revoked_at = now(), revoked_reason = $3
        WHERE id = $1 AND workspace_id = $2 AND revoked_at IS NULL
        ",
    )
    .bind(grant_id)
    .bind(workspace_id)
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE oauth_tokens SET revoked_at = now() WHERE grant_id = $1 AND revoked_at IS NULL",
    )
    .bind(grant_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[tracing::instrument(skip(pool, code))]
pub async fn create_authorization_code(
    pool: &PgPool,
    code: &NewAuthorizationCode<'_>,
) -> Result<OAuthAuthorizationCode> {
    insert_code(pool, code, None).await
}

/// Commits the user's consent and binds the code to that exact grant.
#[tracing::instrument(skip(pool, code))]
pub async fn approve_authorization(pool: &PgPool, code: &NewAuthorizationCode<'_>) -> Result<()> {
    let mut tx = pool.begin().await?;
    let grant = replace_grant(
        &mut tx,
        code.app_id,
        code.user_id,
        code.workspace_id,
        code.scopes,
        code.all_switchers,
        code.switcher_ids,
    )
    .await?;
    insert_code(&mut *tx, code, Some(grant.id)).await?;
    tx.commit().await?;
    Ok(())
}

async fn insert_code(
    db: impl sqlx::PgExecutor<'_>,
    code: &NewAuthorizationCode<'_>,
    grant_id: Option<Uuid>,
) -> Result<OAuthAuthorizationCode> {
    let created = sqlx::query_as::<_, OAuthAuthorizationCode>(
        "
        INSERT INTO oauth_authorization_codes (
            code_hash, app_id, user_id, workspace_id, redirect_uri,
            code_challenge, scopes, all_switchers, switcher_ids, expires_at, grant_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        RETURNING *
        ",
    )
    .bind(code.code_hash)
    .bind(code.app_id)
    .bind(code.user_id)
    .bind(code.workspace_id)
    .bind(code.redirect_uri)
    .bind(code.code_challenge)
    .bind(code.scopes)
    .bind(code.all_switchers)
    .bind(code.switcher_ids)
    .bind(code.expires_at)
    .bind(grant_id)
    .fetch_one(db)
    .await?;
    Ok(created)
}

/// Atomically marks an unexpired, unused authorization code as used and returns it.
#[tracing::instrument(skip(pool, code_hash))]
pub async fn consume_authorization_code(
    pool: &PgPool,
    code_hash: &str,
) -> Result<Option<OAuthAuthorizationCode>> {
    let consumed = sqlx::query_as::<_, OAuthAuthorizationCode>(
        "
        UPDATE oauth_authorization_codes
        SET used_at = now()
        WHERE code_hash = $1 AND used_at IS NULL AND expires_at > now()
        RETURNING *
        ",
    )
    .bind(code_hash)
    .fetch_optional(pool)
    .await?;
    Ok(consumed)
}

#[tracing::instrument(skip(pool, code_hash))]
pub async fn get_granted_code(
    pool: &PgPool,
    code_hash: &str,
    app_id: Uuid,
) -> Result<Option<OAuthAuthorizationCode>> {
    Ok(sqlx::query_as(
        "SELECT * FROM oauth_authorization_codes
         WHERE code_hash = $1 AND app_id = $2 AND grant_id IS NOT NULL",
    )
    .bind(code_hash)
    .bind(app_id)
    .fetch_optional(pool)
    .await?)
}

pub enum CodeExchange {
    Issued,
    Replayed,
    Invalid,
}

#[allow(clippy::too_many_arguments)]
#[tracing::instrument(skip(pool, access_token_hash, refresh_token_hash))]
pub async fn exchange_granted_code(
    pool: &PgPool,
    code_id: Uuid,
    app_id: Uuid,
    allow_exchange: bool,
    access_token_hash: &str,
    access_expires_at: DateTime<Utc>,
    refresh_token_hash: &str,
    refresh_expires_at: DateTime<Utc>,
) -> Result<CodeExchange> {
    let mut tx = pool.begin().await?;
    let code: Option<(Uuid, Option<DateTime<Utc>>, bool)> = sqlx::query_as(
        "SELECT grant_id, used_at, expires_at <= clock_timestamp()
         FROM oauth_authorization_codes
         WHERE id = $1 AND app_id = $2 AND grant_id IS NOT NULL
         FOR UPDATE",
    )
    .bind(code_id)
    .bind(app_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((grant_id, used_at, expired)) = code else {
        return Ok(CodeExchange::Invalid);
    };
    if let Some(used_at) = used_at {
        // Consent creates a new grant for each code. Closing that exact grant also
        // invalidates any tokens minted by a refresh racing this revocation.
        sqlx::query(
            "UPDATE oauth_grants SET revoked_at = now(), revoked_reason = 'authorization_code_reuse'
             WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(grant_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE oauth_tokens SET revoked_at = now()
             WHERE grant_id = $1 AND revoked_at IS NULL AND created_at >= $2",
        )
        .bind(grant_id)
        .bind(used_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(CodeExchange::Replayed);
    }
    if !allow_exchange || expired {
        return Ok(CodeExchange::Invalid);
    }
    let active: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM oauth_grants WHERE id = $1 AND revoked_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(grant_id)
    .fetch_optional(&mut *tx)
    .await?;
    if active.is_none() {
        return Ok(CodeExchange::Invalid);
    }
    sqlx::query("UPDATE oauth_authorization_codes SET used_at = now() WHERE id = $1")
        .bind(code_id)
        .execute(&mut *tx)
        .await?;
    insert_token_pair(
        &mut tx,
        grant_id,
        access_token_hash,
        access_expires_at,
        refresh_token_hash,
        refresh_expires_at,
    )
    .await?;
    tx.commit().await?;
    Ok(CodeExchange::Issued)
}

/// Issues an access token and a refresh token for `grant_id` in one transaction.
#[tracing::instrument(skip(pool, access_token_hash, refresh_token_hash))]
pub async fn issue_tokens(
    pool: &PgPool,
    grant_id: Uuid,
    access_token_hash: &str,
    access_expires_at: DateTime<Utc>,
    refresh_token_hash: &str,
    refresh_expires_at: DateTime<Utc>,
) -> Result<(OAuthToken, OAuthToken)> {
    let mut tx = pool.begin().await?;
    let pair = insert_token_pair(
        &mut tx,
        grant_id,
        access_token_hash,
        access_expires_at,
        refresh_token_hash,
        refresh_expires_at,
    )
    .await?;
    tx.commit().await?;
    Ok(pair)
}

async fn insert_token_pair(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    grant_id: Uuid,
    access_token_hash: &str,
    access_expires_at: DateTime<Utc>,
    refresh_token_hash: &str,
    refresh_expires_at: DateTime<Utc>,
) -> Result<(OAuthToken, OAuthToken)> {
    let access = sqlx::query_as::<_, OAuthToken>(
        "
        INSERT INTO oauth_tokens (grant_id, token_kind, token_hash, expires_at)
        VALUES ($1, 'access', $2, $3)
        RETURNING *
        ",
    )
    .bind(grant_id)
    .bind(access_token_hash)
    .bind(access_expires_at)
    .fetch_one(&mut **tx)
    .await?;

    let refresh = sqlx::query_as::<_, OAuthToken>(
        "
        INSERT INTO oauth_tokens (grant_id, token_kind, token_hash, expires_at)
        VALUES ($1, 'refresh', $2, $3)
        RETURNING *
        ",
    )
    .bind(grant_id)
    .bind(refresh_token_hash)
    .bind(refresh_expires_at)
    .fetch_one(&mut **tx)
    .await?;

    Ok((access, refresh))
}

#[tracing::instrument(skip(pool, access_token_hash))]
pub async fn issue_access_token(
    pool: &PgPool,
    grant_id: Uuid,
    access_token_hash: &str,
    access_expires_at: DateTime<Utc>,
) -> Result<OAuthToken> {
    let access = sqlx::query_as::<_, OAuthToken>(
        "
        INSERT INTO oauth_tokens (grant_id, token_kind, token_hash, expires_at)
        VALUES ($1, 'access', $2, $3)
        RETURNING *
        ",
    )
    .bind(grant_id)
    .bind(access_token_hash)
    .bind(access_expires_at)
    .fetch_one(pool)
    .await?;
    Ok(access)
}

#[derive(sqlx::FromRow)]
struct ActiveAccessTokenRow {
    token_id: Uuid,
    grant_id: Uuid,
    app_id: Uuid,
    app_name: String,
    workspace_id: Uuid,
    scopes: Vec<String>,
    all_switchers: bool,
    switcher_ids: Vec<Uuid>,
    expires_at: DateTime<Utc>,
    user_id: Uuid,
    user_whitelisted: bool,
    user_staff: bool,
    user_last_workspace_id: Option<Uuid>,
    user_disabled_at: Option<DateTime<Utc>>,
    user_disabled_reason: Option<String>,
    user_created_at: Option<DateTime<Utc>>,
    user_updated_at: Option<DateTime<Utc>>,
}

/// Resolves a hashed Bearer access token if it, its grant, its app, and its user
/// are all active. Updates `last_used_at` on the token and grant at most once
/// every 5 minutes.
#[tracing::instrument(skip(pool, token_hash))]
pub async fn lookup_active_access_token(
    pool: &PgPool,
    token_hash: &str,
) -> Result<Option<ActiveAccessToken>> {
    let row = sqlx::query_as::<_, ActiveAccessTokenRow>(
        "
        WITH matched AS (
            SELECT t.id AS token_id, t.last_used_at AS token_last_used_at, t.expires_at,
                   g.id AS grant_id, g.last_used_at AS grant_last_used_at,
                   g.workspace_id, g.scopes, g.all_switchers,
                   a.id AS app_id, a.name AS app_name,
                   u.id AS user_id, u.whitelisted AS user_whitelisted, u.staff AS user_staff,
                   u.last_workspace_id AS user_last_workspace_id,
                   u.disabled_at AS user_disabled_at, u.disabled_reason AS user_disabled_reason,
                   u.created_at AS user_created_at, u.updated_at AS user_updated_at
            FROM oauth_tokens AS t
            JOIN oauth_grants AS g ON g.id = t.grant_id
            JOIN oauth_apps AS a ON a.id = g.app_id
            JOIN users AS u ON u.id = g.user_id
            WHERE t.token_hash = $1
              AND t.token_kind = 'access'
              AND t.revoked_at IS NULL
              AND t.expires_at > now()
              AND g.revoked_at IS NULL
              AND a.disabled_at IS NULL
              AND u.disabled_at IS NULL
        ),
        touched_token AS (
            UPDATE oauth_tokens
            SET last_used_at = now()
            WHERE id IN (
                SELECT token_id FROM matched
                WHERE token_last_used_at IS NULL OR token_last_used_at < now() - interval '5 minutes'
            )
        ),
        touched_grant AS (
            UPDATE oauth_grants
            SET last_used_at = now()
            WHERE id IN (
                SELECT grant_id FROM matched
                WHERE grant_last_used_at IS NULL OR grant_last_used_at < now() - interval '5 minutes'
            )
        )
        SELECT m.token_id, m.grant_id, m.app_id, m.app_name, m.workspace_id,
               m.scopes, m.all_switchers,
               CASE WHEN m.all_switchers THEN '{}'::uuid[] ELSE ARRAY(
                   SELECT gs.switcher_id
                   FROM oauth_grant_switchers AS gs
                   WHERE gs.grant_id = m.grant_id
                   ORDER BY gs.switcher_id
               ) END AS switcher_ids,
               m.expires_at,
               m.user_id, m.user_whitelisted, m.user_staff, m.user_last_workspace_id,
               m.user_disabled_at, m.user_disabled_reason, m.user_created_at, m.user_updated_at
        FROM matched AS m
        ",
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| ActiveAccessToken {
        token_id: r.token_id,
        grant_id: r.grant_id,
        app_id: r.app_id,
        app_name: r.app_name,
        workspace_id: r.workspace_id,
        scopes: r.scopes,
        all_switchers: r.all_switchers,
        switcher_ids: r.switcher_ids,
        expires_at: r.expires_at,
        user: User {
            id: r.user_id,
            whitelisted: r.user_whitelisted,
            staff: r.user_staff,
            last_workspace_id: r.user_last_workspace_id,
            disabled_at: r.user_disabled_at,
            disabled_reason: r.user_disabled_reason,
            created_at: r.user_created_at,
            updated_at: r.user_updated_at,
        },
    }))
}

/// Checks an access token without changing the token's or grant's last-used time.
pub async fn is_access_token_active(pool: &PgPool, token_id: Uuid) -> Result<bool> {
    check_access_token(pool, token_id).await
}

async fn check_access_token(pool: &PgPool, token_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "
        SELECT EXISTS (
            SELECT 1
            FROM oauth_tokens AS t
            JOIN oauth_grants AS g ON g.id = t.grant_id
            JOIN oauth_apps AS a ON a.id = g.app_id
            JOIN users AS u ON u.id = g.user_id
            WHERE t.id = $1
              AND t.token_kind = 'access'
              AND t.revoked_at IS NULL
              AND t.expires_at > now()
              AND g.revoked_at IS NULL
              AND a.disabled_at IS NULL
              AND u.disabled_at IS NULL
        )
        ",
    )
    .bind(token_id)
    .fetch_one(pool)
    .await?)
}

/// Whether a connection opened with `token_id` under `grant_id` may stay open on
/// `switcher_id`. The token's expiry doesn't end it: the grant, its app and user
/// must be active, the grant must still cover the switcher, the user must still
/// be allowed to use apps on the workspace's switchers, the token must not be revoked, and the grant must still have a usable token
/// (revoking its refresh token leaves none).
pub async fn is_grant_active_for_switcher(
    pool: &PgPool,
    grant_id: Uuid,
    token_id: Uuid,
    switcher_id: Uuid,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "
        SELECT EXISTS (
            SELECT 1
            FROM oauth_grants AS g
            JOIN oauth_apps AS a ON a.id = g.app_id
            JOIN users AS u ON u.id = g.user_id
            JOIN switchers AS s ON s.id = $3 AND s.workspace_id = g.workspace_id
            JOIN workspaces AS w ON w.id = g.workspace_id
            WHERE g.id = $1
              AND g.revoked_at IS NULL
              AND a.disabled_at IS NULL
              AND u.disabled_at IS NULL
              AND NOT EXISTS (
                  SELECT 1 FROM oauth_tokens AS t
                  WHERE t.id = $2 AND t.revoked_at IS NOT NULL
              )
              AND EXISTS (
                  SELECT 1 FROM oauth_tokens AS t
                  WHERE t.grant_id = g.id AND t.revoked_at IS NULL
                    AND t.rotated_at IS NULL AND t.expires_at > now()
              )
              AND (g.all_switchers OR EXISTS (
                  SELECT 1
                  FROM oauth_grant_switchers AS gs
                  WHERE gs.grant_id = g.id AND gs.switcher_id = s.id
              ))
              AND (EXISTS (
                  SELECT 1
                  FROM workspace_members AS m
                  JOIN workspace_role_permissions AS p ON p.role = m.role
                  WHERE m.workspace_id = w.id AND m.user_id = g.user_id
                    AND p.permission = 'switcher.view'
                    AND (NOT w.apps_admins_only OR m.role IN ('owner', 'admin'))
              ) OR EXISTS (
                  SELECT 1
                  FROM organization_members AS m
                  JOIN organization_role_permissions AS p ON p.role = m.role
                  WHERE m.organization_id = w.organization_id AND m.user_id = g.user_id
                    AND p.permission = 'switcher.view'
              ))
        )
        ",
    )
    .bind(grant_id)
    .bind(token_id)
    .bind(switcher_id)
    .fetch_one(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
struct RefreshTokenRow {
    token_id: Uuid,
    grant_id: Uuid,
    app_id: Uuid,
    client_type: ClientType,
    app_disabled: bool,
    user_id: Uuid,
    user_disabled: bool,
    workspace_id: Uuid,
    scopes: Vec<String>,
    grant_revoked: bool,
    token_revoked: bool,
    token_expired: bool,
    token_rotated: bool,
}

/// Exchanges a refresh token for a new access token.
///
/// - For **public** clients, `new_refresh_hash` must be provided: the old
///   refresh token is marked `rotated_at = now()` and a new refresh token is
///   issued. If a previously rotated refresh token is presented again, the
///   entire grant and all of its tokens are revoked (`RefreshOutcome::ReusedRevoked`).
/// - For **confidential** clients, the existing refresh token is kept and its
///   idle expiry is extended to `new_refresh_expires_at`.
#[tracing::instrument(skip(pool, refresh_token_hash, new_access_hash, new_refresh_hash))]
pub async fn refresh_tokens(
    pool: &PgPool,
    app_id: Uuid,
    refresh_token_hash: &str,
    new_access_hash: &str,
    new_access_expires_at: DateTime<Utc>,
    new_refresh_hash: Option<&str>,
    new_refresh_expires_at: DateTime<Utc>,
) -> Result<RefreshOutcome> {
    refresh_tokens_checked(
        pool,
        app_id,
        refresh_token_hash,
        new_access_hash,
        new_access_expires_at,
        new_refresh_hash,
        new_refresh_expires_at,
        None,
        true,
    )
    .await
}

pub async fn refresh_subject(
    pool: &PgPool,
    app_id: Uuid,
    token_hash: &str,
) -> Result<Option<(Uuid, Uuid, Vec<String>)>> {
    Ok(sqlx::query_as(
        "SELECT g.user_id, g.workspace_id, g.scopes
         FROM oauth_tokens t JOIN oauth_grants g ON g.id = t.grant_id
         WHERE t.token_hash = $1 AND t.token_kind = 'refresh' AND g.app_id = $2
           AND t.expires_at > now() AND t.revoked_at IS NULL AND t.rotated_at IS NULL
           AND g.revoked_at IS NULL",
    )
    .bind(token_hash)
    .bind(app_id)
    .fetch_optional(pool)
    .await?)
}

#[allow(clippy::too_many_arguments)]
#[tracing::instrument(skip(pool, refresh_token_hash, new_access_hash, new_refresh_hash))]
pub async fn refresh_tokens_checked(
    pool: &PgPool,
    app_id: Uuid,
    refresh_token_hash: &str,
    new_access_hash: &str,
    new_access_expires_at: DateTime<Utc>,
    new_refresh_hash: Option<&str>,
    new_refresh_expires_at: DateTime<Utc>,
    requested_scopes: Option<&[OAuthScope]>,
    allowed: bool,
) -> Result<RefreshOutcome> {
    let mut tx = pool.begin().await?;

    let grant_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT g.id FROM oauth_grants g JOIN oauth_tokens t ON t.grant_id = g.id
         WHERE t.token_hash = $1 AND t.token_kind = 'refresh' AND g.app_id = $2
         FOR NO KEY UPDATE OF g",
    )
    .bind(refresh_token_hash)
    .bind(app_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(grant_id) = grant_id else {
        return Ok(RefreshOutcome::Invalid);
    };
    let Some(row) = sqlx::query_as::<_, RefreshTokenRow>(
        "
        SELECT t.id AS token_id, t.grant_id,
               g.app_id, a.client_type, (a.disabled_at IS NOT NULL) AS app_disabled,
               g.user_id, (u.disabled_at IS NOT NULL) AS user_disabled,
               g.workspace_id, g.scopes,
               (g.revoked_at IS NOT NULL) AS grant_revoked,
               (t.revoked_at IS NOT NULL) AS token_revoked,
               (t.expires_at <= now()) AS token_expired,
               (t.rotated_at IS NOT NULL) AS token_rotated
        FROM oauth_tokens AS t
        JOIN oauth_grants AS g ON g.id = t.grant_id
        JOIN oauth_apps AS a ON a.id = g.app_id
        JOIN users AS u ON u.id = g.user_id
        WHERE t.token_hash = $1
          AND t.token_kind = 'refresh'
          AND g.id = $2
        FOR UPDATE OF t
        ",
    )
    .bind(refresh_token_hash)
    .bind(grant_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(RefreshOutcome::Invalid);
    };

    if row.app_id != app_id || row.token_expired {
        return Ok(RefreshOutcome::Invalid);
    }

    // Reuse of a rotated refresh token revokes the entire grant.
    if row.token_rotated {
        sqlx::query(
            "
            UPDATE oauth_grants
            SET revoked_at = now(), revoked_reason = 'refresh_token_reuse'
            WHERE id = $1 AND revoked_at IS NULL
            ",
        )
        .bind(row.grant_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE oauth_tokens SET revoked_at = now() WHERE grant_id = $1 AND revoked_at IS NULL",
        )
        .bind(row.grant_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(RefreshOutcome::ReusedRevoked {
            grant_id: row.grant_id,
        });
    }

    if !allowed || row.token_revoked || row.grant_revoked || row.app_disabled || row.user_disabled {
        return Ok(RefreshOutcome::Invalid);
    }
    if requested_scopes.is_some_and(|requested| {
        requested
            .iter()
            .any(|scope| !row.scopes.iter().any(|granted| granted == scope.as_str()))
            || row
                .scopes
                .iter()
                .any(|granted| !requested.iter().any(|scope| granted == scope.as_str()))
    }) {
        return Ok(RefreshOutcome::InvalidScope);
    }

    let rotated_refresh = match row.client_type {
        ClientType::Public => {
            let Some(next_hash) = new_refresh_hash else {
                return Ok(RefreshOutcome::Invalid);
            };
            sqlx::query(
                "UPDATE oauth_tokens SET rotated_at = now(), last_used_at = now() WHERE id = $1",
            )
            .bind(row.token_id)
            .execute(&mut *tx)
            .await?;

            let refresh = sqlx::query_as::<_, OAuthToken>(
                "
                INSERT INTO oauth_tokens (grant_id, token_kind, token_hash, expires_at)
                VALUES ($1, 'refresh', $2, $3)
                RETURNING *
                ",
            )
            .bind(row.grant_id)
            .bind(next_hash)
            .bind(new_refresh_expires_at)
            .fetch_one(&mut *tx)
            .await?;
            Some(refresh)
        }
        ClientType::Confidential => {
            sqlx::query(
                "
                UPDATE oauth_tokens
                SET last_used_at = now(),
                    expires_at = GREATEST(expires_at, $2)
                WHERE id = $1
                ",
            )
            .bind(row.token_id)
            .bind(new_refresh_expires_at)
            .execute(&mut *tx)
            .await?;
            None
        }
    };

    let access_token = sqlx::query_as::<_, OAuthToken>(
        "
        INSERT INTO oauth_tokens (grant_id, token_kind, token_hash, expires_at)
        VALUES ($1, 'access', $2, $3)
        RETURNING *
        ",
    )
    .bind(row.grant_id)
    .bind(new_access_hash)
    .bind(new_access_expires_at)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query("UPDATE oauth_grants SET last_used_at = now() WHERE id = $1")
        .bind(row.grant_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(RefreshOutcome::Refreshed {
        grant_id: row.grant_id,
        user_id: row.user_id,
        workspace_id: row.workspace_id,
        scopes: row.scopes,
        access_token,
        refresh_token: rotated_refresh,
    })
}

/// Revokes a token belonging to `app_id`; revoking a live refresh token also
/// revokes the access tokens issued under the same grant.
#[tracing::instrument(skip(pool, token_hash))]
pub async fn revoke_token_by_hash(pool: &PgPool, app_id: Uuid, token_hash: &str) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let matched = sqlx::query_as::<_, (Uuid, Uuid, TokenKind)>(
        "
        SELECT t.id, t.grant_id, t.token_kind
        FROM oauth_tokens AS t
        JOIN oauth_grants AS g ON g.id = t.grant_id
        WHERE g.app_id = $1 AND t.token_hash = $2
          AND t.revoked_at IS NULL AND t.rotated_at IS NULL AND t.expires_at > now()
        FOR UPDATE OF t
        ",
    )
    .bind(app_id)
    .bind(token_hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, grant_id, kind)) = matched else {
        return Ok(false);
    };
    sqlx::query(
        "UPDATE oauth_tokens
         SET revoked_at = now()
         WHERE revoked_at IS NULL AND (
             id = $1 OR ($2 AND grant_id = $3 AND token_kind = 'access')
         )",
    )
    .bind(id)
    .bind(kind == TokenKind::Refresh)
    .bind(grant_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Deletes expired authorization codes while retaining replay markers for active grants.
#[tracing::instrument(skip(pool))]
pub async fn delete_expired_authorization_codes(pool: &PgPool) -> Result<u64> {
    let result = sqlx::query(
        "DELETE FROM oauth_authorization_codes AS c
         WHERE c.expires_at <= now()
           AND (c.used_at IS NULL OR NOT EXISTS (
               SELECT 1 FROM oauth_grants AS g WHERE g.id = c.grant_id AND g.revoked_at IS NULL
           ))",
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// Deletes expired access and refresh tokens.
#[tracing::instrument(skip(pool))]
pub async fn delete_expired_tokens(pool: &PgPool) -> Result<u64> {
    let result = sqlx::query("DELETE FROM oauth_tokens WHERE expires_at <= now()")
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

/// Deletes grants that were revoked more than 12 months ago.
#[tracing::instrument(skip(pool))]
pub async fn delete_old_revoked_grants(pool: &PgPool) -> Result<u64> {
    let result = sqlx::query(
        "DELETE FROM oauth_grants WHERE revoked_at IS NOT NULL AND revoked_at <= now() - interval '12 months'",
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}
