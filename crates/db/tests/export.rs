//! "Download my data" (GDPR): what the export holds, and guards that fail when
//! the schema grows without deciding whether the new data is exported.

use db::{
    connect_logs, export, switcher_events, switchers, users, workspaces,
    workspaces::WorkspaceRoleEnum,
};
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// Tables `db::export` covers (`account` or streamed `history`).
const EXPORTED: &[&str] = &[
    "chat_bots",
    "chat_channels",
    "chat_ignored_chatters",
    "connect_devices",
    "connect_logs",
    "connect_pairings",
    "feed_shares",
    "feed_sources",
    "feeds",
    "noalbs_chat_command_aliases",
    "noalbs_chat_command_overrides",
    "notices",
    "oauth2_connections",
    "oauth_apps",
    "oauth_authorization_codes",
    "oauth_grant_switchers",
    "oauth_grants",
    "organization_audit",
    "organization_invites",
    "organization_members",
    "organizations",
    "received_feeds",
    "scene_rule_servers",
    "scene_rules",
    "staff_actions",
    "stream_info_grants",
    "stream_info_presets",
    "stream_markers",
    "stream_servers",
    "stream_sources",
    "stream_stats",
    "streams",
    "subscription_holds",
    "subscription_items",
    "subscriptions",
    "support_access_log",
    "support_grants",
    "swapped_sources",
    "switcher_chat_channels",
    "switcher_events",
    "switchers",
    "user_sessions",
    "users",
    "workspace_invites",
    "workspace_members",
    "workspaces",
];

/// Tables without personal data, and why.
const NOT_PERSONAL: &[(&str, &str)] = &[
    ("addons", "the add-on catalogue"),
    ("chat_platform_state", "the chat service's own settings"),
    (
        "chat_subscriptions",
        "the chat service's record of platform subscriptions for linked channels, which are exported",
    ),
    (
        "feed_obs_cleanup",
        "transient retry jobs for removing OBS inputs, derived from shared feeds",
    ),
    (
        "feed_obs_updates",
        "transient retry jobs for updating OBS inputs, derived from feeds",
    ),
    ("noalbs_chat_commands", "the command catalogue"),
    (
        "oauth_tokens",
        "hashed OAuth access and refresh tokens; the grants they belong to are exported",
    ),
    ("organization_role_permissions", "what each role may do"),
    ("organization_roles", "the role catalogue"),
    ("permissions", "the permission catalogue"),
    ("plans", "the plan catalogue"),
    ("prices", "the price list"),
    ("workspace_role_permissions", "what each role may do"),
    ("workspace_roles", "the role catalogue"),
];

/// Every column that refers to a user, each exported.
const USER_REFERENCES: &[&str] = &[
    "chat_bots.connected_by",
    "chat_channels.authorized_by",
    "connect_devices.created_by",
    "connect_pairings.confirmed_by",
    "notices.created_by",
    "oauth2_connections.user_id",
    "oauth_apps.owner_user_id",
    "oauth_authorization_codes.user_id",
    "oauth_grants.user_id",
    "organization_audit.actor_user_id",
    "organization_invites.accepted_by",
    "organization_invites.invited_by",
    "organization_members.user_id",
    "organizations.created_by",
    "received_feeds.accepted_by",
    "staff_actions.staff_user_id",
    "staff_actions.target_user_id",
    "stream_info_grants.authorized_by",
    "support_access_log.staff_user_id",
    "support_grants.granted_by",
    "support_grants.requested_by",
    "switcher_chat_channels.linked_by",
    "workspace_invites.accepted_by",
    "workspace_invites.invited_by",
    "workspace_members.user_id",
    "workspaces.created_by",
];

/// Stored in every secret column of the fixture; must never be exported.
const SECRET: &str = "s3cret-that-must-not-leak";

