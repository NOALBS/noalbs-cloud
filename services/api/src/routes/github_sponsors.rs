//! Paying for a plan with GitHub Sponsors. The workspace's owner connects their
//! GitHub account from the Plan page; GitHub is asked who sponsors us when its
//! webhook says something changed, right after connecting, when the owner asks for
//! it, and every few minutes.
//!
//! The webhook alone isn't enough: GitHub doesn't redeliver one that failed, and it
//! says nothing about who already sponsored us.

use std::time::Duration;

use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect},
    routing::{get, post},
};
use axum_extra::extract::cookie::PrivateCookieJar;
use common::shutdown::ShutdownHandler;
use db::{github_sponsors::Connected, workspaces::WorkspacePermission};
use serde::{Deserialize, Serialize};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::ApiState,
    github, oauth,
    permissions::{BillingManage, CurrentUser, WorkspaceAuthorized},
    routes::{
        ApiError, ApiResult, ErrorBody,
        auth::{OAuthCallbackQuery, expired_cookie, state_cookie, with_query},
        billing::{fresh_plan, plan_page},
        plans::WorkspacePlanDto,
    },
};

const STATE_COOKIE_NAME: &str = "github_oauth_state";

/// How often GitHub is asked who sponsors us.
const SYNC_EVERY: Duration = Duration::from_secs(10 * 60);

pub fn router() -> OpenApiRouter<ApiState> {
    OpenApiRouter::new()
        .routes(routes!(refresh))
        .routes(routes!(disconnect))
        // Browser redirects and GitHub's webhook; not part of the JSON API.
        .route(
            "/workspaces/{workspace_id}/billing/github/connect",
            get(connect),
        )
        .route("/billing/github/callback", get(callback))
        .route("/billing/github/webhook", post(webhook))
}

fn enabled(state: &ApiState) -> ApiResult<&github::Client> {
    state.github_sponsors.as_deref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "github_sponsors_disabled",
            "GitHub Sponsors isn't set up on this server.",
        )
    })
}

fn github_error(error: &github::Error) -> ApiError {
    tracing::warn!(%error, "GitHub request failed");
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "github_error",
        "Couldn't reach GitHub. Try again in a moment.",
    )
}

fn callback_url(state: &ApiState) -> String {
    format!("{}/billing/github/callback", state.oauth.base_url())
}

/// What was asked for, kept in a cookie until GitHub sends the browser back.
#[derive(Serialize, Deserialize)]
struct ConnectState {
    state: String,
    code_verifier: String,
    workspace_id: Uuid,
}

async fn connect(
    State(state): State<ApiState>,
    authorized: WorkspaceAuthorized<BillingManage>,
    cookies: PrivateCookieJar,
) -> ApiResult<impl IntoResponse> {
    let github = enabled(&state)?;
    let pkce = oauth::generate_pkce();
    let connect = ConnectState {
        state: Uuid::new_v4().to_string(),
        code_verifier: pkce.verifier,
        workspace_id: authorized.into_access().workspace_id,
    };
    let url = github.authorize_url(&callback_url(&state), &connect.state, &pkce.challenge);
    let value = serde_json::to_string(&connect).map_err(|error| {
        tracing::error!(%error, "Could not serialize the GitHub connect state");
        ApiError::internal()
    })?;
    Ok((
        cookies.add(state_cookie(STATE_COOKIE_NAME, value)),
        Redirect::temporary(&url),
    ))
}

/// Back from GitHub: to the Plan page, with `github` saying how it went.
async fn callback(
    State(state): State<ApiState>,
    user: CurrentUser,
    Query(query): Query<OAuthCallbackQuery>,
    cookies: PrivateCookieJar,
) -> ApiResult<impl IntoResponse> {
    let saved = cookies
        .get(STATE_COOKIE_NAME)
        .and_then(|cookie| serde_json::from_str::<ConnectState>(cookie.value()).ok())
        .filter(|saved| query.state.as_deref() == Some(&saved.state))
        .ok_or_else(|| ApiError::bad_request("oauth_state", "Invalid OAuth state"))?;
    let cookies = cookies.remove(expired_cookie(STATE_COOKIE_NAME));

    // The page to return to; and they may have lost the workspace meanwhile.
    let workspace = db::workspaces::get_by_id(&state.db, saved.workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Workspace not found"))?;
    let access = db::workspaces::member_access(
        &state.db,
        workspace.id,
        user.id(),
        WorkspacePermission::BILLING_MANAGE,
    )
    .await?;
    if !access.allowed || workspace.organization_id.is_some() {
        return Err(ApiError::forbidden(
            "forbidden",
            "Only the workspace's owner can pay for it",
        ));
    }

    let outcome = match (&query.error, &query.code) {
        (None, Some(code)) => complete(&state, user.id(), &saved, code).await,
        _ => Err(ApiError::bad_request(
            "oauth_denied",
            "OAuth authorization was denied",
        )),
    };
    let outcome = match &outcome {
        Ok(()) => "connected",
        Err(error) => error.code(),
    };
    let page = plan_page(&state, &workspace.url_slug);
    Ok((
        cookies,
        Redirect::temporary(&with_query(&page, "github", outcome)),
    ))
}

async fn complete(
    state: &ApiState,
    user_id: Uuid,
    saved: &ConnectState,
    code: &str,
) -> ApiResult<()> {
    let github = enabled(state)?;
    state.limits.outbound(user_id).await?;
    let account = github
        .account(code, &callback_url(state), &saved.code_verifier)
        .await
        .map_err(|error| github_error(&error))?;
    let connected = db::github_sponsors::connect(
        &state.db,
        user_id,
        account.id,
        &account.login,
        saved.workspace_id,
    )
    .await?;
    match connected {
        Connected::Done(changes) => announce(state, changes).await,
        Connected::Taken => {
            return Err(ApiError::conflict(
                "github_account_taken",
                "Someone else on NOALBS Cloud connected this GitHub account.",
            ));
        }
    }
    // Connected all the same when this fails: the next round reads it.
    if let Err(error) = sync(state).await {
        tracing::warn!(
            error = error.code(),
            "Couldn't read sponsorships after connecting"
        );
    }
    Ok(())
}

/// Look for the sponsorship at GitHub now instead of waiting for the next round.
#[utoipa::path(post, path = "/workspaces/{workspace_id}/billing/github/refresh", tag = "billing",
    params(("workspace_id" = Uuid, Path)),
    responses(
        (status = OK, body = WorkspacePlanDto),
        (status = TOO_MANY_REQUESTS, body = ErrorBody),
        (status = BAD_GATEWAY, body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, body = ErrorBody),
    ))]
