use std::sync::Arc;

use axum::{
    Extension, Router,
    extract::FromRef,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use axum_extra::extract::cookie::{Cookie, Key, PrivateCookieJar};
use chrono::Utc;
use common::tokens;
use db::{
    oauth::{self, ClientType, NewOAuthApp, OAuthApp},
    organizations::{self, OrganizationRole},
    workspaces::{self, WorkspaceRoleEnum},
};
use reqwest::Method;
use serde_json::{Value, json};
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

use super::{authorize, management, protocol, validation};
use crate::{
    auth_cache::AuthCache,
    permissions::{AllowBearerAuth, AuthEnv, SESSION_COOKIE_NAME},
    routes::switchers,
};

const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const REDIRECT: &str = "http://127.0.0.1:12345/cb?registered=yes";
const ISSUER: &str = "https://cloud.example.test";
const DELETE: Method = Method::DELETE;
const GET: Method = Method::GET;
const PATCH: Method = Method::PATCH;
const POST: Method = Method::POST;

#[derive(Clone)]
struct TestState {
    env: AuthEnv,
    key: Key,
}

impl FromRef<TestState> for Key {
    fn from_ref(state: &TestState) -> Self {
        state.key.clone()
    }
}

impl FromRef<TestState> for AuthEnv {
    fn from_ref(state: &TestState) -> Self {
        state.env.clone()
    }
}

impl FromRef<TestState> for protocol::Issuer {
    fn from_ref(_: &TestState) -> Self {
        Self(ISSUER.to_owned())
    }
}

struct Fixture {
    url: String,
    client: reqwest::Client,
    owner: Uuid,
    workspace: Uuid,
    switcher: Uuid,
    app: OAuthApp,
    cookie: String,
    key: Key,
}

impl Fixture {
    async fn new(pool: &PgPool) -> Self {
        let state = TestState {
            env: AuthEnv {
                db: pool.clone(),
                auth: Arc::new(AuthCache::new()),
            },
            key: Key::generate(),
        };
        let v1 = Router::new()
            .route(
                "/workspaces/{workspace_id}/switchers/{switcher_id}",
                get(switchers::get_switcher),
            )
            .layer(Extension(AllowBearerAuth));
        let (management, _) = management::router::<TestState>().split_for_parts();
        let router = protocol::router()
            .merge(management)
            .route("/oauth/authorize", get(authorize::authorize))
            .route("/oauth/authorize/approve", post(authorize::approve))
            .route("/oauth/authorize/deny", post(authorize::deny))
            .nest("/v1", v1)
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let owner = db::users::create(pool).await.unwrap().id;
        let workspace = workspaces::create(pool, owner, "Workspace", "slug")
            .await
            .unwrap()
            .id;
        let switcher = db::switchers::create(pool, workspace, "Main", b"connect-hash")
            .await
            .unwrap()
            .id;
        let app = create_app(
            pool,
            owner,
            ClientType::Public,
            None,
            "http://127.0.0.1/cb?registered=yes",
        )
        .await;
        let cookie = session_cookie(pool, &state.key, owner).await;
        Self {
            url,
            client: reqwest::Client::new(),
            owner,
            workspace,
            switcher,
            app,
            cookie,
            key: state.key,
        }
    }

    fn authorize_request(&self, scope: &str) -> Value {
        json!({
            "client_id": self.app.client_id, "redirect_uri": REDIRECT, "scope": scope,
            "state": "a&b=☀", "response_type": "code",
            "code_challenge": tokens::pkce_s256_challenge(VERIFIER), "code_challenge_method": "S256",
        })
    }

    fn approve_request(&self, scope: &str, granted_scopes: &[&str]) -> Value {
        let mut request = self.authorize_request(scope);
        request["workspace_id"] = json!(self.workspace);
        request["switcher_ids"] = json!([self.switcher]);
        request["all_switchers"] = json!(false);
        request["granted_scopes"] = json!(granted_scopes);
        request
    }

    async fn consent(&self, request: &Value, cookie: &str) -> reqwest::Response {
        self.client
            .get(format!("{}/oauth/authorize", self.url))
            .header(header::COOKIE, cookie)
            .query(request)
            .send()
            .await
            .unwrap()
    }

    async fn consent_post(&self, method: &str, request: &Value, cookie: &str) -> reqwest::Response {
        self.client
            .post(format!("{}/oauth/authorize/{method}", self.url))
            .header(header::COOKIE, cookie)
            .json(request)
            .send()
            .await
            .unwrap()
    }

    async fn approve(&self) -> String {
        let body = ok(self
            .consent_post(
                "approve",
                &self.approve_request("switchers:read", &["switchers:read"]),
                &self.cookie,
            )
            .await)
        .await;
        let url = Url::parse(body["redirect_url"].as_str().unwrap()).unwrap();
        assert_eq!(url.port(), Some(12345));
        assert!(
            url.query_pairs()
                .any(|(key, value)| key == "state" && value == "a&b=☀")
        );
        assert!(
            url.query_pairs()
                .any(|(key, value)| key == "registered" && value == "yes")
        );
        url.query_pairs()
            .find(|(key, _)| key == "code")
            .unwrap()
            .1
            .into_owned()
    }

    async fn exchange(&self, code: &str, redirect: &str, verifier: &str) -> reqwest::Response {
        self.client
            .post(format!("{}/oauth/token", self.url))
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", &self.app.client_id),
                ("code", code),
                ("redirect_uri", redirect),
                ("code_verifier", verifier),
            ])
            .send()
            .await
            .unwrap()
    }

    async fn refresh(&self, token: &Value) -> reqwest::Response {
        self.client.post(format!("{}/oauth/token", self.url)).json(&json!({
            "grant_type": "refresh_token", "client_id": self.app.client_id, "refresh_token": token,
        })).send().await.unwrap()
    }

    async fn revoke(&self, token: &Value) -> reqwest::Response {
        self.client
            .post(format!("{}/oauth/revoke", self.url))
            .json(&json!({
                "client_id": self.app.client_id, "token": token, "token_type_hint": "refresh_token",
            }))
            .send()
            .await
            .unwrap()
    }

    async fn validate(&self, token: &Value) -> reqwest::Response {
        self.client
            .get(format!("{}/oauth/validate", self.url))
            .bearer_auth(token.as_str().unwrap())
            .send()
            .await
            .unwrap()
    }

    async fn manage(
        &self,
        method: Method,
        path: &str,
        cookie: &str,
        body: Option<&Value>,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.url))
            .header(header::COOKIE, cookie);
        if let Some(body) = body {
            request = request.json(body);
        }
        request.send().await.unwrap()
    }
}

