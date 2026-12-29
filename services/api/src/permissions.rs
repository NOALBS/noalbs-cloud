use axum::extract::{FromRef, FromRequestParts, MatchedPath, RawPathParams};
use axum::http::{HeaderMap, header, request::Parts};
use axum_extra::extract::cookie::{Key, PrivateCookieJar};
use chrono::{DateTime, Utc};
use db::oauth::OAuthScope;
use db::organizations::OrganizationPermission;
use db::support::SupportLevel;
use db::workspaces::{WorkspacePermission, WorkspaceRoleEnum};
use std::marker::PhantomData;
use std::sync::Arc;
use uuid::Uuid;

use crate::{app::ApiState, auth_cache::AuthCache, routes::ApiError};

/// The subset of [`ApiState`] that authentication and authorization extractors
/// read, extracted via [`FromRef`] so routes and integration tests can share
/// the exact same extractors without needing a live NATS cluster.
#[derive(Clone)]
pub struct AuthEnv {
    pub db: db::DbPool,
    pub auth: Arc<AuthCache>,
}

impl FromRef<ApiState> for AuthEnv {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            db: state.db.clone(),
            auth: state.auth.clone(),
        }
    }
}

/// Request extension inserted by the `/v1` router layer to allow OAuth2
/// `Authorization: Bearer` authentication on scope-tagged routes.
///
/// Any route mounted outside `/v1` does not carry this extension and therefore
/// rejects bearer tokens even if the handler itself declares an OAuth scope.
#[derive(Debug, Clone, Copy)]
pub struct AllowBearerAuth;

/// The static OAuth2 scope a route requires for `Authorization: Bearer`
/// requests, or `None` when the route is cookie-only.
pub trait OAuthScopeRequirement {
    const SCOPE: Option<OAuthScope>;
}

/// Default scope marker: cookie-only route. Rejects `Authorization: Bearer`.
pub struct CookieOnly;

impl OAuthScopeRequirement for CookieOnly {
    const SCOPE: Option<OAuthScope> = None;
}

macro_rules! scope_markers {
    ($($(#[$doc:meta])* $marker:ident => $scope:ident;)*) => {
        $(
            $(#[$doc])*
            pub struct $marker;

            impl OAuthScopeRequirement for $marker {
                const SCOPE: Option<OAuthScope> = Some(OAuthScope::$scope);
            }
        )*
    };
}

scope_markers! {
    /// Requires the `workspace:read` OAuth2 scope for bearer requests.
    ScopeWorkspaceRead => WorkspaceRead;
    /// Requires the `switchers:read` OAuth2 scope for bearer requests.
    ScopeSwitchersRead => SwitchersRead;
    /// Requires the `switchers:control` OAuth2 scope for bearer requests.
    ScopeSwitchersControl => SwitchersControl;
    /// Requires the `stream-info:write` OAuth2 scope for bearer requests.
    ScopeStreamInfoWrite => StreamInfoWrite;
    /// Requires the `devices:control` OAuth2 scope for bearer requests.
    ScopeDevicesControl => DevicesControl;
    /// Requires the `switchers:manage` OAuth2 scope for bearer requests.
    ScopeSwitchersManage => SwitchersManage;
    /// Requires the `secrets:read` OAuth2 scope for bearer requests.
    ScopeSecretsRead => SecretsRead;
}

/// The resolved OAuth2 grant behind a bearer-authenticated request.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct OAuthPrincipal {
    pub token_id: Uuid,
    pub expires_at: DateTime<Utc>,
    pub grant_id: Uuid,
    pub app_id: Uuid,
    pub app_name: String,
    pub workspace_id: Uuid,
    pub scopes: Vec<OAuthScope>,
    pub all_switchers: bool,
    pub switcher_ids: Vec<Uuid>,
}

/// The authenticated API user, resolved from a valid private session cookie.
#[derive(Debug, Clone)]
pub struct CurrentUser(pub db::users::User);

impl CurrentUser {
    pub fn id(&self) -> Uuid {
        self.0.id
    }

    pub fn is_staff(&self) -> bool {
        self.0.staff
    }
}

impl<St> FromRequestParts<St> for CurrentUser
where
    St: Send + Sync,
    AuthEnv: FromRef<St>,
    Key: FromRef<St>,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &St,
    ) -> std::result::Result<Self, Self::Rejection> {
        if !matches!(bearer_header(&parts.headers), BearerHeader::Absent) {
            return Err(ApiError::unauthorized(
                "This endpoint does not accept bearer authentication",
            ));
        }
        let env = AuthEnv::from_ref(state);
        let cookies = PrivateCookieJar::from_request_parts(parts, state)
            .await
            .expect("PrivateCookieJar extraction is infallible");
        let session_id = session_id_from_cookie(&cookies)?;
        let user = env
            .auth
            .user(&env.db, session_id)
            .await?
            .ok_or_else(|| ApiError::unauthorized("Invalid or expired session"))?;
        record_on_request("user.id", user.id);

        Ok(Self(user))
    }
}

