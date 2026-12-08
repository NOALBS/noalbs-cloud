use db::{feeds, stream_servers, switchers, users, workspaces};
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
