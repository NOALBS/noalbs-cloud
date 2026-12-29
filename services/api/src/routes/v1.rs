//! Public `/api/v1` router (mounted at `/v1` inside the API service, since the
//! reverse proxy strips `/api`).
//!
//! Routes here opt into OAuth2 `Authorization: Bearer` authentication via the
//! [`AllowBearerAuth`] request extension and each handler's `Scope*` marker.
//! Handlers are reused directly from the existing route modules rather than
//! duplicating business logic.

use axum::{
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::Response,
};
use utoipa::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    app::ApiState,
    permissions::AllowBearerAuth,
    routes::{ErrorBody, ErrorCode},
};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "NOALBS Cloud Public API",
        version = "1",
        description = "OAuth2-authenticated public API for NOALBS Cloud workspaces and switchers."
    ),
    servers((url = "/api/v1", description = "NOALBS Cloud Public API v1")),
    components(schemas(ErrorBody))
)]
struct V1ApiDoc;

/// Attaches RFC 6750 `WWW-Authenticate: Bearer` challenges to `/v1` auth errors
/// so OAuth2 clients can distinguish missing credentials, invalid/expired tokens,
/// and insufficient scopes without affecting cookie-only dashboard routes.
async fn bearer_challenge(request: Request, next: Next) -> Response {
    let has_bearer = crate::permissions::has_bearer_header(request.headers());
    let mut response = next.run(request).await;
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

/// Scope-tagged routes for the public API.
pub fn router() -> OpenApiRouter<ApiState> {
    OpenApiRouter::with_openapi(V1ApiDoc::openapi())
        .routes(routes!(crate::routes::plans::workspace_plan_v1))
        .routes(routes!(crate::routes::switchers::list_switchers))
        .routes(routes!(crate::routes::switchers::get_switcher))
        .routes(routes!(crate::routes::feed::switch_scene))
        .layer(middleware::from_fn(bearer_challenge))
        .layer(axum::Extension(AllowBearerAuth))
}

#[cfg(test)]
pub fn openapi() -> utoipa::openapi::OpenApi {
    router().into_openapi()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::{
        Json, Router,
        extract::{FromRef, State},
        http::{StatusCode, header},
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
    use uuid::Uuid;

    use crate::{
        auth_cache::AuthCache,
        permissions::{
            AllowBearerAuth, AuthEnv, CurrentUser, SESSION_COOKIE_NAME, ScopeSwitchersControl,
            ScopeSwitchersManage, ScopeSwitchersRead, SwitcherAuthorized, SwitcherControl,
            SwitcherManage, SwitcherView, WorkspaceAuthorized,
        },
        routes::{ApiResult, switchers::SwitcherDto},
    };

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
    fn v1_openapi_lists_proof_routes_without_touching_dashboard_openapi() {
        let v1_doc = super::openapi();
        let paths: Vec<&String> = v1_doc.paths.paths.keys().collect();
        assert!(
            paths
                .iter()
                .any(|p| p.as_str() == "/workspaces/{workspace_id}/switchers")
        );
        assert!(
            paths
                .iter()
                .any(|p| p.as_str() == "/workspaces/{workspace_id}/switchers/{switcher_id}")
        );
        assert!(
            paths
                .iter()
                .any(|p| p.as_str()
                    == "/workspaces/{workspace_id}/switchers/{switcher_id}/obs/scene")
        );
        let plan_path = "/workspaces/{workspace_id}/plan";
        let public_plan = serde_json::to_value(&v1_doc.paths.paths[plan_path]).unwrap();
        assert_eq!(
            public_plan["get"]["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/PublicWorkspacePlanDto"
        );
        assert_eq!(paths.len(), 4);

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