/// A signed-in staff user, for the admin section. Anyone else gets 403.
#[derive(Debug, Clone)]
pub struct Staff(pub CurrentUser);

impl<St> FromRequestParts<St> for Staff
where
    St: Send + Sync,
    AuthEnv: FromRef<St>,
    Key: FromRef<St>,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &St,
    ) -> std::result::Result<Self, Self::Rejection> {
        let user = CurrentUser::from_request_parts(parts, state).await?;
        if !user.is_staff() {
            return Err(ApiError::forbidden("forbidden", "Staff only"));
        }
        Ok(Self(user))
    }
}

/// The signed-in user plus the session they're using, for routes that manage
/// sessions and connections ("this device").
#[derive(Debug, Clone, Copy)]
pub struct CurrentSession {
    pub user_id: Uuid,
    pub session_id: Uuid,
}

impl<St> FromRequestParts<St> for CurrentSession
where
    St: Send + Sync,
    AuthEnv: FromRef<St>,
    Key: FromRef<St>,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &St,
    ) -> std::result::Result<Self, Self::Rejection> {
        if !matches!(bearer_header(&parts.headers), BearerHeader::Absent) {
            return Err(ApiError::unauthorized(
                "This endpoint does not accept bearer authentication",
            ));
        }
        let env = AuthEnv::from_ref(state);
        let cookies = PrivateCookieJar::from_request_parts(parts, state)
            .await
            .expect("PrivateCookieJar extraction is infallible");
        let session_id = session_id_from_cookie(&cookies)?;
        let user_id = db::sessions::user_id_for_active_session(&env.db, session_id)
            .await?
            .ok_or_else(|| ApiError::unauthorized("Invalid or expired session"))?;
        record_on_request("user.id", user_id);

        Ok(Self {
            user_id,
            session_id,
        })
    }
}

/// The static permission a route requires for a workspace resource.
pub trait WorkspacePermissionRequirement {
    const PERMISSION: WorkspacePermission;
}