async fn create_app(
    pool: &PgPool,
    owner: Uuid,
    client_type: ClientType,
    secret: Option<&str>,
    redirect: &str,
) -> OAuthApp {
    oauth::create_app(
        pool,
        &NewOAuthApp {
            owner_user_id: owner,
            client_id: &tokens::oauth_client_id(),
            client_type,
            client_secret_hash: secret.map(tokens::hash_text).as_deref(),
            name: "Deck Controller",
            description: "App description",
            website_url: None,
            privacy_policy_url: None,
            contact_email: None,
            redirect_uris: &[redirect.to_owned()],
            developer_terms_accepted_at: Utc::now(),
        },
    )
    .await
    .unwrap()
}

async fn session_cookie(pool: &PgPool, key: &Key, user_id: Uuid) -> String {
    let connection: Uuid = sqlx::query_scalar(
        "INSERT INTO oauth2_connections (user_id, provider, access_token, provider_id, provider_username)
         VALUES ($1, 'TWITCH'::oauth2_provider, 'test', $2, 'User') RETURNING id",
    ).bind(user_id).bind(user_id.to_string()).fetch_one(pool).await.unwrap();
    let session = db::sessions::create(
        pool,
        connection,
        Utc::now() + db::sessions::IDLE_LIFETIME,
        None,
    )
    .await
    .unwrap();
    let cookies = PrivateCookieJar::new(key.clone())
        .add(Cookie::new(SESSION_COOKIE_NAME, session.id.to_string()))
        .into_response();
    cookies.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .into()
}

async fn ok(response: reqwest::Response) -> Value {
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn oauth_error(response: reqwest::Response, status: StatusCode, error: &str) {
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response.headers()[header::PRAGMA], "no-cache");
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["error"], error);
    assert!(body["error_description"].is_string());
}