fn sorted(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut items: Vec<String> = items.into_iter().collect();
    items.sort();
    items
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_table_is_exported_or_not_personal(pool: PgPool) {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE'
           AND table_name NOT LIKE '\\_sqlx%'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let known = sorted(
        EXPORTED
            .iter()
            .chain(NOT_PERSONAL.iter().map(|(table, _)| table))
            .map(|table| (*table).to_owned()),
    );
    assert_eq!(
        sorted(tables),
        known,
        "A table was added or dropped: export it in db::export (and add it to EXPORTED) \
         or add it to NOT_PERSONAL with a reason"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_reference_to_a_user_is_exported(pool: PgPool) {
    let references: Vec<String> = sqlx::query_scalar(
        "SELECT constraints.conrelid::regclass::text || '.' || columns.attname
         FROM pg_constraint AS constraints
         JOIN pg_attribute AS columns
             ON columns.attrelid = constraints.conrelid
            AND columns.attnum = ANY (constraints.conkey)
         WHERE constraints.contype = 'f' AND constraints.confrelid = 'users'::regclass",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        sorted(references),
        sorted(USER_REFERENCES.iter().map(|column| (*column).to_owned())),
        "A column referring to users was added or dropped: export what it records about \
         the user in db::export::account and list it in USER_REFERENCES"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_binary_switcher_column_is_a_secret(pool: PgPool) {
    // Switcher settings are exported whole, so a new encrypted or hashed column
    // would be exported unless it's left out.
    let binary: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = 'switchers' AND data_type = 'bytea'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    for column in binary {
        assert!(
            export::SWITCHER_SECRETS.contains(&column.as_str()),
            "switchers.{column} is binary: add it to db::export::SWITCHER_SECRETS"
        );
    }
}

struct Fixture {
    kate: Uuid,
    sam: Uuid,
    /// Kate's own switcher, in the workspace she owns.
    backpack: Uuid,
    /// In Sam's workspace, where Kate is an admin.
    sams: Uuid,
    /// In an organization-managed workspace, where Kate is an admin.
    client: Uuid,
}

/// Kate: a workspace of her own with a switcher, stream server, chat channel,
/// billing and history; admin in Sam's workspace and in a client workspace of
/// the organization she's on; and records about her elsewhere.
async fn fixture(pool: &PgPool) -> Fixture {
    let kate = users::create(pool).await.unwrap().id;
    let sam = users::create(pool).await.unwrap().id;
    let secret = SECRET.as_bytes();

    let connection: Uuid = sqlx::query_scalar(
        "INSERT INTO oauth2_connections
             (user_id, provider, access_token, refresh_token, provider_id, provider_username, scopes)
         VALUES ($1, 'TWITCH', $2, $2, '1001', 'kate', '{user:read:chat}')
         RETURNING id",
    )
    .bind(kate)
    .bind(SECRET)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO user_sessions (oauth2_connection_id, user_agent, expires_at)
         VALUES ($1, 'Firefox', now() + interval '30 days')",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();

    // Her own workspace.
    let own = workspaces::create(pool, kate, "Kate", "kate")
        .await
        .unwrap();
    let backpack = switchers::create(pool, own.id, "Backpack", secret)
        .await
        .unwrap()
        .id;
    sqlx::query(
        "INSERT INTO connect_devices
             (switcher_id, name, os, app_version, token_hash, created_by)
         VALUES ($1, 'Studio PC', 'linux', '1.2.3', $2, $3)",
    )
    .bind(backpack)
    .bind(SECRET)
    .bind(kate)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO connect_pairings
             (device_code_hash, user_code, name, os, app_version, expires_at,
              switcher_id, confirmed_by)
         VALUES ($1, 'ABCD-EFGH', 'Edit PC', 'windows', '2.0.0',
                 now() + interval '10 minutes', $2, $3)",
    )
    .bind(SECRET)
    .bind(backpack)
    .bind(kate)
    .execute(pool)
    .await
    .unwrap();
    let oauth_app: Uuid = sqlx::query_scalar(
        "INSERT INTO oauth_apps
             (owner_user_id, client_id, client_type, client_secret_hash, name, description,
              website_url, privacy_policy_url, contact_email, redirect_uris,
              developer_terms_accepted_at)
         VALUES ($1, 'noalbs_app_kate', 'confidential', $2, 'Deck Remote', 'Stream deck bridge',
                 'https://deck.example', 'https://deck.example/privacy', 'dev@deck.example',
                 ARRAY['https://deck.example/cb'], now())
         RETURNING id",
    )
    .bind(kate)
    .bind(SECRET)
    .fetch_one(pool)
    .await
    .unwrap();
    let oauth_grant: Uuid = sqlx::query_scalar(
        "INSERT INTO oauth_grants (app_id, user_id, workspace_id, scopes, all_switchers)
         VALUES ($1, $2, $3, ARRAY['switchers:read', 'switchers:control'], false)
         RETURNING id",
    )
    .bind(oauth_app)
    .bind(kate)
    .bind(own.id)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO oauth_grant_switchers (grant_id, switcher_id) VALUES ($1, $2)")
        .bind(oauth_grant)
        .bind(backpack)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO oauth_tokens (grant_id, token_kind, token_hash, expires_at)
         VALUES ($1, 'access', $2, now() + interval '4 hours')",
    )
    .bind(oauth_grant)
    .bind(SECRET)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO oauth_authorization_codes
             (code_hash, app_id, user_id, workspace_id, redirect_uri, code_challenge,
              scopes, all_switchers, switcher_ids, expires_at)
         VALUES ($1, $2, $3, $4, 'https://deck.example/cb', $5,
                 ARRAY['switchers:read'], false, ARRAY[$6], now() + interval '60 seconds')",
    )
    .bind(SECRET)
    .bind(oauth_app)
    .bind(kate)
    .bind(own.id)
    .bind("a".repeat(43))
    .bind(backpack)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE switchers
         SET password = $2, belabox_remote_key = $2, moblin_password = $2, trigger_low = 1234
         WHERE id = $1",
    )
    .bind(backpack)
    .bind(secret)
    .execute(pool)
    .await
    .unwrap();
    let server: Uuid = sqlx::query_scalar(
        "INSERT INTO stream_servers (switcher_id, name, kind, stats_url, details)
         VALUES ($1, 'Home', 'SLS', 'http://sls.example/stats',
                 jsonb_build_object('publisher', 'live/kate',
                                    'encrypted_password', $2::text, 'encrypted_api_key', $2::text))
         RETURNING id",
    )
    .bind(backpack)
    .bind(SECRET)
    .fetch_one(pool)
    .await
    .unwrap();
    let channel: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_channels
             (platform, platform_channel_id, login, display_name, access_token, refresh_token,
              authorized_by)
         VALUES ('KICK', '200', 'kate', 'Kate', $1, $1, $2)
         RETURNING id",
    )
    .bind(secret)
    .bind(kate)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO switcher_chat_channels (switcher_id, chat_channel_id, linked_by)
         VALUES ($1, $2, $3)",
    )
    .bind(backpack)
    .bind(channel)
    .bind(kate)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO stream_info_grants
             (switcher_id, chat_channel_id, platform, access_token, refresh_token, scopes, authorized_by)
         VALUES ($1, $2, 'KICK', $3, $3, ARRAY['channel:write'], $4)",
    )
    .bind(backpack)
    .bind(channel)
    .bind(secret)
    .bind(kate)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO stream_info_presets (switcher_id, name, fields)
         VALUES ($1, 'Gaming', '{\"fields\": {\"title\": \"Game night\"}}')",
    )
    .bind(backpack)
    .execute(pool)
    .await
    .unwrap();
    for sql in [
        "INSERT INTO chat_ignored_chatters (switcher_id, platform, platform_user_id, platform_username)
         VALUES ($1, 'KICK', '77', 'bob')",
        "INSERT INTO noalbs_chat_command_overrides (switcher_id, command, enabled)
         VALUES ($1, 'fix', false)",
    ] {
        sqlx::query(sql)
            .bind(backpack)
            .execute(pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO workspace_invites (workspace_id, role, invited_by, token_hash, expires_at)
         VALUES ($1, 'operator', $2, $3, now() + interval '1 day')",
    )
    .bind(own.id)
    .bind(kate)
    .bind(secret)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO support_grants (workspace_id, level, granted_by, expires_at)
         VALUES ($1, 'view', $2, now() + interval '1 day')",
    )
    .bind(own.id)
    .bind(kate)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE workspaces SET stripe_customer_id = 'cus_1' WHERE id = $1")
        .bind(own.id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "WITH subscription AS (
             INSERT INTO subscriptions (workspace_id, stripe_subscription_id, billing_interval, status)
             VALUES ($1, 'sub_1', 'month', 'active')
             RETURNING id
         )
         INSERT INTO subscription_items (subscription_id, stripe_item_id, stripe_price_id, kind, code, quantity)
         SELECT id, 'si_1', 'price_1', 'plan', 'pro', 1 FROM subscription",
    )
    .bind(own.id)
    .execute(pool)
    .await
    .unwrap();
    add_stream(pool, backpack, server).await;

    // Sam's workspace, where Kate is an admin: listed, but its switchers are Sam's.
    let crew = workspaces::create(pool, sam, "Crew", "crew").await.unwrap();
    workspaces::add_member(pool, crew.id, kate, WorkspaceRoleEnum::Admin)
        .await
        .unwrap();
    let sams = switchers::create(pool, crew.id, "Sam's", b"sams")
        .await
        .unwrap()
        .id;
    let sams_server: Uuid = sqlx::query_scalar(
        "INSERT INTO stream_servers (switcher_id, name, kind, stats_url)
         VALUES ($1, 'Sam', 'SLS', 'http://sam.example/stats') RETURNING id",
    )
    .bind(sams)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO feeds (workspace_id, name, protocol, playback_url, encrypted_passphrase)
         VALUES ($1, 'Backpack feed', 'srt', 'srt://play.example:9002', $3),
                ((SELECT workspace_id FROM switchers WHERE id = $2),
                 'Crew feed', 'srt', 'srt://crew.example:9002', NULL)",
    )
    .bind(own.id)
    .bind(sams)
    .bind(SECRET)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO feed_shares (feed_id, code_hash, label)
         SELECT id, $2, 'Guest share' FROM feeds WHERE workspace_id = $1",
    )
    .bind(own.id)
    .bind(SECRET.as_bytes())
    .execute(pool)
    .await
    .unwrap();
    // Its feed plays in one of Kate's OBS sources.
    sqlx::query(
        "WITH source AS (
             INSERT INTO swapped_sources (switcher_id, input_uuid, input_name, original, written)
             SELECT sw.id, gen_random_uuid(), 'Kate cam', $2, $2 FROM switchers sw
             WHERE sw.workspace_id = $1 ORDER BY sw.created_at LIMIT 1 RETURNING id, switcher_id
         )
         INSERT INTO feed_sources (stream_server_id, feed_id, source_id)
         SELECT (SELECT id FROM stream_servers WHERE switcher_id = source.switcher_id LIMIT 1),
                (SELECT id FROM feeds WHERE workspace_id = $1), source.id FROM source",
    )
    .bind(own.id)
    .bind(SECRET)
    .execute(pool)
    .await
    .unwrap();
    add_stream(pool, sams, sams_server).await;

    // An organization Kate is on, which manages a client workspace for her.
    let organization: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations
             (name, url_slug, max_switchers, max_stream_servers, max_workspace_members, history_days)
         VALUES ('Nomad', 'nomad', 10, 5, 5, 30) RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'admin')",
    )
    .bind(organization)
    .bind(kate)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO organization_audit (organization_id, actor_user_id, actor_name, actor_kind, action, subject)
         VALUES ($1, $2, 'kate', 'team', 'client_created', 'Client')",
    )
    .bind(organization)
    .bind(kate)
    .execute(pool)
    .await
    .unwrap();
    let client: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (name, url_slug, organization_id) VALUES ('Client', 'client', $1)
         RETURNING id",
    )
    .bind(organization)
    .fetch_one(pool)
    .await
    .unwrap();
    workspaces::add_member(pool, client, kate, WorkspaceRoleEnum::Admin)
        .await
        .unwrap();
    let client_switcher = switchers::create(pool, client, "Van", b"van")
        .await
        .unwrap()
        .id;
    sqlx::query("UPDATE switchers SET connect_logs = 'owners' WHERE id = $1")
        .bind(client_switcher)
        .execute(pool)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO staff_actions (staff_name, action, target_user_id, reason)
         VALUES ('mod', 'sign_out_user', $1, 'compromised')",
    )
    .bind(kate)
    .execute(pool)
    .await
    .unwrap();

    Fixture {
        kate,
        sam,
        backpack,
        sams,
        client: client_switcher,
    }
}