macro_rules! permission_markers {
    ($($(#[$doc:meta])* $marker:ident => $permission:ident;)*) => {
        $(
            $(#[$doc])*
            pub struct $marker;

            impl WorkspacePermissionRequirement for $marker {
                const PERMISSION: WorkspacePermission = WorkspacePermission::$permission;
            }
        )*
    };
}

permission_markers! {
    /// Requires `account.view` for the workspace in the route path.
    AccountView => ACCOUNT_VIEW;
    /// Requires `account.manage` for the workspace in the route path.
    AccountManage => ACCOUNT_MANAGE;
    /// Requires `switcher.view` for the workspace in the route path.
    SwitcherView => SWITCHER_VIEW;
    /// Requires `switcher.control` for the workspace in the route path.
    SwitcherControl => SWITCHER_CONTROL;
    /// Requires `switcher.manage` for the workspace in the route path.
    SwitcherManage => SWITCHER_MANAGE;
    /// Requires `billing.manage` for the workspace in the route path.
    BillingManage => BILLING_MANAGE;
    /// Requires `workspace.delete` (the owner) for the workspace in the route path.
    WorkspaceDelete => WORKSPACE_DELETE;
    /// Requires `workspace.transfer` (the owner) for the workspace in the route path.
    WorkspaceTransfer => WORKSPACE_TRANSFER;
    /// Requires `workspace.support_access` (owner, admin) for the workspace in the route path.
    SupportAccessManage => WORKSPACE_SUPPORT_ACCESS;
}

/// The static permission a route requires for an organization.
pub trait OrganizationPermissionRequirement {
    const PERMISSION: OrganizationPermission;
}

macro_rules! organization_permission_markers {
    ($($(#[$doc:meta])* $marker:ident => $permission:ident;)*) => {
        $(
            $(#[$doc])*
            pub struct $marker;

            impl OrganizationPermissionRequirement for $marker {
                const PERMISSION: OrganizationPermission = OrganizationPermission::$permission;
            }
        )*
    };
}

organization_permission_markers! {
    /// Requires `org.view` for the organization in the route path.
    OrgView => VIEW;
    /// Requires `org.manage` (create, change and delete clients) for the organization in the route path.
    OrgManage => MANAGE;
    /// Requires `org.members` (the team) for the organization in the route path.
    OrgMembers => MEMBERS;
}

/// An organization from the route path whose team the current user is on with
/// the route's permission. Staff go through the admin routes instead.
pub struct OrganizationAuthorized<P>(pub OrganizationAccess, PhantomData<P>);

impl<P> OrganizationAuthorized<P> {
    pub fn into_access(self) -> OrganizationAccess {
        self.0
    }
}

pub struct OrganizationAccess {
    pub organization_id: Uuid,
    pub user: CurrentUser,
}

impl<P, St> FromRequestParts<St> for OrganizationAuthorized<P>
where
    P: OrganizationPermissionRequirement + Send + Sync,
    St: Send + Sync,
    AuthEnv: FromRef<St>,
    Key: FromRef<St>,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &St,
    ) -> std::result::Result<Self, Self::Rejection> {
        let env = AuthEnv::from_ref(state);
        let organization_id = uuid_path_param(parts, state, "organization_id").await?;
        let user = CurrentUser::from_request_parts(parts, state).await?;

        // Not on the team: the same answer as for one that doesn't exist.
        if db::organizations::member_role(&env.db, organization_id, user.id())
            .await?
            .is_none()
        {
            return Err(ApiError::not_found("Organization not found"));
        }
        if !db::organizations::has_permission(&env.db, organization_id, user.id(), P::PERMISSION)
            .await?
        {
            return Err(ApiError::forbidden(
                "forbidden",
                "You do not have permission to do this in this organization",
            ));
        }

        Ok(Self(
            OrganizationAccess {
                organization_id,
                user,
            },
            PhantomData,
        ))
    }
}

/// A workspace resource for which the route's permission requirement is met.
///
/// `P` is a compile-time permission marker and `S` is the optional OAuth2 scope
/// marker (defaulting to [`CookieOnly`], which rejects bearer tokens). A route
/// opts into bearer auth under `/v1` by passing a `Scope*` marker next to `P`.
pub struct WorkspaceAuthorized<P, S = CookieOnly>(pub WorkspaceAccess, PhantomData<(P, S)>);

impl<P, S> WorkspaceAuthorized<P, S> {
    pub fn into_access(self) -> WorkspaceAccess {
        self.0
    }
}

impl<P, S, St> FromRequestParts<St> for WorkspaceAuthorized<P, S>
where
    P: WorkspacePermissionRequirement + Send + Sync,
    S: OAuthScopeRequirement + Send + Sync,
    St: Send + Sync,
    AuthEnv: FromRef<St>,
    Key: FromRef<St>,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &St,
    ) -> std::result::Result<Self, Self::Rejection> {
        WorkspaceAccess::extract(parts, state, P::PERMISSION, S::SCOPE)
            .await
            .map(|access| Self(access, PhantomData))
    }
}

/// The workspace and authenticated user established by a permission extractor.
pub struct WorkspaceAccess {
    pub workspace_id: Uuid,
    pub user: CurrentUser,
    pub via: Via,
    /// The organization that owns this workspace, when it is a client workspace.
    pub organization_name: Option<String>,
    /// Why members can't run or change switchers here, when NOALBS or the
    /// organization suspended the workspace. Never set for NOALBS support.
    pub suspension: Option<String>,
    /// Present when the request authenticated with an OAuth2 bearer token.
    pub oauth: Option<OAuthPrincipal>,
}

/// How the user got into the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// A member whose role has the permission.
    Member,
    /// On the team of the organization that owns this client workspace, whose role
    /// there has the permission. The team acts as the owner without being a member.
    Organization,
    /// Staff without that permission as a member: NOALBS support, under a grant
    /// that covers the request (the workspace's own, or a break-glass one).
    /// Every request is logged for the workspace (`db::support`).
    Support {
        grant_id: Uuid,
        level: SupportLevel,
        break_glass: bool,
    },
}

impl WorkspaceAccess {
    async fn extract<St>(
        parts: &mut Parts,
        state: &St,
        permission: WorkspacePermission,
        required_scope: Option<OAuthScope>,
    ) -> std::result::Result<Self, ApiError>
    where
        St: Send + Sync,
        AuthEnv: FromRef<St>,
        Key: FromRef<St>,
    {
        let env = AuthEnv::from_ref(state);
        let workspace_id = uuid_path_param(parts, state, "workspace_id").await?;
        record_on_request("workspace.id", workspace_id);

        match bearer_header(&parts.headers) {
            BearerHeader::Absent => {}
            BearerHeader::Malformed => {
                return Err(ApiError::unauthorized("Invalid bearer token"));
            }
            BearerHeader::Token(token) => {
                let token = token.to_owned();
                return Self::extract_bearer(
                    parts,
                    &env.db,
                    workspace_id,
                    permission,
                    required_scope,
                    &token,
                )
                .await;
            }
        }

        let user = CurrentUser::from_request_parts(parts, state).await?;

        let member = env
            .auth
            .member_access(&env.db, workspace_id, user.id(), permission)
            .await?;
        if member.allowed || member.organization_allowed {
            let suspension = suspension_message(&member);
            let access = Self {
                workspace_id,
                user,
                via: if member.allowed {
                    Via::Member
                } else {
                    Via::Organization
                },
                organization_name: member.organization_name,
                suspension,
                oauth: None,
            };
            if [
                WorkspacePermission::SWITCHER_CONTROL,
                WorkspacePermission::SWITCHER_MANAGE,
            ]
            .contains(&permission)
            {
                access.require_active()?;
            }
            return Ok(access);
        }
        if !user.is_staff() {
            return Err(ApiError::forbidden(
                "forbidden",
                "You do not have permission to do this in this workspace",
            ));
        }

        // Nothing was seen or done without a grant, so a refusal isn't logged.
        let grant = db::support::active_grants(&env.db, workspace_id)
            .await?
            .into_iter()
            .find(|grant| support_allows(grant.level, permission))
            .ok_or_else(|| {
                ApiError::forbidden(
                    "support_access_required",
                    "The workspace hasn't allowed NOALBS support to do this",
                )
            })?;
        let staff_name = user_display_name_with_db(&env.db, user.id()).await?;
        let route = parts.extensions.get::<MatchedPath>().map_or_else(
            || parts.uri.path().to_owned(),
            |path| path.as_str().to_owned(),
        );
        let switcher_id = uuid_path_param(parts, state, "switcher_id").await.ok();
        db::support::log_access(
            &env.db,
            &db::support::Access {
                workspace_id,
                grant_id: Some(grant.id),
                staff_user_id: user.id(),
                staff_name: &staff_name,
                method: parts.method.as_str(),
                route: &route,
                switcher_id,
            },
        )
        .await?;

        Ok(Self {
            workspace_id,
            user,
            via: Via::Support {
                grant_id: grant.id,
                level: grant.level,
                break_glass: grant.break_glass,
            },
            organization_name: member.organization_name,
            suspension: None,
            oauth: None,
        })
    }

    async fn extract_bearer(
        parts: &mut Parts,
        db: &db::DbPool,
        workspace_id: Uuid,
        permission: WorkspacePermission,
        required_scope: Option<OAuthScope>,
        token: &str,
    ) -> std::result::Result<Self, ApiError> {
        if parts.extensions.get::<AllowBearerAuth>().is_none() {
            return Err(ApiError::unauthorized(
                "Bearer authentication is only accepted under /api/v1",
            ));
        }
        let Some(required_scope) = required_scope else {
            return Err(ApiError::unauthorized(
                "This endpoint does not accept bearer authentication",
            ));
        };

        let active = match parts.extensions.remove::<ResolvedBearer>() {
            Some(ResolvedBearer(active)) => active,
            None => {
                db::oauth::lookup_active_access_token(db, &common::tokens::hash_text(token)).await?
            }
        }
        .ok_or_else(|| ApiError::unauthorized("Invalid or expired access token"))?;
        let mut user = active.user;
        record_on_request("user.id", user.id);

        if active.workspace_id != workspace_id {
            return Err(ApiError::forbidden(
                "workspace_not_in_grant",
                "This token does not have access to this workspace",
            ));
        }
        let scopes: Vec<OAuthScope> = active
            .scopes
            .iter()
            .filter_map(|scope| OAuthScope::parse(scope))
            .collect();
        if !scopes.contains(&required_scope) {
            return Err(ApiError::forbidden(
                "insufficient_scope",
                format!("This token is missing the {required_scope} scope"),
            ));
        }

        if user.disabled_at.is_some() {
            return Err(ApiError::unauthorized("Invalid or expired access token"));
        }
        // Staff powers and NOALBS support access never apply to OAuth tokens.
        user.staff = false;

        // Read current role permissions directly (never from the 5s dashboard cache)
        // so role downgrades, removals, and admins-only changes take effect at once.
        let member = db::workspaces::member_access(db, workspace_id, user.id, permission).await?;
        if !(member.allowed || member.organization_allowed) {
            return Err(ApiError::forbidden(
                "forbidden",
                "You do not have permission to do this in this workspace",
            ));
        }
        if member.apps_admins_only
            && !member.organization_allowed
            && !matches!(
                member.member_role,
                Some(WorkspaceRoleEnum::Owner | WorkspaceRoleEnum::Admin)
            )
        {
            return Err(ApiError::forbidden(
                "admins_only_apps",
                "This workspace only allows admins to use connected apps",
            ));
        }

        let suspension = suspension_message(&member);
        let access = Self {
            workspace_id,
            user: CurrentUser(user),
            via: if member.allowed {
                Via::Member
            } else {
                Via::Organization
            },
            organization_name: member.organization_name,
            suspension,
            oauth: Some(OAuthPrincipal {
                token_id: active.token_id,
                expires_at: active.expires_at,
                grant_id: active.grant_id,
                app_id: active.app_id,
                app_name: active.app_name,
                workspace_id: active.workspace_id,
                scopes,
                all_switchers: active.all_switchers,
                switcher_ids: active.switcher_ids,
            }),
        };
        if [
            WorkspacePermission::SWITCHER_CONTROL,
            WorkspacePermission::SWITCHER_MANAGE,
        ]
        .contains(&permission)
        {
            access.require_active()?;
        }
        Ok(access)
    }

    /// Whether this request's grant covers `switcher_id` (always true for
    /// cookie sessions and grants with `all_switchers`).
    pub fn allows_switcher(&self, switcher_id: Uuid) -> bool {
        match &self.oauth {
            None => true,
            Some(oauth) => oauth.all_switchers || oauth.switcher_ids.contains(&switcher_id),
        }
    }

    /// Whether this request holds `scope` (always true for cookie sessions).
    pub fn has_scope(&self, scope: OAuthScope) -> bool {
        match &self.oauth {
            None => true,
            Some(oauth) => oauth.scopes.contains(&scope),
        }
    }

    /// Refuses a suspended workspace: members can still look, fix billing or
    /// leave, but not run or change switchers. Routes that take a weaker
    /// permission than `switcher.control` but still act call this themselves.
    pub fn require_active(&self) -> std::result::Result<(), ApiError> {
        match &self.suspension {
            Some(message) => Err(ApiError::forbidden("workspace_suspended", message.clone())),
            None => Ok(()),
        }
    }

    /// Whether this is NOALBS support rather than a member.
    pub fn is_support(&self) -> bool {
        matches!(self.via, Via::Support { .. })
    }

    /// Refuses NOALBS support, for what only the workspace's members may do.
    pub fn members_only(&self) -> std::result::Result<(), ApiError> {
        if self.is_support() {
            return Err(ApiError::forbidden(
                "members_only",
                "Only members of the workspace can do this",
            ));
        }
        Ok(())
    }

    /// Refuses support on routes that hand out a secret or a way to one (raw
    /// stats, the Moblin password, the connect token, a stored stream server
    /// password sent to another address). For OAuth tokens, requires `secrets:read`.
    pub fn secrets_allowed(&self) -> std::result::Result<(), ApiError> {
        if self.is_support() {
            return Err(ApiError::forbidden(
                "support_secret",
                "NOALBS support can't see or use the workspace's secrets",
            ));
        }
        if !self.has_scope(OAuthScope::SecretsRead) {
            return Err(ApiError::forbidden(
                "insufficient_scope",
                "This token is missing the secrets:read scope",
            ));
        }
        Ok(())
    }

    /// Who did it, for the activity feed; support and OAuth apps are marked as such.
    pub async fn display_name(&self, state: &ApiState) -> std::result::Result<String, ApiError> {
        self.display_name_with_db(&state.db).await
    }

    pub async fn display_name_with_db(
        &self,
        db: &db::DbPool,
    ) -> std::result::Result<String, ApiError> {
        let name = user_display_name_with_db(db, self.user.id()).await?;
        if let Some(oauth) = &self.oauth {
            return Ok(format!("{name} ({})", oauth.app_name));
        }
        Ok(match self.via {
            Via::Member => format!("{name} (Web)"),
            Via::Organization => match &self.organization_name {
                Some(organization) => format!("{name} ({organization})"),
                None => format!("{name} (Web)"),
            },
            Via::Support { .. } => format!("NOALBS support ({name})"),
        })
    }
}

/// What a support grant of `level` lets staff do. Billing, members, deleting
/// or handing over the workspace and support access itself are never included.
pub fn support_allows(level: SupportLevel, permission: WorkspacePermission) -> bool {
    let view = [
        WorkspacePermission::ACCOUNT_VIEW,
        WorkspacePermission::SWITCHER_VIEW,
    ];
    let control = [
        WorkspacePermission::SWITCHER_CONTROL,
        WorkspacePermission::SWITCHER_MANAGE,
    ];
    match level {
        SupportLevel::View => view.contains(&permission),
        SupportLevel::Control => view.contains(&permission) || control.contains(&permission),
    }
}

/// A user's display name: their most recently used linked account's.
pub async fn user_display_name(
    state: &ApiState,
    user_id: Uuid,
) -> std::result::Result<String, ApiError> {
    user_display_name_with_db(&state.db, user_id).await
}

async fn user_display_name_with_db(
    db: &db::DbPool,
    user_id: Uuid,
) -> std::result::Result<String, ApiError> {
    let profiles = db::oauth2_connections::list_profiles_for_user(db, user_id).await?;
    Ok(profiles
        .into_iter()
        .next()
        .map_or_else(|| "Someone".to_owned(), |profile| profile.provider_username))
}

/// Who is acting in a workspace, for rules that depend on the actor's role
/// (such as which roles they may hand out).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    /// Staff, acting in a workspace they may not be a member of.
    Staff,
    Member(WorkspaceRoleEnum),
    /// The team of the organization that owns a client workspace.
    Organization,
}