async fn consent_error(response: reqwest::Response, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    assert!(!response.headers().contains_key(header::LOCATION));
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["error"]["code"], code);
    assert!(body.get("redirect_url").is_none());
    assert!(body["error"].get("redirect_url").is_none());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn authorize_redirects_parameter_errors_only_after_validating_the_destination(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    for (field, value, code) in [
        ("response_type", Some("token"), "unsupported_response_type"),
        ("scope", Some("unsupported:read"), "invalid_scope"),
        ("code_challenge", Some("short"), "invalid_request"),
        ("code_challenge_method", Some("plain"), "invalid_request"),
        ("code_challenge", None, "invalid_request"),
        ("code_challenge_method", None, "invalid_request"),
        ("response_type", None, "invalid_request"),
        ("scope", None, "invalid_request"),
    ] {
        let mut request = f.authorize_request("switchers:read");
        if let Some(value) = value {
            request[field] = json!(value);
        } else {
            request.as_object_mut().unwrap().remove(field);
        }
        let response = f.consent(&request, &f.cookie).await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{field}={value:?}"
        );
        assert!(!response.headers().contains_key(header::LOCATION));
        let body: Value = response.json().await.unwrap();
        let error = &body["error"];
        assert_eq!(error["code"], code);
        let url = Url::parse(error["redirect_url"].as_str().unwrap()).unwrap();
        assert_eq!(url.port(), Some(12345));
        assert_eq!(url.path(), "/cb");
        let pairs: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(pairs["registered"], "yes");
        assert_eq!(pairs["error"], code);
        assert_eq!(
            pairs["error_description"],
            error["message"].as_str().unwrap()
        );
        assert_eq!(pairs["state"], "a&b=☀");
    }
    for (field, value, code) in [
        ("client_id", Some("unknown"), "invalid_client"),
        (
            "redirect_uri",
            Some("https://elsewhere.test/cb"),
            "invalid_redirect_uri",
        ),
        ("client_id", None, "invalid_client"),
        ("redirect_uri", None, "invalid_redirect_uri"),
    ] {
        let mut request = f.authorize_request("unsupported");
        if let Some(value) = value {
            request[field] = json!(value);
        } else {
            request.as_object_mut().unwrap().remove(field);
        }
        consent_error(
            f.consent(&request, &f.cookie).await,
            StatusCode::BAD_REQUEST,
            code,
        )
        .await;
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn public_authorize_exchange_validate_refresh_revoke(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let consent = ok(f
        .consent(
            &f.authorize_request("switchers:read switchers:read"),
            &f.cookie,
        )
        .await)
    .await;
    assert_eq!(consent["app"]["id"], json!(f.app.id));
    assert_eq!(consent["app"]["unverified"], true);
    for field in ["website_url", "privacy_policy_url", "contact_email"] {
        assert_eq!(consent["app"].get(field), Some(&Value::Null));
    }
    assert_eq!(consent["requested_scopes"], json!(["switchers:read"]));
    assert_eq!(
        consent["workspaces"][0]["switchers"][0]["id"],
        json!(f.switcher)
    );
    assert_eq!(consent["workspaces"][0]["can_authorize"], true);
    let code = f.approve().await;
    let response = f.exchange(&code, REDIRECT, VERIFIER).await;
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let initial = ok(response).await;
    assert_eq!(initial["token_type"], "Bearer");
    assert_eq!(initial["expires_in"], 14_400);
    assert_eq!(initial["scope"], "switchers:read");
    let switcher = f
        .client
        .get(format!(
            "{}/v1/workspaces/{}/switchers/{}",
            f.url, f.workspace, f.switcher
        ))
        .bearer_auth(initial["access_token"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(ok(switcher).await["id"], json!(f.switcher));
    let validation = ok(f.validate(&initial["access_token"]).await).await;
    assert_eq!(validation["workspace_id"], json!(f.workspace));
    assert_eq!(validation["switcher_ids"], json!([f.switcher]));
    assert_eq!(validation["all_switchers"], false);
    assert_eq!(validation["scopes"], json!(["switchers:read"]));
    assert_eq!(validation["app"]["client_id"], f.app.client_id);
    assert_eq!(validation["user_id"], json!(f.owner));
    assert!(validation["expires_at"].is_string());
    let expanded = f
        .client
        .post(format!("{}/oauth/token", f.url))
        .json(&json!({
            "grant_type": "refresh_token",
            "client_id": f.app.client_id,
            "refresh_token": initial["refresh_token"],
            "scope": "secrets:read",
        }))
        .send()
        .await
        .unwrap();
    oauth_error(expanded, StatusCode::BAD_REQUEST, "invalid_scope").await;
    let next = ok(f.refresh(&initial["refresh_token"]).await).await;
    assert_ne!(next["refresh_token"], initial["refresh_token"]);
    assert_eq!(
        f.revoke(&next["refresh_token"]).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        f.revoke(&next["refresh_token"]).await.status(),
        StatusCode::OK
    );
    let invalid = f.validate(&next["access_token"]).await;
    assert_eq!(
        invalid.headers()[header::WWW_AUTHENTICATE],
        "Bearer error=\"invalid_token\""
    );
    oauth_error(invalid, StatusCode::UNAUTHORIZED, "invalid_token").await;
    oauth_error(
        f.refresh(&next["refresh_token"]).await,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn code_is_bound_to_proof_redirect_and_exact_grant(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let replaced = f.approve().await;
    let code = f.approve().await;
    oauth_error(
        f.exchange(&replaced, REDIRECT, VERIFIER).await,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
    oauth_error(
        f.exchange(&code, REDIRECT, "short").await,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
    oauth_error(
        f.exchange(&code, REDIRECT, &"A".repeat(43)).await,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
    oauth_error(
        f.exchange(&code, &REDIRECT.replace("12345", "54321"), VERIFIER)
            .await,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
    ok(f.exchange(&code, REDIRECT, VERIFIER).await).await;
    oauth_error(
        f.exchange(&code, REDIRECT, VERIFIER).await,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_same_app_code_replay_revokes_the_first_exchange(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let expired = f.approve().await;
    sqlx::query("UPDATE oauth_authorization_codes SET expires_at = now() WHERE code_hash = $1")
        .bind(tokens::hash_text(&expired))
        .execute(&pool)
        .await
        .unwrap();
    let code = f.approve().await;
    let issued = ok(f.exchange(&code, REDIRECT, VERIFIER).await).await;
    let other = create_app(&pool, f.owner, ClientType::Public, None, REDIRECT).await;
    let wrong_app = f
        .client
        .post(format!("{}/oauth/token", f.url))
        .json(&json!({
            "grant_type": "authorization_code", "client_id": other.client_id, "code": code,
            "redirect_uri": REDIRECT, "code_verifier": VERIFIER,
        }))
        .send()
        .await
        .unwrap();
    oauth_error(wrong_app, StatusCode::BAD_REQUEST, "invalid_grant").await;
    for rejected in [tokens::oauth_authorization_code(), expired] {
        oauth_error(
            f.exchange(&rejected, REDIRECT, VERIFIER).await,
            StatusCode::BAD_REQUEST,
            "invalid_grant",
        )
        .await;
    }
    ok(f.validate(&issued["access_token"]).await).await;
    let refreshed = ok(f.refresh(&issued["refresh_token"]).await).await;
    sqlx::query("UPDATE oauth_authorization_codes SET expires_at = now() WHERE code_hash = $1")
        .bind(tokens::hash_text(&code))
        .execute(&pool)
        .await
        .unwrap();
    oauth::delete_expired_authorization_codes(&pool)
        .await
        .unwrap();
    oauth_error(
        f.exchange(&code, REDIRECT, VERIFIER).await,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
    for pair in [&issued, &refreshed] {
        let response = f
            .client
            .get(format!(
                "{}/v1/workspaces/{}/switchers/{}",
                f.url, f.workspace, f.switcher
            ))
            .bearer_auth(pair["access_token"].as_str().unwrap())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        oauth_error(
            f.refresh(&pair["refresh_token"]).await,
            StatusCode::BAD_REQUEST,
            "invalid_grant",
        )
        .await;
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn ipv6_loopback_can_choose_a_port_but_must_exchange_with_that_exact_port(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let app = create_app(&pool, f.owner, ClientType::Public, None, "http://[::1]/cb").await;
    let mut request = f.approve_request("switchers:read", &["switchers:read"]);
    request["client_id"] = json!(app.client_id);
    request["redirect_uri"] = json!("http://[::1]:8080/cb");
    let mut authorize = f.authorize_request("switchers:read");
    authorize["client_id"] = request["client_id"].clone();
    authorize["redirect_uri"] = request["redirect_uri"].clone();
    ok(f.consent(&authorize, &f.cookie).await).await;
    let approved = ok(f.consent_post("approve", &request, &f.cookie).await).await;
    let url = Url::parse(approved["redirect_url"].as_str().unwrap()).unwrap();
    assert_eq!(url.port(), Some(8080));
    let code = url.query_pairs().find(|(key, _)| key == "code").unwrap().1;
    let exchange = |redirect: &str| {
        f.client
            .post(format!("{}/oauth/token", f.url))
            .json(&json!({
                "grant_type": "authorization_code", "client_id": app.client_id, "code": code,
                "redirect_uri": redirect, "code_verifier": VERIFIER,
            }))
            .send()
    };
    oauth_error(
        exchange("http://[::1]:8081/cb").await.unwrap(),
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
    ok(exchange("http://[::1]:8080/cb").await.unwrap()).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn refresh_scope_must_match_the_grant_when_provided(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let request = f.approve_request(
        "workspace:read switchers:read",
        &["workspace:read", "switchers:read"],
    );
    let approved = ok(f.consent_post("approve", &request, &f.cookie).await).await;
    let redirect = Url::parse(approved["redirect_url"].as_str().unwrap()).unwrap();
    let code = redirect
        .query_pairs()
        .find(|(key, _)| key == "code")
        .unwrap()
        .1;
    let initial = ok(f.exchange(&code, REDIRECT, VERIFIER).await).await;
    let refresh_with_scope = |scope: &str| {
        f.client
            .post(format!("{}/oauth/token", f.url))
            .json(&json!({
                "grant_type": "refresh_token", "client_id": f.app.client_id,
                "refresh_token": initial["refresh_token"], "scope": scope,
            }))
    };
    for scope in [
        "switchers:read",
        "workspace:read switchers:read secrets:read",
        "",
    ] {
        oauth_error(
            refresh_with_scope(scope).send().await.unwrap(),
            StatusCode::BAD_REQUEST,
            "invalid_scope",
        )
        .await;
    }
    let exact = ok(refresh_with_scope("switchers:read workspace:read")
        .send()
        .await
        .unwrap())
    .await;
    assert_eq!(exact["scope"], initial["scope"]);
    let omitted = ok(f.refresh(&exact["refresh_token"]).await).await;
    assert_eq!(omitted["scope"], initial["scope"]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn reuse_of_rotated_refresh_revokes_grant(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let code = f.approve().await;
    let initial = ok(f.exchange(&code, REDIRECT, VERIFIER).await).await;
    let next = ok(f.refresh(&initial["refresh_token"]).await).await;
    oauth_error(
        f.refresh(&initial["refresh_token"]).await,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
    oauth_error(
        f.validate(&next["access_token"]).await,
        StatusCode::UNAUTHORIZED,
        "invalid_token",
    )
    .await;
    oauth_error(
        f.refresh(&next["refresh_token"]).await,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
    )
    .await;
    assert_eq!(
        oauth::list_grants_for_user(&pool, f.owner, true)
            .await
            .unwrap()[0]
            .revoked_reason
            .as_deref(),
        Some("refresh_token_reuse")
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn confidential_client_uses_secret_and_keeps_refresh_token(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let secret = tokens::oauth_client_secret();
    let redirect = "https://client.example.test/callback";
    let app = create_app(
        &pool,
        f.owner,
        ClientType::Confidential,
        Some(&secret),
        redirect,
    )
    .await;
    let mut approve = f.approve_request("switchers:read", &["switchers:read"]);
    approve["client_id"] = json!(app.client_id);
    approve["redirect_uri"] = json!(redirect);
    let redirect_with_code = ok(f.consent_post("approve", &approve, &f.cookie).await).await;
    let url = Url::parse(redirect_with_code["redirect_url"].as_str().unwrap()).unwrap();
    let code = url.query_pairs().find(|(key, _)| key == "code").unwrap().1;
    let exchange = f.client.post(format!("{}/oauth/token", f.url)).form(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", redirect),
        ("code_verifier", VERIFIER),
    ]);
    let bad_secret = exchange
        .try_clone()
        .unwrap()
        .basic_auth(&app.client_id, Some("wrong"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        bad_secret.headers()[header::WWW_AUTHENTICATE],
        "Basic realm=\"OAuth\""
    );
    oauth_error(bad_secret, StatusCode::UNAUTHORIZED, "invalid_client").await;
    let initial = ok(exchange
        .basic_auth(&app.client_id, Some(&secret))
        .send()
        .await
        .unwrap())
    .await;
    let refresh = f
        .client
        .post(format!("{}/oauth/token", f.url))
        .json(&json!({
            "grant_type":"refresh_token", "client_id": app.client_id, "client_secret": secret,
            "refresh_token": initial["refresh_token"],
        }));
    let next = ok(refresh.try_clone().unwrap().send().await.unwrap()).await;
    assert!(next.get("refresh_token").is_none());
    assert_eq!(refresh.send().await.unwrap().status(), StatusCode::OK);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn consent_blocks_scope_escalation_admins_only_and_staff_only(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let operator = db::users::create(&pool).await.unwrap().id;
    workspaces::add_member(&pool, f.workspace, operator, WorkspaceRoleEnum::Operator)
        .await
        .unwrap();
    let cookie = session_cookie(&pool, &f.key, operator).await;
    for scope in ["secrets:read", "switchers:manage"] {
        consent_error(
            f.consent_post("approve", &f.approve_request(scope, &[scope]), &cookie)
                .await,
            StatusCode::FORBIDDEN,
            "scope_not_grantable",
        )
        .await;
    }
    consent_error(
        f.consent_post(
            "approve",
            &f.approve_request("switchers:read", &[]),
            &cookie,
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invalid_scope",
    )
    .await;
    let mut request = f.approve_request("switchers:read", &["switchers:read"]);
    request["switcher_ids"] = json!([Uuid::new_v4()]);
    consent_error(
        f.consent_post("approve", &request, &cookie).await,
        StatusCode::BAD_REQUEST,
        "invalid_switchers",
    )
    .await;
    workspaces::set_apps_admins_only(&pool, f.workspace, true)
        .await
        .unwrap();
    let result = ok(f
        .consent(&f.authorize_request("switchers:read"), &cookie)
        .await)
    .await;
    assert_eq!(result["workspaces"][0]["can_authorize"], false);
    assert_eq!(result["workspaces"][0]["blocked_reason"], "admins_only");
    consent_error(
        f.consent_post(
            "approve",
            &f.approve_request("switchers:read", &["switchers:read"]),
            &cookie,
        )
        .await,
        StatusCode::FORBIDDEN,
        "admins_only_apps",
    )
    .await;

    let staff = db::users::create(&pool).await.unwrap().id;
    sqlx::query("UPDATE users SET staff = true WHERE id = $1")
        .bind(staff)
        .execute(&pool)
        .await
        .unwrap();
    let staff_cookie = session_cookie(&pool, &f.key, staff).await;
    let result = ok(f
        .consent(&f.authorize_request("switchers:read"), &staff_cookie)
        .await)
    .await;
    assert_eq!(result["workspaces"], json!([]));
    consent_error(
        f.consent_post(
            "approve",
            &f.approve_request("switchers:read", &["switchers:read"]),
            &staff_cookie,
        )
        .await,
        StatusCode::FORBIDDEN,
        "scope_not_grantable",
    )
    .await;

    let org = organizations::create(
        &pool,
        "Team",
        "team",
        organizations::Limits {
            max_switchers: 3,
            max_stream_servers: 1,
            max_workspace_members: 3,
            history_days: 7,
        },
        f.owner,
    )
    .await
    .unwrap();
    organizations::add_member(&pool, org.id, operator, OrganizationRole::Member)
        .await
        .unwrap();
    let client = organizations::create_client(&pool, org.id, f.owner, "Client", "client", None)
        .await
        .unwrap();
    workspaces::set_apps_admins_only(&pool, client.id, true)
        .await
        .unwrap();
    let result = ok(f
        .consent(&f.authorize_request("switchers:manage"), &cookie)
        .await)
    .await;
    let workspace = result["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == json!(client.id))
        .unwrap();
    assert_eq!(workspace["role"], "organization");
    assert_eq!(workspace["can_authorize"], true);
    let mut request = f.approve_request("switchers:manage", &["switchers:manage"]);
    request["workspace_id"] = json!(client.id);
    request["switcher_ids"] = json!([]);
    request["all_switchers"] = json!(true);
    ok(f.consent_post("approve", &request, &cookie).await).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn consent_rejects_invalid_redirects_and_disabled_apps_and_serves_metadata(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let mut request = f.authorize_request("switchers:read");
    request["client_id"] = json!("unknown");
    consent_error(
        f.consent(&request, &f.cookie).await,
        StatusCode::BAD_REQUEST,
        "invalid_client",
    )
    .await;
    request["client_id"] = json!(f.app.client_id);
    request["redirect_uri"] = json!("http://127.0.0.1:12345/other");
    consent_error(
        f.consent(&request, &f.cookie).await,
        StatusCode::BAD_REQUEST,
        "invalid_redirect_uri",
    )
    .await;
    consent_error(
        f.consent_post("deny", &request, &f.cookie).await,
        StatusCode::BAD_REQUEST,
        "invalid_redirect_uri",
    )
    .await;
    request["redirect_uri"] = json!(REDIRECT);
    let denied = ok(f.consent_post("deny", &request, &f.cookie).await).await;
    let url = Url::parse(denied["redirect_url"].as_str().unwrap()).unwrap();
    assert!(
        url.query_pairs()
            .any(|(key, value)| key == "error" && value == "access_denied")
    );
    assert!(
        url.query_pairs()
            .any(|(key, value)| key == "state" && value == "a&b=☀")
    );
    let code = f.approve().await;
    let second_workspace = workspaces::create(&pool, f.owner, "Other", "other")
        .await
        .unwrap();
    let mut approve = f.approve_request("switchers:read", &["switchers:read"]);
    approve["workspace_id"] = json!(second_workspace.id);
    approve["all_switchers"] = json!(true);
    approve["switcher_ids"] = json!([]);
    let redirect = ok(f.consent_post("approve", &approve, &f.cookie).await).await;
    let redirect = Url::parse(redirect["redirect_url"].as_str().unwrap()).unwrap();
    let pending = redirect
        .query_pairs()
        .find(|(key, _)| key == "code")
        .unwrap()
        .1;
    let tokens = ok(f.exchange(&code, REDIRECT, VERIFIER).await).await;
    oauth::set_app_disabled(&pool, f.app.id, Some("disabled for test"))
        .await
        .unwrap();
    consent_error(
        f.consent(&request, &f.cookie).await,
        StatusCode::BAD_REQUEST,
        "invalid_client",
    )
    .await;
    oauth_error(
        f.exchange(&pending, REDIRECT, VERIFIER).await,
        StatusCode::BAD_REQUEST,
        "invalid_client",
    )
    .await;
    oauth_error(
        f.validate(&tokens["access_token"]).await,
        StatusCode::UNAUTHORIZED,
        "invalid_token",
    )
    .await;
    let metadata = ok(f
        .client
        .get(format!("{}/.well-known/oauth-authorization-server", f.url))
        .send()
        .await
        .unwrap())
    .await;
    assert_eq!(metadata["issuer"], ISSUER);
    assert_eq!(
        metadata["authorization_endpoint"],
        format!("{ISSUER}/oauth/authorize")
    );
    assert_eq!(
        metadata["token_endpoint"],
        format!("{ISSUER}/api/oauth/token")
    );
    assert_eq!(
        metadata["revocation_endpoint"],
        format!("{ISSUER}/api/oauth/revoke")
    );
    assert_eq!(
        metadata["code_challenge_methods_supported"],
        json!(["S256"])
    );
    assert_eq!(metadata["scopes_supported"], json!(oauth::OAuthScope::ALL));
}

#[test]
fn validates_redirects_and_rejects_names_imitating_noalbs() {
    assert!(validation::impersonates_noalbs(
        "Official NO-ALBS Companion"
    ));
    assert!(!validation::impersonates_noalbs("Stream Deck Companion"));
    for url in [
        "http://localhost/callback",
        "http://127.1/cb",
        "http://127.0.0.1/cb#fragment",
        "https://user@example.test/cb",
        "https:///example.test/cb",
    ] {
        assert!(validation::redirect_uri(url).is_none(), "{url}");
    }
    let https = ["https://example.test/cb".into()];
    assert!(validation::registered_redirect("https://example.test/cb", &https).is_some());
    assert!(validation::registered_redirect("https://example.test:443/cb", &https).is_none());
    let loopback = ["http://127.0.0.1/cb?registered=yes".into()];
    assert!(validation::registered_redirect(REDIRECT, &loopback).is_some());
    assert!(
        validation::registered_redirect("http://127.0.0.1:123/cb?registered=no", &loopback)
            .is_none()
    );
    assert!(validation::redirect_uri("http://[::1]").is_some());
    assert!(validation::redirect_uri("http://[::1]:8080/cb").is_some());
    let ipv6 = ["http://[::1]/cb".into()];
    assert!(validation::registered_redirect("http://[::1]:8080/cb", &ipv6).is_some());
    assert!(validation::registered_redirect("http://127.0.0.1:8080/cb", &ipv6).is_none());
}

fn assert_no_app_secret(app: &Value) {
    assert!(app.get("client_secret").is_none());
    assert!(app.get("client_secret_hash").is_none());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn manages_only_owned_apps_and_returns_secrets_once(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let request = json!({
        "name": "Switcher Companion",
        "website_url": "https://example.test",
        "privacy_policy_url": "https://example.test/privacy#policy",
        "contact_email": "owner@example.test",
        "client_type": "confidential",
        "redirect_uris": ["https://example.test/callback"],
        "developer_terms_accepted": true,
    });
    for (field, value, code) in [
        ("name", json!("NO-ALBS Official Client"), "invalid_app_name"),
        (
            "redirect_uris",
            json!(["http://example.test/callback"]),
            "invalid_redirect_uri",
        ),
        ("redirect_uris", json!([]), "invalid_redirect_uri"),
        (
            "website_url",
            json!("https:///example.test"),
            "invalid_app_url",
        ),
        (
            "privacy_policy_url",
            json!("http://example.test/privacy"),
            "invalid_app_url",
        ),
        ("contact_email", json!("   "), "invalid_contact_email"),
        (
            "contact_email",
            json!("dev@example..com"),
            "invalid_contact_email",
        ),
        (
            "contact_email",
            json!("dev@.example.com"),
            "invalid_contact_email",
        ),
        (
            "contact_email",
            json!("dev@example.com."),
            "invalid_contact_email",
        ),
        (
            "contact_email",
            json!(".dev@example.com"),
            "invalid_contact_email",
        ),
        (
            "contact_email",
            json!("dev.@example.com"),
            "invalid_contact_email",
        ),
        (
            "contact_email",
            json!("d..ev@example.com"),
            "invalid_contact_email",
        ),
        (
            "contact_email",
            json!("dev@-example.com"),
            "invalid_contact_email",
        ),
        (
            "developer_terms_accepted",
            json!(false),
            "developer_terms_required",
        ),
    ] {
        let mut invalid = request.clone();
        invalid[field] = value;
        consent_error(
            f.manage(POST, "/oauth/apps", &f.cookie, Some(&invalid))
                .await,
            StatusCode::BAD_REQUEST,
            code,
        )
        .await;
    }

    let response = f
        .manage(POST, "/oauth/apps", &f.cookie, Some(&request))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let created: Value = response.json().await.unwrap();
    let id: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
    let secret = created["client_secret"].as_str().unwrap();
    assert!(secret.starts_with(tokens::OAUTH_CLIENT_SECRET_PREFIX));
    assert!(created.get("client_secret_hash").is_none());
    assert_eq!(created["description"], "");
    assert!(created["developer_terms_accepted_at"].is_string());
    let stored = oauth::get_app_by_id(&pool, id).await.unwrap().unwrap();
    assert_eq!(
        stored.client_secret_hash.as_deref(),
        Some(tokens::hash_text(secret).as_str())
    );

    let mut public_request = request.clone();
    public_request["client_type"] = json!("public");
    public_request["redirect_uris"] = json!(["http://127.0.0.1/callback"]);
    let metadata = ["website_url", "privacy_policy_url", "contact_email"];
    for field in metadata {
        public_request.as_object_mut().unwrap().remove(field);
    }
    let response = f
        .manage(POST, "/oauth/apps", &f.cookie, Some(&public_request))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let public: Value = response.json().await.unwrap();
    assert_no_app_secret(&public);
    for field in metadata {
        assert_eq!(public.get(field), Some(&Value::Null));
    }
    let public_id = public["id"].as_str().unwrap();
    let updated_public = ok(f
        .manage(
            PATCH,
            &format!("/oauth/apps/{public_id}"),
            &f.cookie,
            Some(&json!({"name": "Renamed public client"})),
        )
        .await)
    .await;
    for field in metadata {
        assert_eq!(updated_public.get(field), Some(&Value::Null));
    }
    consent_error(
        f.manage(
            POST,
            &format!("/oauth/apps/{public_id}/rotate-secret"),
            &f.cookie,
            None,
        )
        .await,
        StatusCode::BAD_REQUEST,
        "public_client",
    )
    .await;

    let path = format!("/oauth/apps/{id}");
    let rotate = format!("{path}/rotate-secret");
    let stranger = db::users::create(&pool).await.unwrap().id;
    let stranger_cookie = session_cookie(&pool, &f.key, stranger).await;
    assert_eq!(
        ok(f.manage(GET, "/oauth/apps", &stranger_cookie, None).await).await,
        json!([])
    );
    for (method, path, body) in [
        (GET, path.as_str(), None),
        (PATCH, path.as_str(), Some(json!({"name": "Not mine"}))),
        (POST, rotate.as_str(), None),
        (DELETE, path.as_str(), None),
    ] {
        consent_error(
            f.manage(method, path, &stranger_cookie, body.as_ref())
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        )
        .await;
    }

    assert_no_app_secret(&ok(f.manage(GET, &path, &f.cookie, None).await).await);
    let apps = ok(f.manage(GET, "/oauth/apps", &f.cookie, None).await).await;
    assert_eq!(apps.as_array().unwrap().len(), 3);
    for app in apps.as_array().unwrap() {
        assert_no_app_secret(app);
    }
    consent_error(
        f.manage(
            PATCH,
            &path,
            &f.cookie,
            Some(&json!({"redirect_uris": ["https://example.test/cb#fragment"]})),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invalid_redirect_uri",
    )
    .await;
    let update = json!({
        "name": "Renamed Companion",
        "description": "Connects an external application",
        "redirect_uris": ["https://elsewhere.example.test/callback"],
    });
    let updated = ok(f.manage(PATCH, &path, &f.cookie, Some(&update)).await).await;
    assert_eq!(updated["name"], update["name"]);
    assert_eq!(updated["description"], update["description"]);
    assert_eq!(updated["redirect_uris"], update["redirect_uris"]);
    assert_eq!(updated["website_url"], request["website_url"]);
    assert_eq!(
        updated["developer_terms_accepted_at"],
        created["developer_terms_accepted_at"]
    );
    assert_no_app_secret(&updated);
    for field in metadata {
        assert_eq!(updated[field], request[field]);
    }
    let cleared = ok(f
        .manage(
            PATCH,
            &path,
            &f.cookie,
            Some(&json!({"website_url": null, "privacy_policy_url": null, "contact_email": null})),
        )
        .await)
    .await;
    for field in metadata {
        assert_eq!(cleared.get(field), Some(&Value::Null));
    }

    let response = f.manage(POST, &rotate, &f.cookie, None).await;
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let rotated = ok(response).await;
    let latest = rotated["client_secret"].as_str().unwrap();
    assert_ne!(latest, secret);
    assert!(rotated.get("client_secret_hash").is_none());
    let saved = oauth::get_app_by_id(&pool, id).await.unwrap().unwrap();
    assert_eq!(
        saved.client_secret_hash.as_deref(),
        Some(tokens::hash_text(latest).as_str())
    );
    assert_no_app_secret(&ok(f.manage(GET, &path, &f.cookie, None).await).await);
    assert_eq!(
        f.manage(DELETE, &path, &f.cookie, None).await.status(),
        StatusCode::NO_CONTENT
    );
    consent_error(
        f.manage(GET, &path, &f.cookie, None).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn overlapping_app_patches_preserve_disjoint_fields(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let path = format!("/oauth/apps/{}", f.app.id);
    let left = json!({"name": "Renamed app", "contact_email": "josé+oauth@bücher.de"});
    let right =
        json!({"description": "Changed independently", "website_url": "https://example.com"});
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM oauth_apps WHERE id = $1 FOR UPDATE")
        .bind(f.app.id)
        .fetch_one(&mut *lock)
        .await
        .unwrap();
    let release = async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database()
                     AND wait_event_type = 'Lock' AND query LIKE '%UPDATE oauth_apps%'",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                if waiting == 2 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both PATCH requests should wait on the row lock");
        lock.commit().await.unwrap();
    };
    let (left, right, ()) = tokio::join!(
        f.manage(PATCH, &path, &f.cookie, Some(&left)),
        f.manage(PATCH, &path, &f.cookie, Some(&right)),
        release,
    );
    ok(left).await;
    ok(right).await;
    let final_app = ok(f.manage(GET, &path, &f.cookie, None).await).await;
    assert_eq!(final_app["name"], "Renamed app");
    assert_eq!(final_app["description"], "Changed independently");
    assert_eq!(final_app["contact_email"], "josé+oauth@bücher.de");
    assert_eq!(final_app["website_url"], "https://example.com");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn grant_history_hides_renamed_workspaces_after_membership_ends(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let member = db::users::create(&pool).await.unwrap().id;
    workspaces::add_member(&pool, f.workspace, member, WorkspaceRoleEnum::Operator)
        .await
        .unwrap();
    let cookie = session_cookie(&pool, &f.key, member).await;
    let request = f.approve_request("switchers:read", &["switchers:read"]);
    ok(f.consent_post("approve", &request, &cookie).await).await;
    let path = "/oauth/grants?include_revoked=true";
    let grants = ok(f.manage(GET, path, &cookie, None).await).await;
    let id = grants[0]["id"].as_str().unwrap();
    assert_ne!(grants[0]["workspace_name"], "Former workspace");
    assert_eq!(
        f.manage(DELETE, &format!("/oauth/grants/{id}"), &cookie, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    workspaces::remove_member(&pool, f.workspace, member)
        .await
        .unwrap();
    sqlx::query("UPDATE workspaces SET name = 'Renamed workspace' WHERE id = $1")
        .bind(f.workspace)
        .execute(&pool)
        .await
        .unwrap();
    let history = ok(f.manage(GET, path, &cookie, None).await).await;
    assert_eq!(history[0]["id"], id);
    assert_eq!(history[0]["workspace_name"], "Former workspace");
    assert_eq!(history[0]["revoked_reason"], "user_revoked");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn manages_own_and_workspace_grants_with_revoked_history(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let list = "/oauth/grants";
    let workspace_base = format!("/workspaces/{}/oauth", f.workspace);
    let grants_path = format!("{workspace_base}/grants");
    let settings_path = format!("{workspace_base}/settings");
    assert_eq!(
        ok(f.manage(GET, list, &f.cookie, None).await).await,
        json!([])
    );
    let empty = ok(f.manage(GET, &grants_path, &f.cookie, None).await).await;
    assert_eq!(empty, json!({"apps_admins_only": false, "grants": []}));

    let consent_code = f.approve().await;
    let issued = ok(f.exchange(&consent_code, REDIRECT, VERIFIER).await).await;
    let own = ok(f.manage(GET, list, &f.cookie, None).await).await;
    let id = own[0]["id"].as_str().unwrap();
    let own_path = format!("{list}/{id}");
    assert_eq!(own[0]["workspace_id"], json!(f.workspace));
    assert_eq!(own[0]["switcher_ids"], json!([f.switcher]));
    let bearer = f
        .client
        .get(format!("{}{grants_path}", f.url))
        .header(header::COOKIE, &f.cookie)
        .bearer_auth(issued["access_token"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(bearer.status(), StatusCode::UNAUTHORIZED);

    let operator = db::users::create(&pool).await.unwrap().id;
    workspaces::add_member(&pool, f.workspace, operator, WorkspaceRoleEnum::Operator)
        .await
        .unwrap();
    let operator_cookie = session_cookie(&pool, &f.key, operator).await;
    assert_eq!(
        ok(f.manage(GET, list, &operator_cookie, None).await).await,
        json!([])
    );
    consent_error(
        f.manage(DELETE, &own_path, &operator_cookie, None).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    let settings = json!({"apps_admins_only": true});
    let workspace_revoke = format!("{grants_path}/{id}");
    for (method, path, body) in [
        (GET, grants_path.as_str(), None),
        (DELETE, workspace_revoke.as_str(), None),
        (PATCH, settings_path.as_str(), Some(&settings)),
    ] {
        assert_eq!(
            f.manage(method, path, &operator_cookie, body)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
    }

    assert_eq!(
        f.manage(DELETE, &own_path, &f.cookie, None).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        ok(f.manage(GET, list, &f.cookie, None).await).await,
        json!([])
    );
    let history = ok(f
        .manage(GET, "/oauth/grants?include_revoked=true", &f.cookie, None)
        .await)
    .await;
    assert_eq!(history[0]["revoked_reason"], "user_revoked");
    assert!(history[0]["revoked_at"].is_string());
    oauth_error(
        f.validate(&issued["access_token"]).await,
        StatusCode::UNAUTHORIZED,
        "invalid_token",
    )
    .await;

    f.approve().await;
    let admin = db::users::create(&pool).await.unwrap().id;
    workspaces::add_member(&pool, f.workspace, admin, WorkspaceRoleEnum::Admin)
        .await
        .unwrap();
    let admin_cookie = session_cookie(&pool, &f.key, admin).await;
    let listed = ok(f.manage(GET, &grants_path, &admin_cookie, None).await).await;
    let active = &listed["grants"][0];
    assert!(active["revoked_at"].is_null());
    assert_eq!(listed["grants"][1]["revoked_reason"], "user_revoked");
    let active_id = active["id"].as_str().unwrap();
    let other = workspaces::create(&pool, f.owner, "Other", "other")
        .await
        .unwrap();
    let other_path = format!("/workspaces/{}/oauth/grants/{active_id}", other.id);
    consent_error(
        f.manage(DELETE, &other_path, &f.cookie, None).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    let revoke = format!("{grants_path}/{active_id}");
    assert_eq!(
        f.manage(DELETE, &revoke, &admin_cookie, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let toggled = ok(f
        .manage(PATCH, &settings_path, &admin_cookie, Some(&settings))
        .await)
    .await;
    assert_eq!(toggled, settings);
    let listed = ok(f.manage(GET, &grants_path, &admin_cookie, None).await).await;
    assert_eq!(listed["apps_admins_only"], true);
    assert_eq!(
        listed["grants"][0]["revoked_reason"],
        "workspace_admin_revoked"
    );

    let org = organizations::create(
        &pool,
        "Team",
        "team",
        organizations::Limits {
            max_switchers: 3,
            max_stream_servers: 1,
            max_workspace_members: 3,
            history_days: 7,
        },
        f.owner,
    )
    .await
    .unwrap();
    organizations::add_member(&pool, org.id, operator, OrganizationRole::Member)
        .await
        .unwrap();
    let client = organizations::create_client(&pool, org.id, f.owner, "Client", "client", None)
        .await
        .unwrap();
    let org_settings = format!("/workspaces/{}/oauth/settings", client.id);
    assert_eq!(
        ok(
            f.manage(PATCH, &org_settings, &operator_cookie, Some(&settings))
                .await
        )
        .await,
        settings
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_staff_can_list_disable_and_enable_apps(pool: PgPool) {
    let f = Fixture::new(&pool).await;
    let list = "/admin/oauth/apps";
    let disable = format!("{list}/{}/disable", f.app.id);
    let enable = format!("{list}/{}/enable", f.app.id);
    let reason = json!({"reason": "policy review"});
    for (method, path, body) in [
        (GET, list, None),
        (POST, &disable, Some(&reason)),
        (POST, &enable, None),
    ] {
        assert_eq!(
            f.manage(method, path, &f.cookie, body).await.status(),
            StatusCode::FORBIDDEN
        );
    }

    let staff = db::users::create(&pool).await.unwrap().id;
    sqlx::query("UPDATE users SET staff = true WHERE id = $1")
        .bind(staff)
        .execute(&pool)
        .await
        .unwrap();
    let cookie = session_cookie(&pool, &f.key, staff).await;
    let workspace_grants = format!("/workspaces/{}/oauth/grants", f.workspace);
    db::support::grant(
        &pool,
        f.workspace,
        db::support::SupportLevel::Control,
        f.owner,
        Utc::now() + chrono::TimeDelta::hours(1),
    )
    .await
    .unwrap();
    assert_eq!(
        f.manage(GET, &workspace_grants, &cookie, None)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let secret = tokens::oauth_client_secret();
    let confidential = create_app(
        &pool,
        f.owner,
        ClientType::Confidential,
        Some(&secret),
        "https://example.test/callback",
    )
    .await;
    let apps = ok(f.manage(GET, list, &cookie, None).await).await;
    assert_eq!(apps.as_array().unwrap().len(), 2);
    assert!(
        apps.as_array()
            .unwrap()
            .iter()
            .any(|app| app["id"] == json!(confidential.id))
    );
    for app in apps.as_array().unwrap() {
        assert_no_app_secret(app);
    }
    consent_error(
        f.manage(POST, &disable, &cookie, Some(&json!({"reason": "  "})))
            .await,
        StatusCode::BAD_REQUEST,
        "invalid_reason",
    )
    .await;
    let code = f.approve().await;
    let token = ok(f.exchange(&code, REDIRECT, VERIFIER).await).await;
    assert_eq!(
        f.manage(POST, &disable, &cookie, Some(&reason))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let apps = ok(f.manage(GET, list, &cookie, None).await).await;
    let disabled = apps
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["id"] == json!(f.app.id))
        .unwrap();
    assert_eq!(disabled["disabled_reason"], reason["reason"]);
    assert!(disabled["disabled_at"].is_string());
    oauth_error(
        f.validate(&token["access_token"]).await,
        StatusCode::UNAUTHORIZED,
        "invalid_token",
    )
    .await;
    assert_eq!(
        f.manage(POST, &enable, &cookie, None).await.status(),
        StatusCode::NO_CONTENT
    );
    ok(f.validate(&token["access_token"]).await).await;
    let apps = ok(f.manage(GET, list, &cookie, None).await).await;
    let enabled = apps
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["id"] == json!(f.app.id))
        .unwrap();
    assert!(enabled["disabled_at"].is_null());
    assert!(enabled["disabled_reason"].is_null());
}