/// A stream on `switcher` with a source, a stats bucket, a marker and an event.
async fn add_stream(pool: &PgPool, switcher: Uuid, server: Uuid) {
    let stream: Uuid = sqlx::query_scalar(
        "INSERT INTO streams (switcher_id, started_at) VALUES ($1, now()) RETURNING id",
    )
    .bind(switcher)
    .fetch_one(pool)
    .await
    .unwrap();
    for sql in [
        "INSERT INTO stream_sources (stream_id, server_id, name, kind) VALUES ($1, $2, 'Home', 'SLS')",
        "INSERT INTO stream_stats
             (stream_id, server_id, bucket_at, samples, bitrate_sum, bitrate_min, bitrate_max, raw)
         VALUES ($1, $2, now(), 10, 50000, 4000, 6000, '{\"publisher\": \"live/kate\"}')",
    ] {
        sqlx::query(sql)
            .bind(stream)
            .bind(server)
            .execute(pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO stream_markers (stream_id, at, description, created_by)
         VALUES ($1, now(), 'crash', 'kate (Web)')",
    )
    .bind(stream)
    .execute(pool)
    .await
    .unwrap();
    switcher_events::insert(
        pool,
        switcher,
        "scene_switched",
        json!({ "by": "kate (Web)" }),
    )
    .await
    .unwrap();
}

fn workspace<'a>(export: &'a Value, name: &str) -> &'a Value {
    export["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|workspace| workspace["name"] == name)
        .unwrap_or_else(|| panic!("workspace {name} is exported"))
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_export_holds_what_is_kept_about_the_user(pool: PgPool) {
    let fixture = fixture(&pool).await;
    assert!(
        !switchers::get(&pool, fixture.backpack)
            .await
            .unwrap()
            .unwrap()
            .aitum_enabled
    );
    switchers::set_aitum_enabled(&pool, fixture.backpack, true)
        .await
        .unwrap();
    switchers::set_aitum_destination(&pool, fixture.backpack, "Main Channel", true)
        .await
        .unwrap()
        .unwrap();
    let export = export::account(&pool, fixture.kate).await.unwrap().unwrap();
    let export = serde_json::to_value(&export).unwrap();

    assert_eq!(export["account"]["id"], json!(fixture.kate));
    assert_eq!(export["connections"][0]["provider_id"], "1001");
    assert_eq!(
        export["connections"][0]["scopes"],
        json!(["user:read:chat"])
    );
    assert_eq!(export["sessions"][0]["user_agent"], "Firefox");
    assert_eq!(export["connect_devices"][0]["name"], "Studio PC");
    assert_eq!(
        export["connect_devices"][0]["switcher_id"],
        json!(fixture.backpack)
    );
    assert_eq!(export["connect_pairings"][0]["name"], "Edit PC");
    assert_eq!(
        export["connect_pairings"][0]["switcher_id"],
        json!(fixture.backpack)
    );
    assert_eq!(export["oauth_apps"][0]["name"], "Deck Remote");
    assert_eq!(export["oauth_apps"][0]["client_id"], "noalbs_app_kate");
    assert!(export["oauth_apps"][0].get("client_secret_hash").is_none());
    assert_eq!(export["oauth_grants"][0]["app_name"], "Deck Remote");
    assert_eq!(export["oauth_grants"][0]["workspace"], "Kate");
    assert_eq!(
        export["oauth_grants"][0]["switcher_ids"],
        json!([fixture.backpack])
    );
    assert_eq!(
        export["oauth_authorization_codes"][0]["app_name"],
        "Deck Remote"
    );

    let own = workspace(&export, "Kate");
    assert_eq!(own["role"], "owner");
    assert_eq!(own["created_by_you"], true);
    assert_eq!(own["feeds"][0]["name"], "Backpack feed");
    assert_eq!(own["feeds"][0]["playback_url"], "srt://play.example:9002");
    assert_eq!(own["feeds"][0]["has_passphrase"], true);
    assert_eq!(own["feed_shares"][0]["label"], "Guest share");
    assert!(own["feed_shares"][0].get("code_hash").is_none());
    assert_eq!(own["feed_sources"][0]["source"], "Kate cam");
    assert_eq!(own["billing"]["stripe_customer_id"], "cus_1");
    assert_eq!(
        own["billing"]["subscriptions"][0]["items"][0]["code"],
        "pro"
    );
    let backpack = &own["switchers"][0];
    assert_eq!(backpack["id"], json!(fixture.backpack));
    assert_eq!(backpack["settings"]["trigger_low"], 1234);
    assert_eq!(backpack["settings"]["aitum_enabled"], true);
    assert_eq!(
        backpack["settings"]["aitum_destinations"],
        json!(["Main Channel"])
    );
    assert_eq!(backpack["has_obs_password"], true);
    assert_eq!(
        backpack["stream_servers"][0]["stats_url"],
        "http://sls.example/stats"
    );
    assert_eq!(
        backpack["stream_servers"][0]["details"],
        json!({ "publisher": "live/kate" })
    );
    assert_eq!(backpack["chat_channels"][0]["login"], "kate");
    assert_eq!(backpack["chat_channels"][0]["stream_info_status"], "active");
    assert_eq!(
        backpack["stream_info_presets"][0],
        json!({"name": "Gaming", "fields": {"fields": {"title": "Game night"}}})
    );
    assert_eq!(backpack["ignored_chatters"][0]["username"], "bob");
    assert_eq!(
        backpack["command_overrides"],
        json!([{ "command": "fix", "enabled": false, "min_role": null }])
    );

    // Sam's workspace is listed, but its switchers and billing are Sam's.
    let crew = workspace(&export, "Crew");
    assert_eq!(crew["role"], "admin");
    assert_eq!(crew["switchers"], json!([]));
    assert_eq!(crew["feeds"], json!([]));
    assert_eq!(crew["billing"], Value::Null);

    // The organization manages this one for her: its switchers are hers.
    let client = workspace(&export, "Client");
    assert_eq!(client["managed_by"], "Nomad");
    assert_eq!(client["plan"], Value::Null);
    assert_eq!(client["switchers"][0]["name"], "Van");
    assert_eq!(client["billing"], Value::Null);

    assert_eq!(export["organizations"][0]["name"], "Nomad");
    assert_eq!(export["invites"][0]["created_by_you"], true);
    assert_eq!(
        export["chat"]["channels_authorized"][0]["channel_id"],
        "200"
    );
    assert_eq!(export["chat"]["links"][0]["switcher"], "Backpack");
    assert_eq!(
        export["chat"]["stream_info_grants"][0]["scopes"],
        json!(["channel:write"])
    );
    assert_eq!(export["support_grants"][0]["granted_by_you"], true);
    assert_eq!(export["organization_audit"][0]["action"], "client_created");
    let action = &export["staff_actions"][0];
    assert_eq!(action["about_you"], true);
    assert_eq!(action["reason"], "compromised");
    // Another staff member's name is left out.
    assert_eq!(action["staff_name"], Value::Null);

    assert_no_secrets(&export.to_string());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn stream_history_is_exported_for_the_users_own_switchers(pool: PgPool) {
    let fixture = fixture(&pool).await;
    connect_logs::insert(
        &pool,
        fixture.backpack,
        None,
        connect_logs::ConnectLogKind::ObsLog,
        "latest.txt",
        None,
        false,
        b"Kate's OBS log",
    )
    .await
    .unwrap();
    connect_logs::insert(
        &pool,
        fixture.client,
        None,
        connect_logs::ConnectLogKind::ObsLog,
        "client.txt",
        None,
        false,
        b"Organization client's OBS log",
    )
    .await
    .unwrap();
    connect_logs::insert(
        &pool,
        fixture.sams,
        None,
        connect_logs::ConnectLogKind::ObsLog,
        "latest.txt",
        None,
        false,
        b"Sam's OBS log",
    )
    .await
    .unwrap();
    let lines: Vec<String> = export::history(&pool, fixture.kate)
        .try_collect()
        .await
        .unwrap();
    let lines: Vec<Value> = lines
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();

    let types: Vec<&str> = lines
        .iter()
        .map(|line| line["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["stream", "stats", "event", "connect_log"]);
    assert_eq!(lines[0]["switcher_id"], json!(fixture.backpack));
    assert_eq!(lines[0]["switcher"], "Backpack");
    assert_eq!(lines[0]["sources"][0]["name"], "Home");
    assert_eq!(lines[0]["markers"][0]["description"], "crash");
    assert_eq!(lines[1]["raw"]["publisher"], "live/kate");
    assert_eq!(lines[1]["stream_id"], lines[0]["id"]);
    assert_eq!(lines[2]["switcher_id"], json!(fixture.backpack));
    assert_eq!(lines[3]["switcher_id"], json!(fixture.backpack));
    assert_eq!(lines[3]["content"], "Kate's OBS log");
    // Nothing from Sam's switcher.
    for line in &lines {
        assert!(!line.to_string().contains(&fixture.sams.to_string()));
        assert!(!line.to_string().contains("Sam's OBS log"));
        assert!(!line.to_string().contains("Organization client's OBS log"));
    }

    // Sam gets his, and nothing of Kate's.
    let sams: Vec<String> = export::history(&pool, fixture.sam)
        .try_collect()
        .await
        .unwrap();
    assert_eq!(sams.len(), 4);
    let stream: Value = serde_json::from_str(&sams[0]).unwrap();
    assert_eq!(stream["switcher_id"], json!(fixture.sams));
    let log: Value = serde_json::from_str(&sams[3]).unwrap();
    assert_eq!(log["content"], "Sam's OBS log");
    assert!(
        sams.iter()
            .all(|line| !line.contains(&fixture.backpack.to_string()))
    );
    assert!(sams.iter().all(|line| !line.contains("Kate's OBS log")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn program_event_export_obeys_the_program_permission(pool: PgPool) {
    let fixture = fixture(&pool).await;
    let operator = users::create(&pool).await.unwrap().id;
    let client_workspace: Uuid =
        sqlx::query_scalar("SELECT workspace_id FROM switchers WHERE id = $1")
            .bind(fixture.client)
            .fetch_one(&pool)
            .await
            .unwrap();
    workspaces::add_member(
        &pool,
        client_workspace,
        operator,
        WorkspaceRoleEnum::Operator,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE switchers SET connect_programs = 'owners' WHERE id IN ($1, $2)")
        .bind(fixture.backpack)
        .bind(fixture.client)
        .execute(&pool)
        .await
        .unwrap();
    let data = json!({
        "action": "added",
        "program": {
            "id": Uuid::new_v4(),
            "name": "Streamer.bot",
            "path": "/home/kate/Streamer.bot.exe",
            "args": ["--secret"],
            "start_with_obs": false,
            "stop_with_obs": false,
            "close_when_idle": true,
            "added_from_dashboard_by": "Kate"
        },
        "by": "Kate"
    });
    switcher_events::insert(
        &pool,
        fixture.backpack,
        "connect_program_command",
        data.clone(),
    )
    .await
    .unwrap();
    switcher_events::insert(&pool, fixture.client, "connect_program_command", data)
        .await
        .unwrap();

    let lines: Vec<String> = export::history(&pool, fixture.kate)
        .try_collect()
        .await
        .unwrap();
    let events: Vec<Value> = lines
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|event: &Value| event["kind"] == "connect_program_command")
        .collect();
    let owner_event = events
        .iter()
        .find(|event| event["switcher_id"] == json!(fixture.backpack))
        .unwrap();
    assert_eq!(
        owner_event["data"]["program"]["path"],
        "/home/kate/Streamer.bot.exe"
    );
    assert_eq!(owner_event["data"]["program"]["args"], json!(["--secret"]));

    let admin_event = events
        .iter()
        .find(|event| event["switcher_id"] == json!(fixture.client))
        .unwrap();
    assert!(admin_event["data"]["program"].get("path").is_none());
    assert_eq!(admin_event["data"]["program"]["args"], json!([]));
    assert!(
        admin_event["data"]["program"]
            .get("close_when_idle")
            .is_none()
    );
    assert!(
        admin_event["data"]["program"]
            .get("added_from_dashboard_by")
            .is_none()
    );

    let operator_lines: Vec<String> = export::history(&pool, operator)
        .try_collect()
        .await
        .unwrap();
    assert!(
        operator_lines
            .iter()
            .all(|line| !line.contains("connect_program_command"))
    );
    assert!(
        operator_lines
            .iter()
            .all(|line| !line.contains("/home/kate/Streamer.bot.exe"))
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn there_is_nothing_to_export_for_an_unknown_user(pool: PgPool) {
    assert!(
        export::account(&pool, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
}

/// Neither the secret nor its hex encoding (how JSON shows a binary column).
fn assert_no_secrets(text: &str) {
    let hex: String = SECRET.bytes().map(|byte| format!("{byte:02x}")).collect();
    assert!(!text.contains(SECRET), "a secret was exported: {text}");
    assert!(!text.contains(&hex), "a binary secret was exported: {text}");
}
