use chrono::{Duration, Utc};
use db::{
    oauth::{
        self, ClientType, NewAuthorizationCode, NewOAuthApp, OAuthScope, RefreshOutcome,
        UpdateOAuthApp,
    },
    switchers, users, workspaces,
};
use sqlx::PgPool;
use uuid::Uuid;

struct Fixture {
    owner: Uuid,
    workspace: Uuid,
    switcher_a: Uuid,
    switcher_b: Uuid,
}

async fn fixture(pool: &PgPool) -> Fixture {
    let owner = users::create(pool).await.unwrap().id;
    let workspace = workspaces::create(pool, owner, "Studio", "studio")
        .await
        .unwrap()
        .id;
    let switcher_a = switchers::create(pool, workspace, "Main", b"hash-a")
        .await
        .unwrap()
        .id;
    let switcher_b = switchers::create(pool, workspace, "Backup", b"hash-b")
        .await
        .unwrap()
        .id;
    Fixture {
        owner,
        workspace,
        switcher_a,
        switcher_b,
    }
}

async fn create_app(pool: &PgPool, owner: Uuid, client_id: &str, client_type: ClientType) -> Uuid {
    let redirects = vec!["https://app.example/callback".to_owned()];
    let secret = matches!(client_type, ClientType::Confidential).then_some("secret-hash-1");
    oauth::create_app(
        pool,
        &NewOAuthApp {
            owner_user_id: owner,
            client_id,
            client_type,
            client_secret_hash: secret,
            name: "Stream Remote",
            description: "Control switchers from a hardware pad",
            website_url: Some("https://app.example"),
            privacy_policy_url: Some("https://app.example/privacy"),
            contact_email: Some("dev@app.example"),
            redirect_uris: &redirects,
            developer_terms_accepted_at: Utc::now(),
        },
    )
    .await
    .unwrap()
    .id
}