impl Actor {
    /// Whether this actor has owner-level say over roles and members.
    pub fn is_owner_or_staff(self) -> bool {
        matches!(
            self,
            Self::Staff | Self::Organization | Self::Member(WorkspaceRoleEnum::Owner)
        )
    }
}

impl WorkspaceAccess {
    /// Whether the user also has `permission` here, beyond what the route required.
    pub async fn can(
        &self,
        state: &ApiState,
        permission: WorkspacePermission,
    ) -> std::result::Result<bool, ApiError> {
        if let Via::Support { level, .. } = self.via
            && support_allows(level, permission)
        {
            return Ok(true);
        }

        let access =
            db::workspaces::member_access(&state.db, self.workspace_id, self.user.id(), permission)
                .await?;
        Ok(access.allowed || access.organization_allowed)
    }

    /// The workspace's owner, or the team of the organization that owns this
    /// client workspace: who decides what the others see. Never NOALBS support.
    pub async fn is_owner(&self, state: &ApiState) -> std::result::Result<bool, ApiError> {
        Ok(match self.via {
            Via::Organization => true,
            Via::Support { .. } => false,
            Via::Member => {
                db::workspaces::member_role(&state.db, self.workspace_id, self.user.id()).await?
                    == Some(WorkspaceRoleEnum::Owner)
            }
        })
    }