async fn refresh(
    State(state): State<ApiState>,
    authorized: WorkspaceAuthorized<BillingManage>,
) -> ApiResult<Json<WorkspacePlanDto>> {
    let access = authorized.into_access();
    state.limits.outbound(access.user.id()).await?;
    sync(&state).await?;
    fresh_plan(&state, access.workspace_id).await
}

/// Forget your GitHub account. A plan its sponsorship paid for ends now; the
/// sponsorship itself goes on until you cancel it at GitHub.
#[utoipa::path(delete, path = "/workspaces/{workspace_id}/billing/github", tag = "billing",
    params(("workspace_id" = Uuid, Path)),
    responses((status = OK, body = WorkspacePlanDto), (status = FORBIDDEN, body = ErrorBody)))]
async fn disconnect(
    State(state): State<ApiState>,
    authorized: WorkspaceAuthorized<BillingManage>,
    Path(workspace_id): Path<Uuid>,
) -> ApiResult<Json<WorkspacePlanDto>> {
    let user_id = authorized.into_access().user.id();
    let changes = db::github_sponsors::disconnect(&state.db, user_id).await?;
    announce(&state, changes).await;
    fresh_plan(&state, workspace_id).await
}

/// GitHub's webhook. A `sponsorship` event only triggers a fresh read of who
/// sponsors us, so event order and repeats don't matter, and it's done after
/// answering: GitHub waits 10 seconds at most and doesn't retry.
async fn webhook(State(state): State<ApiState>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let Some(github) = state.github_sponsors.as_deref() else {
        return StatusCode::NOT_FOUND;
    };
    let Some(secret) = github.webhook_secret() else {
        return StatusCode::NOT_FOUND;
    };
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    };
    if !github::verify_webhook(header("x-hub-signature-256"), &body, secret) {
        tracing::warn!("Rejected a GitHub webhook: the signature doesn't match");
        return StatusCode::BAD_REQUEST;
    }
    // Others, like the `ping` when it's created, need nothing.
    if header("x-github-event") == "sponsorship" {
        github.changed.notify_one();
    }
    StatusCode::OK
}

/// Reads who sponsors us and updates the plans that pays for.
async fn sync(state: &ApiState) -> ApiResult<()> {
    let sponsorships = enabled(state)?
        .sponsorships()
        .await
        .map_err(|error| github_error(&error))?;
    if !sponsorships.complete {
        tracing::warn!(
            "GitHub didn't name every sponsor, so no plans end; does the token have the read:user scope?"
        );
    }
    let changes =
        db::github_sponsors::apply(&state.db, &sponsorships.monthly, sponsorships.complete).await?;
    announce(state, changes).await;
    Ok(())
}

/// Logs changed plans and tells obs-link, as switchers may pause or resume.
pub async fn announce(state: &ApiState, changes: db::github_sponsors::Changes) {
    for (workspace_id, change) in changes {
        tracing::info!(%workspace_id, before = %change.before, after = %change.after, "Plan changed with a GitHub sponsorship");
        state.notify_workspace(workspace_id).await;
    }
}

/// Reads the sponsorships every [`SYNC_EVERY`] on one instance, and on the instance
/// a webhook reached.
pub fn spawn_sync(state: ApiState, shutdown: ShutdownHandler) {
    let Some(github) = state.github_sponsors.clone() else {
        return;
    };
    if github.webhook_secret().is_some() {
        let state = state.clone();
        let mut shutdown = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.changed() => return,
                    () = github.changed.notified() => sync_or_log(&state).await,
                }
            }
        });
    }
    state
        .leadership
        .clone()
        .spawn_job(SYNC_EVERY, shutdown, move || {
            let state = state.clone();
            async move { sync_or_log(&state).await }
        });
}

async fn sync_or_log(state: &ApiState) {
    if let Err(error) = sync(state).await {
        tracing::warn!(error = error.code(), "Couldn't sync GitHub sponsorships");
    }
}
