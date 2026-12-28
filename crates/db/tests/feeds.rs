use db::{feed_shares, feeds, stream_servers, switchers, users, workspaces};
use feed_shares::CreateShare;
use sqlx::PgPool;
use uuid::Uuid;

async fn workspace(pool: &PgPool, name: &str) -> Uuid {
    let owner = users::create(pool).await.unwrap();
    workspaces::create(pool, owner.id, name, name)
        .await
        .unwrap()
        .id
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn received_switching_resolves_current_source_and_removes_combinations(pool: PgPool) {
    use db::{scene_rules, stream_servers as servers};
    use servers::{LinkOutcome, StreamServerKind};

    let owner = workspace(&pool, "owner").await;
    let recipient = workspace(&pool, "recipient").await;
    let ours = switchers::create(&pool, owner, "Owner", b"owner")
        .await
        .unwrap();
    let theirs = switchers::create(&pool, recipient, "Recipient", b"recipient")
        .await
        .unwrap();
    let kind = StreamServerKind::Sls;
    let secret = servers::Details {
        encrypted_api_key: Some("encrypted".into()),
        ..Default::default()
    };
    let original = servers::create_last(
        &pool,
        ours.id,
        "Original",
        kind,
        "https://stats.example/original",
        &secret,
    )
    .await
    .unwrap();
    let replacement = servers::create_last(
        &pool,
        ours.id,
        "Replacement",
        kind,
        "https://stats.example/replacement",
        &secret,
    )
    .await
    .unwrap();
    let settings = |server| feeds::Settings {
        name: "Shared",
        protocol: "srt",
        playback_url: "srt://play.example:4001",
        encrypted_passphrase: None,
        clear_passphrase: false,
        latency_ms: None,
        stream_server_id: server,
    };
    let feed = feeds::create(&pool, owner, settings(Some(original.id)))
        .await
        .unwrap()
        .unwrap()
        .id;
    let CreateShare::Created(share) =
        feed_shares::create(&pool, owner, feed, b"switching", None, None, Some(1))
            .await
            .unwrap()
    else {
        panic!("expected a share");
    };
    assert!(matches!(
        servers::link_received(&pool, theirs.id, recipient, feed, Some("Guest"))
            .await
            .unwrap(),
        LinkOutcome::Unavailable
    ));
    assert_eq!(
        feed_shares::redeem(&pool, recipient, None, b"switching")
            .await
            .unwrap(),
        Some(feed_shares::RedeemedFeed {
            id: feed,
            name: "Shared".into()
        })
    );
    let LinkOutcome::Created(link) =
        servers::link_received(&pool, theirs.id, recipient, feed, Some("Guest"))
            .await
            .unwrap()
    else {
        panic!("expected a linked server");
    };
    assert!(link.stats_url.is_empty());
    assert_eq!(link.details(), servers::Details::default());
    assert!(
        feeds::stream_server(&pool, recipient, link.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        servers::link_received(&pool, theirs.id, recipient, feed, Some("Duplicate"))
            .await
            .unwrap(),
        LinkOutcome::AlreadyLinked
    ));
    let resolved = &servers::for_switching(&pool, theirs.id).await.unwrap()[0];
    assert_eq!(resolved.id, link.id);
    assert_eq!(resolved.stats_url, original.stats_url);
    assert_eq!(resolved.details(), secret);
    feeds::update(&pool, owner, feed, settings(Some(replacement.id)))
        .await
        .unwrap()
        .unwrap();
    let resolved = &servers::for_switching(&pool, theirs.id).await.unwrap()[0];
    assert_eq!(resolved.id, link.id);
    assert_eq!(resolved.stats_url, replacement.stats_url);

    let local = servers::create(&pool, theirs.id, "Local", kind)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE plans SET max_stream_servers = 2 WHERE id =
        (SELECT id FROM workspace_plans WHERE workspace_id = $1)",
    )
    .bind(recipient)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        servers::create_within_plan(
            &pool,
            theirs.id,
            "Over the limit",
            kind,
            "https://stats.example/local",
            &servers::Details::default(),
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(matches!(
        scene_rules::create(
            &pool,
            theirs.id,
            &scene_rules::SceneRuleInput {
                server_ids: vec![link.id, local.id],
                enabled: true,
                scene_live: Some(Uuid::new_v4()),
                scene_low: None,
                scene_offline: None,
            }
        )
        .await
        .unwrap(),
        scene_rules::SaveOutcome::Saved(_)
    ));
    assert!(
        servers::delete(&pool, ours.id, replacement.id)
            .await
            .unwrap()
    );
    assert!(
        servers::get_in_switcher(&pool, theirs.id, link.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scene_rules::by_switcher_id(&pool, theirs.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        servers::get_in_switcher(&pool, theirs.id, local.id)
            .await
            .unwrap()
            .is_some()
    );

    feeds::update(&pool, owner, feed, settings(Some(original.id)))
        .await
        .unwrap()
        .unwrap();
    let LinkOutcome::Created(link) =
        servers::link_received(&pool, theirs.id, recipient, feed, Some("Guest"))
            .await
            .unwrap()
    else {
        panic!("expected a new linked server");
    };
    sqlx::query("UPDATE feed_shares SET expires_at = now() WHERE id = $1")
        .bind(share.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        !servers::for_switching(&pool, theirs.id)
            .await
            .unwrap()
            .iter()
            .any(|server| server.id == link.id)
    );
    feed_shares::queue_expired(&pool).await.unwrap();
    assert!(
        servers::get_in_switcher(&pool, theirs.id, link.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn playback_edits_queue_old_settings_for_owner_and_recipients(pool: PgPool) {
    let owner = workspace(&pool, "update-owner").await;
    let recipient = workspace(&pool, "update-recipient").await;
    let other = workspace(&pool, "update-other").await;
    let own = switchers::create(&pool, owner, "OBS", b"owner")
        .await
        .unwrap();
    let guest = switchers::create(&pool, recipient, "OBS", b"recipient")
        .await
        .unwrap();
    switchers::create(&pool, other, "OBS", b"other")
        .await
        .unwrap();
    let settings = || feeds::Settings {
        name: "Camera",
        protocol: "srt",
        playback_url: "srt://example.com:9000",
        encrypted_passphrase: None,
        clear_passphrase: false,
        latency_ms: None,
        stream_server_id: None,
    };
    let feed = feeds::create(&pool, owner, settings())
        .await
        .unwrap()
        .unwrap()
        .id;
    assert!(matches!(
        feed_shares::create(&pool, owner, feed, b"update", None, None, Some(1))
            .await
            .unwrap(),
        CreateShare::Created(_)
    ));
    assert_eq!(
        feed_shares::redeem(&pool, recipient, None, b"update")
            .await
            .unwrap()
            .map(|feed| feed.id),
        Some(feed)
    );
    feeds::update(
        &pool,
        owner,
        feed,
        feeds::Settings {
            name: "Renamed camera",
            ..settings()
        },
    )
    .await
    .unwrap();
    assert!(feed_shares::due_cleanup(&pool).await.unwrap().is_empty());

    feeds::update(
        &pool,
        owner,
        feed,
        feeds::Settings {
            latency_ms: Some(42),
            ..settings()
        },
    )
    .await
    .unwrap();
    feeds::update(
        &pool,
        owner,
        feed,
        feeds::Settings {
            encrypted_passphrase: Some("encrypted snapshot"),
            latency_ms: Some(42),
            ..settings()
        },
    )
    .await
    .unwrap();
    let jobs = feed_shares::due_cleanup(&pool).await.unwrap();
    assert_eq!(jobs.len(), 4);
    for switcher in [own.id, guest.id] {
        let jobs = jobs
            .iter()
            .filter(|job| job.switcher_id == switcher)
            .collect::<Vec<_>>();
        assert_eq!(jobs.len(), 2);
        assert!(
            jobs.iter()
                .all(|job| job.is_update && job.encrypted_passphrase.is_none())
        );
        assert!(jobs.iter().any(|job| job.latency_ms.is_none()));
        assert!(jobs.iter().any(|job| job.latency_ms == Some(42)));
        for job in jobs {
            let target = feed_shares::playback_update_target(&pool, job.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(target.latency_ms, Some(42));
            assert_eq!(
                target.encrypted_passphrase.as_deref(),
                Some("encrypted snapshot")
            );
        }
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn feed_shares_enforce_limits_and_queue_recipient_cleanup(pool: PgPool) {
    let owner = workspace(&pool, "owner").await;
    let recipient = workspace(&pool, "recipient").await;
    let another = workspace(&pool, "another").await;
    let switcher = switchers::create(&pool, recipient, "OBS", b"token")
        .await
        .unwrap();
    let settings = |url| feeds::Settings {
        name: "Feed",
        protocol: "srt",
        playback_url: url,
        encrypted_passphrase: None,
        clear_passphrase: false,
        latency_ms: Some(100),
        stream_server_id: None,
    };
    let original = "srt://example.com:9002?streamid=old";
    let edited = "srt://example.com:9002?streamid=new";
    let feed = feeds::create(&pool, owner, settings(original))
        .await
        .unwrap()
        .unwrap()
        .id;
    assert!(matches!(
        feed_shares::create(&pool, recipient, feed, b"wrong-owner", None, None, None)
            .await
            .unwrap(),
        CreateShare::FeedNotFound
    ));
    let CreateShare::Created(share) =
        feed_shares::create(&pool, owner, feed, b"limited", Some("Guest"), None, Some(1))
            .await
            .unwrap()
    else {
        panic!("expected a new share");
    };
    assert_eq!(
        feed_shares::redeem(&pool, owner, None, b"limited")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        feed_shares::redeem(&pool, recipient, None, b"limited")
            .await
            .unwrap()
            .map(|feed| feed.id),
        Some(feed)
    );
    assert_eq!(
        feed_shares::redeem(&pool, another, None, b"limited")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        feed_shares::redeem(&pool, recipient, None, b"limited")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        feed_shares::list(&pool, owner, feed).await.unwrap()[0].uses,
        1
    );
    assert!(
        feeds::update(&pool, recipient, feed, settings(original))
            .await
            .unwrap()
            .is_none()
    );
    feeds::update(&pool, owner, feed, settings(edited))
        .await
        .unwrap();
    let received = feed_shares::received(&pool, recipient, Some(feed))
        .await
        .unwrap();
    assert_eq!(received[0].feed.playback_url, edited);
    assert_eq!(received[0].shared_by, "owner");
    let update = feed_shares::due_cleanup(&pool).await.unwrap();
    assert_eq!(update.len(), 1);
    assert!(update[0].is_update);
    assert!(
        !feed_shares::revoke(&pool, another, feed, share.id)
            .await
            .unwrap()
    );
    assert!(
        feed_shares::revoke(&pool, owner, feed, share.id)
            .await
            .unwrap()
    );
    assert!(
        feed_shares::received(&pool, recipient, None)
            .await
            .unwrap()
            .is_empty()
    );
    let mut cleanup = feed_shares::due_cleanup(&pool).await.unwrap();
    cleanup.sort_by_key(|job| job.playback_url != edited);
    assert_eq!(cleanup.len(), 2);
    assert_eq!(cleanup[0].switcher_id, switcher.id);
    assert_eq!(cleanup[0].playback_url, edited);
    assert!(
        feed_shares::cleanup_needed(&pool, cleanup[0].id)
            .await
            .unwrap()
    );
    feed_shares::finish_cleanup(&pool, cleanup[0].id)
        .await
        .unwrap();
    assert_eq!(cleanup[1].switcher_id, switcher.id);
    assert_eq!(cleanup[1].playback_url, original);
    assert!(!cleanup[1].is_update);
    feed_shares::finish_playback_update(&pool, update[0].id)
        .await
        .unwrap();
    assert_eq!(
        feed_shares::pending_playback_removals(&pool, switcher.id)
            .await
            .unwrap()
            .len(),
        1
    );
    feed_shares::finish_cleanup(&pool, cleanup[1].id)
        .await
        .unwrap();

    let CreateShare::Created(expiring) =
        feed_shares::create(&pool, owner, feed, b"expiring", None, None, None)
            .await
            .unwrap()
    else {
        panic!("expected a new share");
    };
    assert_eq!(
        feed_shares::redeem(&pool, recipient, None, b"expiring")
            .await
            .unwrap()
            .map(|feed| feed.id),
        Some(feed)
    );
    sqlx::query("UPDATE feed_shares SET expires_at = now() WHERE id = $1")
        .bind(expiring.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        feed_shares::received(&pool, recipient, None)
            .await
            .unwrap()
            .is_empty()
    );
    feed_shares::queue_expired(&pool).await.unwrap();
    let cleanup = feed_shares::due_cleanup(&pool).await.unwrap();
    assert_eq!(cleanup.len(), 1);
    feed_shares::finish_cleanup(&pool, cleanup[0].id)
        .await
        .unwrap();

    assert!(matches!(
        feed_shares::create(&pool, owner, feed, b"indefinite", None, None, None)
            .await
            .unwrap(),
        CreateShare::Created(_)
    ));
    assert_eq!(
        feed_shares::redeem(&pool, recipient, None, b"indefinite")
            .await
            .unwrap()
            .map(|feed| feed.id),
        Some(feed)
    );
    assert!(feed_shares::leave(&pool, recipient, feed).await.unwrap());
    assert_eq!(
        feed_shares::redeem(&pool, recipient, None, b"indefinite")
            .await
            .unwrap()
            .map(|feed| feed.id),
        Some(feed)
    );
    let cleanup = feed_shares::due_cleanup(&pool).await.unwrap();
    assert_eq!(cleanup.len(), 1);
    assert!(
        !feed_shares::cleanup_needed(&pool, cleanup[0].id)
            .await
            .unwrap()
    );
    assert!(feeds::delete(&pool, owner, feed).await.unwrap());
    assert!(
        feed_shares::received(&pool, recipient, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(feed_shares::due_cleanup(&pool).await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn cleanup_retries_back_off_and_expire_from_creation(pool: PgPool) {
    let owner = workspace(&pool, "owner").await;
    let switcher = switchers::create(&pool, owner, "OBS", b"token")
        .await
        .unwrap();
    let job: Uuid = sqlx::query_scalar(
        "INSERT INTO feed_obs_cleanup (switcher_id, feed_id, playback_url)
         VALUES ($1, gen_random_uuid(), 'srt://example.com:4001') RETURNING id",
    )
    .bind(switcher.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(feed_shares::due_cleanup(&pool).await.unwrap()[0].id, job);
    assert!(feed_shares::due_cleanup(&pool).await.unwrap().is_empty());

    for (attempt, delay) in [120, 240, 480, 960, 1920, 3600, 3600]
        .into_iter()
        .enumerate()
    {
        let before = chrono::Utc::now();
        feed_shares::retry_cleanup(&pool, &[job]).await.unwrap();
        let (attempts, in_range): (i32, bool) = sqlx::query_as(
            "SELECT attempts, next_attempt_at BETWEEN
                         $2::timestamptz + make_interval(secs => $3::float8)
                     AND now() + make_interval(secs => $3::float8)
             FROM feed_obs_cleanup WHERE id = $1",
        )
        .bind(job)
        .bind(before)
        .bind(f64::from(delay))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(attempts, attempt as i32 + 1);
        assert!(in_range, "expected {delay} seconds of backoff");
        assert!(feed_shares::due_cleanup(&pool).await.unwrap().is_empty());
    }

    assert_eq!(feed_shares::expire_cleanup(&pool).await.unwrap(), 0);
    sqlx::query(
        "UPDATE feed_obs_cleanup SET created_at = now() - interval '30 days' WHERE id = $1",
    )
    .bind(job)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        feed_shares::reconnect_cleanup(&pool, switcher.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(feed_shares::expire_cleanup(&pool).await.unwrap(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn reconnect_claims_only_its_switchers_jobs_in_bounded_due_order(pool: PgPool) {
    let owner = workspace(&pool, "owner").await;
    let studio = switchers::create(&pool, owner, "Studio", b"studio")
        .await
        .unwrap();
    let mobile = switchers::create(&pool, owner, "Mobile", b"mobile")
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO feed_obs_cleanup (switcher_id, feed_id, playback_url, next_attempt_at)
         SELECT $1::uuid, gen_random_uuid(), 'srt://example.com:4001',
                CASE WHEN n = 0 THEN now() - interval '2 minutes'
                     ELSE now() + interval '30 minutes' END
         FROM generate_series(0, 51) AS n
         UNION ALL SELECT $2, gen_random_uuid(), 'srt://example.com:4001', now() - interval '5 minutes'",
    )
    .bind(studio.id)
    .bind(mobile.id)
    .execute(&pool)
    .await
    .unwrap();
    let oldest: Uuid = sqlx::query_scalar(
        "SELECT id FROM feed_obs_cleanup WHERE switcher_id = $1 ORDER BY next_attempt_at LIMIT 1",
    )
    .bind(studio.id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let jobs = feed_shares::reconnect_cleanup(&pool, studio.id)
        .await
        .unwrap();
    assert_eq!(jobs.len(), 50);
    assert!(jobs.iter().all(|job| job.switcher_id == studio.id));
    assert!(jobs.iter().any(|job| job.id == oldest));
    let jobs = feed_shares::due_cleanup(&pool).await.unwrap();
    assert_eq!(jobs.len(), 3);
    assert_eq!(
        jobs.iter()
            .filter(|job| job.switcher_id == mobile.id)
            .count(),
        1
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn active_share_cap_is_per_feed_and_serializes_concurrent_creates(pool: PgPool) {
    let owner = workspace(&pool, "owner").await;
    let recipient = workspace(&pool, "recipient").await;
    let settings = |name| feeds::Settings {
        name,
        protocol: "srt",
        playback_url: "srt://example.com:9002?streamid=watch",
        encrypted_passphrase: None,
        clear_passphrase: false,
        latency_ms: None,
        stream_server_id: None,
    };
    let feed = feeds::create(&pool, owner, settings("Camera"))
        .await
        .unwrap()
        .unwrap()
        .id;
    let another = feeds::create(&pool, owner, settings("Backup"))
        .await
        .unwrap()
        .unwrap()
        .id;
    let create = |hash: &'static [u8], max_uses| {
        feed_shares::create(&pool, owner, feed, hash, None, None, max_uses)
    };
    let CreateShare::Created(revocable) = create(b"revocable", None).await.unwrap() else {
        panic!("expected a revocable share");
    };
    let CreateShare::Created(expiring) = create(b"expiring", None).await.unwrap() else {
        panic!("expected an expiring share");
    };
    assert!(matches!(
        create(b"limited", Some(1)).await.unwrap(),
        CreateShare::Created(_)
    ));
    for slot in 3..feed_shares::ACTIVE_SHARE_LIMIT - 1 {
        assert!(matches!(
            feed_shares::create(&pool, owner, feed, &slot.to_le_bytes(), None, None, None)
                .await
                .unwrap(),
            CreateShare::Created(_)
        ));
    }

    let (first, second) = tokio::join!(create(b"race-a", None), create(b"race-b", None));
    assert!(matches!(
        (first.unwrap(), second.unwrap()),
        (CreateShare::Created(_), CreateShare::LimitReached)
            | (CreateShare::LimitReached, CreateShare::Created(_))
    ));
    assert!(matches!(
        create(b"blocked", None).await.unwrap(),
        CreateShare::LimitReached
    ));
    assert!(matches!(
        feed_shares::create(&pool, owner, another, b"another-feed", None, None, None)
            .await
            .unwrap(),
        CreateShare::Created(_)
    ));

    assert!(
        feed_shares::revoke(&pool, owner, feed, revocable.id)
            .await
            .unwrap()
    );
    assert!(matches!(
        create(b"after-revoke", None).await.unwrap(),
        CreateShare::Created(_)
    ));
    sqlx::query("UPDATE feed_shares SET expires_at = now() WHERE id = $1")
        .bind(expiring.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        create(b"after-expiry", None).await.unwrap(),
        CreateShare::Created(_)
    ));
    assert_eq!(
        feed_shares::redeem(&pool, recipient, None, b"limited")
            .await
            .unwrap()
            .map(|feed| feed.id),
        Some(feed)
    );
    assert!(matches!(
        create(b"after-use", None).await.unwrap(),
        CreateShare::Created(_)
    ));
    assert!(matches!(
        create(b"blocked", None).await.unwrap(),
        CreateShare::LimitReached
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn feeds_are_workspace_scoped_and_links_clear_on_server_removal(pool: PgPool) {
    let owner = workspace(&pool, "owner").await;
    let other = workspace(&pool, "other").await;
    let switcher = switchers::create(&pool, owner, "Main", b"token")
        .await
        .unwrap();
    let server = stream_servers::create_within_plan(
        &pool,
        switcher.id,
        "Provider",
        stream_servers::StreamServerKind::Belabox,
        "https://example.com/stats",
        &stream_servers::Details::default(),
    )
    .await
    .unwrap()
    .unwrap();
    let settings = || feeds::Settings {
        name: "Feed",
        protocol: "srt",
        playback_url: "srt://example.com:9002?streamid=watch",
        encrypted_passphrase: Some("ciphertext"),
        clear_passphrase: false,
        latency_ms: Some(120),
        stream_server_id: Some(server.id),
    };
    assert!(
        feeds::create(&pool, other, settings())
            .await
            .unwrap()
            .is_none()
    );
    let feed = feeds::create(&pool, owner, settings())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(feed.stream_server_name.as_deref(), Some("Provider"));
    assert_eq!(feed.switcher_name.as_deref(), Some("Main"));
    let listed = feeds::list(&pool, owner).await.unwrap();
    assert_eq!(listed[0].stream_server_name.as_deref(), Some("Provider"));
    assert_eq!(listed[0].switcher_name.as_deref(), Some("Main"));
    assert!(feeds::get(&pool, other, feed.id).await.unwrap().is_none());
    assert!(feeds::list(&pool, other).await.unwrap().is_empty());
    assert!(
        feeds::update(&pool, other, feed.id, settings())
            .await
            .unwrap()
            .is_none()
    );
    assert!(!feeds::delete(&pool, other, feed.id).await.unwrap());

    let mut clear = settings();
    clear.clear_passphrase = true;
    clear.encrypted_passphrase = None;
    clear.latency_ms = Some(15);
    let updated = feeds::update(&pool, owner, feed.id, clear)
        .await
        .unwrap()
        .unwrap();
    assert!(updated.encrypted_passphrase.is_none());
    assert_eq!(updated.latency_ms, Some(15));
    assert_eq!(updated.stream_server_name.as_deref(), Some("Provider"));

    let mut max_latency = settings();
    max_latency.latency_ms = Some(65_535);
    let updated = feeds::update(&pool, owner, feed.id, max_latency)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.latency_ms, Some(65_535));

    let mut excessive_latency = settings();
    excessive_latency.latency_ms = Some(65_536);
    let Err(error) = feeds::update(&pool, owner, feed.id, excessive_latency).await else {
        panic!("accepted latency above the SRT handshake limit");
    };
    assert_eq!(error.constraint(), Some("feeds_latency_ms_check"));

    assert!(
        stream_servers::delete(&pool, switcher.id, server.id)
            .await
            .unwrap()
    );
    let unlinked = feeds::get(&pool, owner, feed.id).await.unwrap().unwrap();
    assert!(unlinked.stream_server_id.is_none());
    assert!(unlinked.stream_server_name.is_none());
    assert!(unlinked.switcher_name.is_none());
    assert!(feeds::delete(&pool, owner, feed.id).await.unwrap());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn accepted_feeds_join_every_switcher_once(pool: PgPool) {
    use stream_servers::{self as servers, StreamServerKind};

    let owner = workspace(&pool, "River").await;
    let me = workspace(&pool, "me").await;
    let ours = switchers::create(&pool, owner, "Theirs", b"theirs")
        .await
        .unwrap()
        .id;
    let first = switchers::create(&pool, me, "First", b"first")
        .await
        .unwrap()
        .id;
    let full = switchers::create(&pool, me, "Full", b"full")
        .await
        .unwrap()
        .id;
    let kind = StreamServerKind::Sls;
    let source = servers::create(&pool, ours, "Source", kind)
        .await
        .unwrap()
        .id;
    // The first already has a server called that; the second has no room.
    servers::create(&pool, first, "Camera", kind).await.unwrap();
    for name in ["One", "Two"] {
        servers::create(&pool, full, name, kind).await.unwrap();
    }
    sqlx::query(
        "UPDATE plans SET max_stream_servers = 2 WHERE id =
         (SELECT id FROM workspace_plans WHERE workspace_id = $1)",
    )
    .bind(me)
    .execute(&pool)
    .await
    .unwrap();
    let settings = |server| feeds::Settings {
        name: "Camera",
        protocol: "srt",
        playback_url: "srt://play.example:4001",
        encrypted_passphrase: None,
        clear_passphrase: false,
        latency_ms: None,
        stream_server_id: server,
    };
    let feed = feeds::create(&pool, owner, settings(None))
        .await
        .unwrap()
        .unwrap()
        .id;
    feed_shares::create(&pool, owner, feed, b"join", None, None, None)
        .await
        .unwrap();
    feed_shares::redeem(&pool, me, None, b"join").await.unwrap();

    // No server yet: it joins once the owner links one.
    assert_eq!(
        feed_shares::add_to_switchers(&pool, me, feed)
            .await
            .unwrap(),
        feed_shares::AddedServers::default()
    );
    feeds::update(&pool, owner, feed, settings(Some(source)))
        .await
        .unwrap();
    feed_shares::add_waiting(&pool, feed).await.unwrap();
    let list = servers::by_switcher_id(&pool, first).await.unwrap();
    assert_eq!(list[1].name, "Camera (River)");
    assert!(list[1].enabled);
    assert_eq!(list[1].shared_from_feed_id, Some(feed));
    assert_eq!(servers::by_switcher_id(&pool, full).await.unwrap().len(), 2);

    // Once: a server the streamer removed doesn't come back.
    servers::delete(&pool, first, list[1].id).await.unwrap();
    feed_shares::add_waiting(&pool, feed).await.unwrap();
    assert_eq!(
        servers::by_switcher_id(&pool, first).await.unwrap().len(),
        1
    );

    // Accepted again with the server linked: right away.
    feed_shares::leave(&pool, me, feed).await.unwrap();
    feed_shares::redeem(&pool, me, None, b"join").await.unwrap();
    let added = feed_shares::add_to_switchers(&pool, me, feed)
        .await
        .unwrap();
    assert!(added.limit_reached);
    assert_eq!(added.servers.len(), 1);
    assert_eq!(added.servers[0].0, first);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_feed_plays_in_a_source_of_its_own_switcher(pool: PgPool) {
    use db::swapped_sources::{self, PickOutcome};
    use stream_servers::{self as servers, StreamServerKind};

    let workspace = workspace(&pool, "me").await;
    let mut switchers_and_servers = Vec::new();
    for name in ["studio", "mobile"] {
        let switcher = switchers::create(&pool, workspace, name, name.as_bytes())
            .await
            .unwrap()
            .id;
        let server = servers::create(&pool, switcher, name, StreamServerKind::Sls)
            .await
            .unwrap()
            .id;
        switchers_and_servers.push((switcher, server));
    }
    let [(studio, server), (mobile, _)] = switchers_and_servers[..] else {
        unreachable!()
    };
    let mut ids = Vec::new();
    for name in ["Camera", "Backup"] {
        ids.push(
            feeds::create(
                &pool,
                workspace,
                feeds::Settings {
                    name,
                    protocol: "srt",
                    playback_url: "srt://play.example:4001",
                    encrypted_passphrase: None,
                    clear_passphrase: false,
                    latency_ms: None,
                    stream_server_id: Some(server),
                },
            )
            .await
            .unwrap()
            .unwrap()
            .id,
        );
    }
    let [feed, backup] = ids[..] else {
        unreachable!()
    };
    let (one, two) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let pick = |switcher, feed, input| swapped_sources::pick(&pool, switcher, server, feed, input);

    assert_eq!(
        pick(mobile, feed, Some((one, "Camera"))).await.unwrap(),
        PickOutcome::NotFound
    );
    assert_eq!(
        pick(studio, feed, Some((one, "Camera"))).await.unwrap(),
        PickOutcome::Saved
    );
    assert_eq!(
        pick(studio, backup, Some((one, "Camera"))).await.unwrap(),
        PickOutcome::Taken
    );
    assert_eq!(
        pick(studio, feed, Some((two, "Other"))).await.unwrap(),
        PickOutcome::Saved
    );
    let picks = swapped_sources::picks(&pool, studio).await.unwrap();
    assert_eq!(picks.len(), 1);
    assert_eq!((picks[0].input_uuid, &*picks[0].input_name), (two, "Other"));

    assert_eq!(pick(studio, feed, None).await.unwrap(), PickOutcome::Saved);
    assert!(
        swapped_sources::picks(&pool, studio)
            .await
            .unwrap()
            .is_empty()
    );
    // Left for obs-link, which may have something to put back in them.
    let left = swapped_sources::list(&pool, studio).await.unwrap();
    assert!(left.len() == 2 && left.iter().all(|source| !source.wanted));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_owner_sees_who_has_a_shared_feed(pool: PgPool) {
    let owner = workspace(&pool, "owner").await;
    let recipient = workspace(&pool, "Kate's studio").await;
    let another = workspace(&pool, "Another").await;
    let user = users::create(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO oauth2_connections
            (user_id, provider, provider_id, provider_username, access_token, scopes)
         VALUES ($1, 'TWITCH', '1', 'Kate', 'x', '{}')",
    )
    .bind(user.id)
    .execute(&pool)
    .await
    .unwrap();
    let settings = feeds::Settings {
        name: "Camera",
        protocol: "srt",
        playback_url: "srt://example.com:9000",
        encrypted_passphrase: None,
        clear_passphrase: false,
        latency_ms: None,
        stream_server_id: None,
    };
    let feed = feeds::create(&pool, owner, settings)
        .await
        .unwrap()
        .unwrap()
        .id;
    let CreateShare::Created(share) =
        feed_shares::create(&pool, owner, feed, b"code", None, None, None)
            .await
            .unwrap()
    else {
        panic!("expected a share");
    };
    for (workspace, by) in [(another, None), (recipient, Some(user.id))] {
        feed_shares::redeem(&pool, workspace, by, b"code")
            .await
            .unwrap()
            .unwrap();
    }
    let seen = || async {
        feed_shares::acceptances(&pool, owner, feed)
            .await
            .unwrap()
            .into_iter()
            .map(|seen| {
                assert_eq!(seen.share_id, share.id);
                assert!(seen.accepted_at.is_some());
                (seen.workspace, seen.accepted_by)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        seen().await,
        [
            ("Another".into(), None),
            ("Kate's studio".into(), Some("Kate".into()))
        ]
    );
    // Only for the workspace that shares it.
    assert!(
        feed_shares::acceptances(&pool, recipient, feed)
            .await
            .unwrap()
            .is_empty()
    );
    feed_shares::leave(&pool, recipient, feed).await.unwrap();
    assert_eq!(seen().await, [("Another".into(), None)]);
}