    /// The actor's standing in this workspace.
    pub async fn actor(&self, state: &ApiState) -> std::result::Result<Actor, ApiError> {
        if self.oauth.is_none() && self.user.is_staff() {
            return Ok(Actor::Staff);
        }
        if self.via == Via::Organization {
            return Ok(Actor::Organization);
        }

        db::workspaces::member_role(&state.db, self.workspace_id, self.user.id())
            .await?
            .map(Actor::Member)
            .ok_or_else(|| {
                ApiError::forbidden("forbidden", "You are not a member of this workspace")
            })
    }
}

/// A switcher in the workspace from the route path, for which the route's
/// permission requirement (and optional OAuth2 scope) is met.
///
/// Reads the `workspace_id` and `switcher_id` path parameters, enforces the
/// OAuth2 grant's switcher boundary for bearer requests, and answers 404 when
/// the switcher belongs to another workspace.
pub struct SwitcherAuthorized<P, S = CookieOnly>(pub SwitcherAccess, PhantomData<(P, S)>);

impl<P, S> SwitcherAuthorized<P, S> {
    pub fn into_access(self) -> SwitcherAccess {
        self.0
    }
}

pub struct SwitcherAccess {
    pub workspace: WorkspaceAccess,
    pub switcher: db::switchers::Switcher,
}