#[test]
fn scopes_round_trip() {
    for &scope in OAuthScope::ALL {
        assert_eq!(OAuthScope::parse(scope.as_str()), Some(scope));
        assert_eq!(scope.to_string().parse::<OAuthScope>(), Ok(scope));
    }
    assert_eq!(OAuthScope::parse("unknown:scope"), None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn app_lifecycle_update_secret_rotation_and_disable(pool: PgPool) {
    let f = fixture(&pool).await;
    let other = users::create(&pool).await.unwrap().id;
    let app_id = create_app(&pool, f.owner, "noalbs_app_conf", ClientType::Confidential).await;
    let pub_id = create_app(&pool, f.owner, "noalbs_app_pub", ClientType::Public).await;

    assert_eq!(
        oauth::get_app_by_client_id(&pool, "noalbs_app_conf")
            .await
            .unwrap()
            .unwrap()
            .id,
        app_id
    );
    assert_eq!(
        oauth::list_apps_for_owner(&pool, f.owner)
            .await
            .unwrap()
            .len(),
        2
    );

    // Non-owner cannot update or rotate secret.
    let updated_redirects = vec!["https://app.example/cb2".to_owned()];
    let update = UpdateOAuthApp {
        name: Some("Renamed"),
        description: Some("Updated"),
        website_url: Some(None),
        privacy_policy_url: Some(None),
        contact_email: Some(None),
        redirect_uris: Some(&updated_redirects),
    };
    assert!(
        oauth::update_app(&pool, app_id, other, &update)
            .await
            .unwrap()
            .is_none()
    );
    let updated = oauth::update_app(&pool, app_id, f.owner, &update)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.name, "Renamed");
    assert_eq!(updated.website_url, None);
    assert_eq!(updated.privacy_policy_url, None);
    assert_eq!(updated.contact_email, None);
    assert_eq!(updated.redirect_uris, updated_redirects);

    // Optional metadata fields may also be omitted at creation time,
    // while empty strings are still rejected by the length checks.
    let minimal = oauth::create_app(
        &pool,
        &NewOAuthApp {
            owner_user_id: f.owner,
            client_id: "noalbs_app_minimal",
            client_type: ClientType::Public,
            client_secret_hash: None,
            name: "Minimal CLI",
            description: "",
            website_url: None,
            privacy_policy_url: None,
            contact_email: None,
            redirect_uris: &updated_redirects,
            developer_terms_accepted_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    assert_eq!(minimal.website_url, None);
    assert_eq!(minimal.privacy_policy_url, None);
    assert_eq!(minimal.contact_email, None);

    let empty_url_err = oauth::create_app(
        &pool,
        &NewOAuthApp {
            owner_user_id: f.owner,
            client_id: "noalbs_app_empty_url",
            client_type: ClientType::Public,
            client_secret_hash: None,
            name: "Bad App",
            description: "",
            website_url: Some(""),
            privacy_policy_url: None,
            contact_email: None,
            redirect_uris: &updated_redirects,
            developer_terms_accepted_at: Utc::now(),
        },
    )
    .await;
    assert!(empty_url_err.is_err());

    // Confidential apps rotate secrets; public apps cannot.
    assert!(
        oauth::rotate_app_secret(&pool, app_id, f.owner, "secret-hash-2")
            .await
            .unwrap()
    );
    assert!(
        !oauth::rotate_app_secret(&pool, pub_id, f.owner, "secret-hash-2")
            .await
            .unwrap()
    );
    assert_eq!(
        oauth::get_app_by_id(&pool, app_id)
            .await
            .unwrap()
            .unwrap()
            .client_secret_hash
            .as_deref(),
        Some("secret-hash-2")
    );

    // Staff disable & re-enable.
    assert!(
        oauth::set_app_disabled(&pool, app_id, Some("abuse"))
            .await
            .unwrap()
    );
    let disabled = oauth::get_app_by_id(&pool, app_id).await.unwrap().unwrap();
    assert!(disabled.disabled_at.is_some());
    assert_eq!(disabled.disabled_reason.as_deref(), Some("abuse"));

    assert!(oauth::set_app_disabled(&pool, app_id, None).await.unwrap());
    let reenabled = oauth::get_app_by_id(&pool, app_id).await.unwrap().unwrap();
    assert!(reenabled.disabled_at.is_none());
    assert!(reenabled.disabled_reason.is_none());

    // Delete app.
    assert!(!oauth::delete_app(&pool, app_id, other).await.unwrap());
    assert!(oauth::delete_app(&pool, app_id, f.owner).await.unwrap());
    assert!(oauth::get_app_by_id(&pool, app_id).await.unwrap().is_none());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn authorization_code_is_single_use_and_expires(pool: PgPool) {
    let f = fixture(&pool).await;
    let app_id = create_app(&pool, f.owner, "noalbs_app_code", ClientType::Public).await;
    let scopes = vec!["switchers:read".to_owned()];
    let challenge = "a".repeat(43);

    oauth::create_authorization_code(
        &pool,
        &NewAuthorizationCode {
            code_hash: "code-ok",
            app_id,
            user_id: f.owner,
            workspace_id: f.workspace,
            redirect_uri: "https://app.example/callback",
            code_challenge: &challenge,
            scopes: &scopes,
            all_switchers: false,
            switcher_ids: &[f.switcher_a],
            expires_at: Utc::now() + oauth::AUTH_CODE_TTL,
        },
    )
    .await
    .unwrap();

    oauth::create_authorization_code(
        &pool,
        &NewAuthorizationCode {
            code_hash: "code-expired",
            app_id,
            user_id: f.owner,
            workspace_id: f.workspace,
            redirect_uri: "https://app.example/callback",
            code_challenge: &challenge,
            scopes: &scopes,
            all_switchers: true,
            switcher_ids: &[],
            expires_at: Utc::now() - Duration::seconds(1),
        },
    )
    .await
    .unwrap();

    // First consume succeeds; second fails (single-use).
    let consumed = oauth::consume_authorization_code(&pool, "code-ok")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(consumed.switcher_ids, vec![f.switcher_a]);
    assert!(consumed.used_at.is_some());
    assert!(
        oauth::consume_authorization_code(&pool, "code-ok")
            .await
            .unwrap()
            .is_none()
    );

    // Expired code cannot be consumed.
    assert!(
        oauth::consume_authorization_code(&pool, "code-expired")
            .await
            .unwrap()
            .is_none()
    );

    assert_eq!(
        oauth::delete_expired_authorization_codes(&pool)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn grants_replace_previous_active_and_drop_deleted_switchers(pool: PgPool) {
    let f = fixture(&pool).await;
    let other_ws = workspaces::create(&pool, f.owner, "Other", "other")
        .await
        .unwrap()
        .id;
    let foreign_switcher = switchers::create(&pool, other_ws, "Foreign", b"hash-f")
        .await
        .unwrap()
        .id;
    let app_id = create_app(&pool, f.owner, "noalbs_app_grant", ClientType::Public).await;
    let scopes = vec!["switchers:read".to_owned()];

    // Foreign switcher is ignored when attaching switchers to a grant.
    let g1 = oauth::create_or_replace_grant(
        &pool,
        app_id,
        f.owner,
        f.workspace,
        &scopes,
        false,
        &[f.switcher_a, foreign_switcher],
    )
    .await
    .unwrap();
    assert_eq!(
        oauth::grant_switcher_ids(&pool, g1.id).await.unwrap(),
        vec![f.switcher_a]
    );

    oauth::issue_tokens(
        &pool,
        g1.id,
        "at-g1",
        Utc::now() + oauth::ACCESS_TOKEN_TTL,
        "rt-g1",
        Utc::now() + oauth::REFRESH_TOKEN_IDLE_TTL,
    )
    .await
    .unwrap();

    // Replacing revokes g1 and its tokens, while keeping g1 in history.
    let g2 = oauth::create_or_replace_grant(
        &pool,
        app_id,
        f.owner,
        f.workspace,
        &scopes,
        false,
        &[f.switcher_a, f.switcher_b],
    )
    .await
    .unwrap();
    assert_ne!(g1.id, g2.id);
    assert!(
        oauth::lookup_active_access_token(&pool, "at-g1")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        oauth::list_grants_for_user(&pool, f.owner, false)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        oauth::list_grants_for_user(&pool, f.owner, true)
            .await
            .unwrap()
            .len(),
        2
    );

    // Deleting a switcher drops it off the grant.
    switchers::delete(&pool, f.switcher_a).await.unwrap();
    assert_eq!(
        oauth::grant_switcher_ids(&pool, g2.id).await.unwrap(),
        vec![f.switcher_b]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn access_token_lookup_enforces_status_and_updates_last_used(pool: PgPool) {
    let f = fixture(&pool).await;
    let app_id = create_app(&pool, f.owner, "noalbs_app_lookup", ClientType::Public).await;
    let scopes = vec!["switchers:read".to_owned(), "switchers:control".to_owned()];
    let grant = oauth::create_or_replace_grant(
        &pool,
        app_id,
        f.owner,
        f.workspace,
        &scopes,
        false,
        &[f.switcher_a],
    )
    .await
    .unwrap();
    oauth::issue_tokens(
        &pool,
        grant.id,
        "at-live",
        Utc::now() + oauth::ACCESS_TOKEN_TTL,
        "rt-live",
        Utc::now() + oauth::REFRESH_TOKEN_IDLE_TTL,
    )
    .await
    .unwrap();

    // Active lookup succeeds and populates last_used_at.
    let active = oauth::lookup_active_access_token(&pool, "at-live")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(active.grant_id, grant.id);
    assert_eq!(active.workspace_id, f.workspace);
    assert_eq!(active.switcher_ids, vec![f.switcher_a]);
    assert_eq!(active.app_name, "Stream Remote");
    assert!(
        oauth::get_grant(&pool, grant.id)
            .await
            .unwrap()
            .unwrap()
            .last_used_at
            .is_some()
    );

    // Refresh token cannot be used as an access token.
    assert!(
        oauth::lookup_active_access_token(&pool, "rt-live")
            .await
            .unwrap()
            .is_none()
    );

    // Disabling the app blocks token lookup; re-enabling restores it.
    oauth::set_app_disabled(&pool, app_id, Some("review"))
        .await
        .unwrap();
    assert!(
        oauth::lookup_active_access_token(&pool, "at-live")
            .await
            .unwrap()
            .is_none()
    );
    oauth::set_app_disabled(&pool, app_id, None).await.unwrap();
    assert!(
        oauth::lookup_active_access_token(&pool, "at-live")
            .await
            .unwrap()
            .is_some()
    );

    // Disabling the user blocks token lookup.
    users::set_disabled(&pool, f.owner, Some("suspended"))
        .await
        .unwrap();
    assert!(
        oauth::lookup_active_access_token(&pool, "at-live")
            .await
            .unwrap()
            .is_none()
    );
    users::set_disabled(&pool, f.owner, None).await.unwrap();

    // Revoking the grant blocks token lookup.
    assert!(
        oauth::revoke_grant_for_workspace(&pool, grant.id, f.workspace, "admin")
            .await
            .unwrap()
    );
    assert!(
        oauth::lookup_active_access_token(&pool, "at-live")
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn public_refresh_rotates_and_reuse_revokes_grant(pool: PgPool) {
    let f = fixture(&pool).await;
    let app_id = create_app(&pool, f.owner, "noalbs_app_pub_rot", ClientType::Public).await;
    let scopes = vec!["workspace:read".to_owned()];
    let grant =
        oauth::create_or_replace_grant(&pool, app_id, f.owner, f.workspace, &scopes, true, &[])
            .await
            .unwrap();
    oauth::issue_tokens(
        &pool,
        grant.id,
        "at-1",
        Utc::now() + oauth::ACCESS_TOKEN_TTL,
        "rt-1",
        Utc::now() + oauth::REFRESH_TOKEN_IDLE_TTL,
    )
    .await
    .unwrap();

    // Rotate rt-1 -> rt-2.
    let RefreshOutcome::Refreshed {
        access_token,
        refresh_token,
        ..
    } = oauth::refresh_tokens(
        &pool,
        app_id,
        "rt-1",
        "at-2",
        Utc::now() + oauth::ACCESS_TOKEN_TTL,
        Some("rt-2"),
        Utc::now() + oauth::REFRESH_TOKEN_IDLE_TTL,
    )
    .await
    .unwrap()
    else {
        panic!("expected Refreshed");
    };
    assert_eq!(access_token.token_hash, "at-2");
    assert_eq!(refresh_token.unwrap().token_hash, "rt-2");

    // Reusing rt-1 detects replay and revokes the entire grant + rt-2 + at-2.
    let outcome = oauth::refresh_tokens(
        &pool,
        app_id,
        "rt-1",
        "at-3",
        Utc::now() + oauth::ACCESS_TOKEN_TTL,
        Some("rt-3"),
        Utc::now() + oauth::REFRESH_TOKEN_IDLE_TTL,
    )
    .await
    .unwrap();
    assert!(matches!(
        outcome,
        RefreshOutcome::ReusedRevoked { grant_id } if grant_id == grant.id
    ));
    let revoked_grant = oauth::get_grant(&pool, grant.id).await.unwrap().unwrap();
    assert_eq!(
        revoked_grant.revoked_reason.as_deref(),
        Some("refresh_token_reuse")
    );
    assert!(
        oauth::lookup_active_access_token(&pool, "at-2")
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        oauth::refresh_tokens(
            &pool,
            app_id,
            "rt-2",
            "at-4",
            Utc::now() + oauth::ACCESS_TOKEN_TTL,
            Some("rt-4"),
            Utc::now() + oauth::REFRESH_TOKEN_IDLE_TTL,
        )
        .await
        .unwrap(),
        RefreshOutcome::Invalid
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn confidential_refresh_keeps_same_refresh_token(pool: PgPool) {
    let f = fixture(&pool).await;
    let app_id = create_app(
        &pool,
        f.owner,
        "noalbs_app_conf_ref",
        ClientType::Confidential,
    )
    .await;
    let scopes = vec!["workspace:read".to_owned()];
    let grant =
        oauth::create_or_replace_grant(&pool, app_id, f.owner, f.workspace, &scopes, true, &[])
            .await
            .unwrap();
    oauth::issue_tokens(
        &pool,
        grant.id,
        "at-c1",
        Utc::now() + oauth::ACCESS_TOKEN_TTL,
        "rt-c1",
        Utc::now() + Duration::days(10),
    )
    .await
    .unwrap();

    for next_at in ["at-c2", "at-c3"] {
        let RefreshOutcome::Refreshed {
            access_token,
            refresh_token,
            ..
        } = oauth::refresh_tokens(
            &pool,
            app_id,
            "rt-c1",
            next_at,
            Utc::now() + oauth::ACCESS_TOKEN_TTL,
            None,
            Utc::now() + oauth::REFRESH_TOKEN_IDLE_TTL,
        )
        .await
        .unwrap()
        else {
            panic!("expected Refreshed");
        };
        assert_eq!(access_token.token_hash, next_at);
        assert!(refresh_token.is_none());
    }

    // Revoking by hash disables the refresh token.
    assert!(
        oauth::revoke_token_by_hash(&pool, app_id, "rt-c1")
            .await
            .unwrap()
    );
    assert!(matches!(
        oauth::refresh_tokens(
            &pool,
            app_id,
            "rt-c1",
            "at-c4",
            Utc::now() + oauth::ACCESS_TOKEN_TTL,
            None,
            Utc::now() + oauth::REFRESH_TOKEN_IDLE_TTL,
        )
        .await
        .unwrap(),
        RefreshOutcome::Invalid
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn purge_removes_expired_tokens_and_12_month_old_revoked_grants(pool: PgPool) {
    let f = fixture(&pool).await;
    let app_id = create_app(&pool, f.owner, "noalbs_app_purge", ClientType::Public).await;
    let scopes = vec!["workspace:read".to_owned()];

    let old_grant =
        oauth::create_or_replace_grant(&pool, app_id, f.owner, f.workspace, &scopes, true, &[])
            .await
            .unwrap();
    oauth::revoke_grant(&pool, old_grant.id, "user")
        .await
        .unwrap();
    sqlx::query("UPDATE oauth_grants SET revoked_at = now() - interval '13 months' WHERE id = $1")
        .bind(old_grant.id)
        .execute(&pool)
        .await
        .unwrap();

    let recent_grant =
        oauth::create_or_replace_grant(&pool, app_id, f.owner, f.workspace, &scopes, true, &[])
            .await
            .unwrap();
    oauth::revoke_grant(&pool, recent_grant.id, "user")
        .await
        .unwrap();

    let active_grant =
        oauth::create_or_replace_grant(&pool, app_id, f.owner, f.workspace, &scopes, true, &[])
            .await
            .unwrap();
    oauth::issue_tokens(
        &pool,
        active_grant.id,
        "at-expired",
        Utc::now() - Duration::minutes(1),
        "rt-active",
        Utc::now() + oauth::REFRESH_TOKEN_IDLE_TTL,
    )
    .await
    .unwrap();

    assert_eq!(oauth::delete_expired_tokens(&pool).await.unwrap(), 1);
    assert_eq!(oauth::delete_old_revoked_grants(&pool).await.unwrap(), 1);
    assert!(
        oauth::get_grant(&pool, old_grant.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        oauth::get_grant(&pool, recent_grant.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        oauth::get_grant(&pool, active_grant.id)
            .await
            .unwrap()
            .is_some()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn account_deletion_cascades_apps_and_grants(pool: PgPool) {
    let f = fixture(&pool).await;
    let developer = users::create(&pool).await.unwrap().id;
    let app_id = create_app(&pool, developer, "noalbs_app_dev", ClientType::Public).await;
    let scopes = vec!["workspace:read".to_owned()];
    let grant =
        oauth::create_or_replace_grant(&pool, app_id, f.owner, f.workspace, &scopes, true, &[])
            .await
            .unwrap();
    oauth::issue_access_token(
        &pool,
        grant.id,
        "at-cascade",
        Utc::now() + oauth::ACCESS_TOKEN_TTL,
    )
    .await
    .unwrap();

    // Deleting the developer deletes their app, its grants, and its tokens.
    assert!(users::delete(&pool, developer).await.unwrap());
    assert!(oauth::get_app_by_id(&pool, app_id).await.unwrap().is_none());
    assert!(oauth::get_grant(&pool, grant.id).await.unwrap().is_none());

    // Workspace admins_only flag works as expected.
    assert!(
        !workspaces::get_by_id(&pool, f.workspace)
            .await
            .unwrap()
            .unwrap()
            .apps_admins_only
    );
    assert!(
        workspaces::set_apps_admins_only(&pool, f.workspace, true)
            .await
            .unwrap()
    );
    assert!(
        workspaces::get_by_id(&pool, f.workspace)
            .await
            .unwrap()
            .unwrap()
            .apps_admins_only
    );
}