impl<P, S, St> FromRequestParts<St> for SwitcherAuthorized<P, S>
where
    P: WorkspacePermissionRequirement + Send + Sync,
    S: OAuthScopeRequirement + Send + Sync,
    St: Send + Sync,
    AuthEnv: FromRef<St>,
    Key: FromRef<St>,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &St,
    ) -> std::result::Result<Self, Self::Rejection> {
        let env = AuthEnv::from_ref(state);
        let workspace = WorkspaceAccess::extract(parts, state, P::PERMISSION, S::SCOPE).await?;
        let switcher_id = uuid_path_param(parts, state, "switcher_id").await?;
        record_on_request("switcher.id", switcher_id);
        if !workspace.allows_switcher(switcher_id) {
            return Err(ApiError::forbidden(
                "switcher_not_in_grant",
                "This token does not have access to this switcher",
            ));
        }
        let switcher =
            db::switchers::get_in_workspace(&env.db, workspace.workspace_id, switcher_id)
                .await?
                .ok_or_else(|| ApiError::not_found("Switcher not found"))?;

        Ok(Self(
            SwitcherAccess {
                workspace,
                switcher,
            },
            PhantomData,
        ))
    }
}

fn suspension_message(member: &db::workspaces::MemberAccess) -> Option<String> {
    member.suspended_reason.as_deref().map(|reason| {
        // Its organization's suspension is not for its customers to read.
        match (&member.organization_name, member.suspended_by_organization) {
            (Some(organization), true) if !member.organization_allowed => {
                format!("This workspace is paused. {organization} manages it: ask them.")
            }
            _ => format!("NOALBS suspended this workspace: {reason}"),
        }
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BearerHeader<'a> {
    Absent,
    Malformed,
    Token(&'a str),
}

pub(crate) fn has_bearer_header(headers: &HeaderMap) -> bool {
    !matches!(bearer_header(headers), BearerHeader::Absent)
}

#[derive(Clone)]
pub(crate) struct ResolvedBearer(pub(crate) Option<db::oauth::ActiveAccessToken>);

pub(crate) fn bearer_header(headers: &HeaderMap) -> BearerHeader<'_> {
    let Some(raw) = headers.get(header::AUTHORIZATION) else {
        return BearerHeader::Absent;
    };
    let Ok(value) = raw.to_str() else {
        return BearerHeader::Malformed;
    };
    let value = value.trim();
    let Some((scheme, rest)) = value.split_once(char::is_whitespace) else {
        return if value.eq_ignore_ascii_case("bearer") {
            BearerHeader::Malformed
        } else {
            BearerHeader::Absent
        };
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return BearerHeader::Absent;
    }
    let token = rest.trim();
    if token.is_empty() || token.contains(char::is_whitespace) {
        BearerHeader::Malformed
    } else {
        BearerHeader::Token(token)
    }
}

/// Reads a UUID path parameter by name, so extractors work on routes with
/// several parameters.
async fn uuid_path_param<St>(
    parts: &mut Parts,
    state: &St,
    name: &str,
) -> std::result::Result<Uuid, ApiError>
where
    St: Send + Sync,
{
    let params = RawPathParams::from_request_parts(parts, state)
        .await
        .map_err(|_| ApiError::bad_request("invalid_path", "Invalid path parameters"))?;
    let value = params
        .iter()
        .find_map(|(key, value)| (key == name).then_some(value))
        .ok_or_else(|| ApiError::bad_request("invalid_path", format!("Missing {name}")))?;

    Uuid::parse_str(value)
        .map_err(|_| ApiError::bad_request("invalid_path", format!("Invalid {name}")))
}

/// The name of the encrypted cookie containing a `user_sessions.id`.
pub const SESSION_COOKIE_NAME: &str = "id";

fn session_id_from_cookie(cookies: &PrivateCookieJar) -> std::result::Result<Uuid, ApiError> {
    let session = cookies
        .get(SESSION_COOKIE_NAME)
        .ok_or_else(|| ApiError::unauthorized("Missing session cookie"))?;

    Uuid::parse_str(session.value()).map_err(|_| ApiError::unauthorized("Invalid session cookie"))
}

/// Puts who/what a request is about on its span (`request_spans`).
fn record_on_request(field: &'static str, id: Uuid) {
    tracing::Span::current().record(field, tracing::field::display(id));
}

#[cfg(test)]
mod tests {
    use axum_extra::extract::cookie::{Cookie, Key, PrivateCookieJar};
    use uuid::Uuid;

    use db::support::SupportLevel;
    use db::workspaces::WorkspacePermission;

    use super::{
        AccountManage, AccountView, BillingManage, SESSION_COOKIE_NAME, SupportAccessManage,
        SwitcherControl, SwitcherManage, SwitcherView, WorkspacePermissionRequirement,
        session_id_from_cookie, support_allows,
    };

    #[test]
    fn permission_markers_use_the_expected_database_permissions() {
        assert_eq!(AccountView::PERMISSION.as_str(), "account.view");
        assert_eq!(AccountManage::PERMISSION.as_str(), "account.manage");
        assert_eq!(SwitcherView::PERMISSION.as_str(), "switcher.view");
        assert_eq!(SwitcherControl::PERMISSION.as_str(), "switcher.control");
        assert_eq!(SwitcherManage::PERMISSION.as_str(), "switcher.manage");
        assert_eq!(BillingManage::PERMISSION.as_str(), "billing.manage");
        assert_eq!(
            SupportAccessManage::PERMISSION.as_str(),
            "workspace.support_access"
        );
    }

    #[test]
    fn support_grants_cover_switchers_but_never_the_workspace_itself() {
        use SupportLevel::{Control, View};
        use WorkspacePermission as P;

        assert!(support_allows(View, P::ACCOUNT_VIEW));
        assert!(support_allows(View, P::SWITCHER_VIEW));
        assert!(!support_allows(View, P::SWITCHER_CONTROL));
        assert!(!support_allows(View, P::SWITCHER_MANAGE));
        assert!(support_allows(Control, P::SWITCHER_CONTROL));
        assert!(support_allows(Control, P::SWITCHER_MANAGE));
        for level in [View, Control] {
            for never in [
                P::ACCOUNT_MANAGE,
                P::BILLING_MANAGE,
                P::WORKSPACE_DELETE,
                P::WORKSPACE_TRANSFER,
                P::WORKSPACE_SUPPORT_ACCESS,
            ] {
                assert!(!support_allows(level, never));
            }
        }
    }

    #[test]
    fn parses_private_session_cookie() {
        let session_id = Uuid::new_v4();
        let cookies = PrivateCookieJar::new(Key::generate())
            .add(Cookie::new(SESSION_COOKIE_NAME, session_id.to_string()));

        assert_eq!(session_id_from_cookie(&cookies).unwrap(), session_id);
    }

    #[test]
    fn rejects_missing_or_malformed_session_cookie() {
        assert!(session_id_from_cookie(&PrivateCookieJar::new(Key::generate())).is_err());

        let cookies = PrivateCookieJar::new(Key::generate())
            .add(Cookie::new(SESSION_COOKIE_NAME, "not-a-uuid"));
        assert!(session_id_from_cookie(&cookies).is_err());
    }

    #[test]
    fn organization_markers_use_the_expected_database_permissions() {
        use super::{OrgManage, OrgMembers, OrgView, OrganizationPermissionRequirement};

        assert_eq!(OrgView::PERMISSION.as_str(), "org.view");
        assert_eq!(OrgManage::PERMISSION.as_str(), "org.manage");
        assert_eq!(OrgMembers::PERMISSION.as_str(), "org.members");
    }

    #[test]
    fn an_organization_has_owner_level_say_over_roles() {
        use super::Actor;

        // What it may do beyond that comes from `organization_role_permissions`
        // (no billing, no transfer: see the db tests).
        assert!(Actor::Organization.is_owner_or_staff());
    }

    #[test]
    fn a_suspended_workspace_refuses_what_its_members_would_change() {
        use super::{CurrentUser, Via, WorkspaceAccess};

        let access = |suspension: Option<&str>| WorkspaceAccess {
            workspace_id: Uuid::new_v4(),
            user: CurrentUser(db::users::User {
                id: Uuid::new_v4(),
                whitelisted: true,
                staff: false,
                last_workspace_id: None,
                disabled_at: None,
                disabled_reason: None,
                created_at: None,
                updated_at: None,
            }),
            via: Via::Member,
            organization_name: None,
            suspension: suspension.map(str::to_owned),
            oauth: None,
        };

        assert!(access(None).require_active().is_ok());
        let error = access(Some("NOALBS suspended this workspace: abuse"))
            .require_active()
            .unwrap_err();
        assert_eq!(error.status(), axum::http::StatusCode::FORBIDDEN);
        assert_eq!(error.code(), "workspace_suspended");
        assert_eq!(error.message(), "NOALBS suspended this workspace: abuse");
    }

    #[test]
    fn scope_markers_map_to_expected_oauth_scopes() {
        use super::{
            CookieOnly, OAuthScopeRequirement, ScopeDevicesControl, ScopeSecretsRead,
            ScopeStreamInfoWrite, ScopeSwitchersControl, ScopeSwitchersManage, ScopeSwitchersRead,
            ScopeWorkspaceRead,
        };
        use db::oauth::OAuthScope;

        assert_eq!(CookieOnly::SCOPE, None);
        assert_eq!(ScopeWorkspaceRead::SCOPE, Some(OAuthScope::WorkspaceRead));
        assert_eq!(ScopeSwitchersRead::SCOPE, Some(OAuthScope::SwitchersRead));
        assert_eq!(
            ScopeSwitchersControl::SCOPE,
            Some(OAuthScope::SwitchersControl)
        );
        assert_eq!(
            ScopeStreamInfoWrite::SCOPE,
            Some(OAuthScope::StreamInfoWrite)
        );
        assert_eq!(ScopeDevicesControl::SCOPE, Some(OAuthScope::DevicesControl));
        assert_eq!(
            ScopeSwitchersManage::SCOPE,
            Some(OAuthScope::SwitchersManage)
        );
        assert_eq!(ScopeSecretsRead::SCOPE, Some(OAuthScope::SecretsRead));
    }

    #[test]
    fn bearer_header_parses_rfc_6750_authorization_values() {
        use axum::http::{HeaderMap, HeaderValue, header};

        use super::{BearerHeader, bearer_header};

        let mut headers = HeaderMap::new();
        assert_eq!(bearer_header(&headers), BearerHeader::Absent);

        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic abc"));
        assert_eq!(bearer_header(&headers), BearerHeader::Absent);

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer noalbs_at_secret"),
        );
        assert_eq!(
            bearer_header(&headers),
            BearerHeader::Token("noalbs_at_secret")
        );

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer  noalbs_at_secret  "),
        );
        assert_eq!(
            bearer_header(&headers),
            BearerHeader::Token("noalbs_at_secret")
        );

        for bad in ["Bearer", "Bearer   ", "Bearer a b"] {
            headers.insert(header::AUTHORIZATION, HeaderValue::from_static(bad));
            assert_eq!(bearer_header(&headers), BearerHeader::Malformed, "{bad}");
        }
    }

    #[test]
    fn oauth_principal_enforces_switcher_boundary_and_secrets_scope() {
        use db::oauth::OAuthScope;

        use super::{CurrentUser, OAuthPrincipal, Via, WorkspaceAccess};

        let s1 = Uuid::new_v4();
        let s2 = Uuid::new_v4();
        let base_user = || {
            CurrentUser(db::users::User {
                id: Uuid::new_v4(),
                whitelisted: true,
                staff: false,
                last_workspace_id: None,
                disabled_at: None,
                disabled_reason: None,
                created_at: None,
                updated_at: None,
            })
        };

        let scoped = WorkspaceAccess {
            workspace_id: Uuid::new_v4(),
            user: base_user(),
            via: Via::Member,
            organization_name: None,
            suspension: None,
            oauth: Some(OAuthPrincipal {
                token_id: Uuid::new_v4(),
                expires_at: chrono::Utc::now(),
                grant_id: Uuid::new_v4(),
                app_id: Uuid::new_v4(),
                app_name: "Deck".into(),
                workspace_id: Uuid::new_v4(),
                scopes: vec![OAuthScope::SwitchersRead],
                all_switchers: false,
                switcher_ids: vec![s1],
            }),
        };
        assert!(scoped.allows_switcher(s1));
        assert!(!scoped.allows_switcher(s2));
        assert!(scoped.has_scope(OAuthScope::SwitchersRead));
        assert!(!scoped.has_scope(OAuthScope::SecretsRead));
        assert_eq!(
            scoped.secrets_allowed().unwrap_err().code(),
            "insufficient_scope"
        );

        let all = WorkspaceAccess {
            workspace_id: Uuid::new_v4(),
            user: base_user(),
            via: Via::Member,
            organization_name: None,
            suspension: None,
            oauth: Some(OAuthPrincipal {
                token_id: Uuid::new_v4(),
                expires_at: chrono::Utc::now(),
                grant_id: Uuid::new_v4(),
                app_id: Uuid::new_v4(),
                app_name: "Deck".into(),
                workspace_id: Uuid::new_v4(),
                scopes: vec![OAuthScope::SwitchersRead, OAuthScope::SecretsRead],
                all_switchers: true,
                switcher_ids: vec![],
            }),
        };
        assert!(all.allows_switcher(s1));
        assert!(all.allows_switcher(s2));
        assert!(all.secrets_allowed().is_ok());
    }
}
