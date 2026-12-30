//! Spans are exported to the tracing backends, so their fields must never hold
//! secrets such as stats URLs, stream keys or Connect pairing codes.

use std::{
    fmt,
    future::Future,
    sync::{Arc, Mutex},
};

use chrono::{Duration, Utc};
use db::{
    connect,
    stream_servers::{self, Details, StreamServerKind, UpdateStreamServer},
    switchers, users, workspaces,
};
use sqlx::PgPool;
use tracing::{
    Subscriber,
    field::{Field, Visit},
    instrument::WithSubscriber,
    span::{Attributes, Id, Record},
};
use tracing_subscriber::{layer::Context, prelude::*};

#[derive(Clone, Default)]
struct SpanFields(Arc<Mutex<Vec<String>>>);

impl Visit for SpanFields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0
            .lock()
            .unwrap()
            .push(format!("{}={value:?}", field.name()));
    }
}

impl<S: Subscriber> tracing_subscriber::Layer<S> for SpanFields {
    fn on_new_span(&self, attrs: &Attributes<'_>, _: &Id, _: Context<'_, S>) {
        attrs.record(&mut self.clone());
    }

    fn on_record(&self, _: &Id, values: &Record<'_>, _: Context<'_, S>) {
        values.record(&mut self.clone());
    }
}

/// Runs `future` and returns every field recorded on its spans.
async fn span_fields(future: impl Future<Output = ()>) -> Vec<String> {
    let fields = SpanFields::default();
    let subscriber = tracing_subscriber::registry().with(fields.clone());
    future.with_subscriber(subscriber).await;
    let recorded = fields.0.lock().unwrap().clone();
    assert!(!recorded.is_empty(), "no span fields were captured");
    recorded
}

fn assert_absent(fields: &[String], secrets: &[&str]) {
    for field in fields {
        for secret in secrets {
            assert!(
                !field.to_lowercase().contains(&secret.to_lowercase()),
                "span field {field:?} holds a secret"
            );
        }
    }
}

async fn switcher(pool: &PgPool) -> (uuid::Uuid, uuid::Uuid) {
    let user = users::create(pool).await.unwrap();
    let workspace = workspaces::create(pool, user.id, "Spans", "spans")
        .await
        .unwrap();
    let switcher = switchers::create(pool, workspace.id, "Main", b"connect token")
        .await
        .unwrap();
    (user.id, switcher.id)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn stream_server_update_keeps_stats_url_and_details_out_of_spans(pool: PgPool) {
    let (_, switcher_id) = switcher(&pool).await;
    let server = stream_servers::create(&pool, switcher_id, "Ingest", StreamServerKind::Nginx)
        .await
        .unwrap();
    let stats_url = "https://ingest.example.com/secret-stats-path";
    let details = Details {
        application: Some("publish".into()),
        key: Some("live_secretstreamkey".into()),
        username: Some("secret-username".into()),
        ..Details::default()
    };

    let fields = span_fields(async {
        let updated = stream_servers::update(
            &pool,
            server.id,
            UpdateStreamServer {
                name: Some("Ingest"),
                priority: None,
                enabled: Some(true),
                stats_url: Some(stats_url),
                details: Some(details.to_value()),
                override_scene_live: None,
                override_scene_low: None,
                override_scene_offline: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(updated.stats_url, stats_url);
    })
    .await;

    assert!(
        fields
            .iter()
            .any(|field| field.contains(&server.id.to_string()))
    );
    assert_absent(
        &fields,
        &[
            "secret-stats-path",
            "live_secretstreamkey",
            "secret-username",
        ],
    );
}

#[test]
fn update_stream_server_debug_redacts_secrets() {
    let debug = format!(
        "{:?}",
        UpdateStreamServer {
            name: None,
            priority: None,
            enabled: None,
            stats_url: Some("https://ingest.example.com/secret-stats-path"),
            details: Some(serde_json::json!({ "key": "live_secretstreamkey" })),
            override_scene_live: None,
            override_scene_low: None,
            override_scene_offline: None,
        }
    );
    assert!(!debug.contains("secret-stats-path"), "{debug}");
    assert!(!debug.contains("live_secretstreamkey"), "{debug}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn pairing_code_stays_out_of_spans(pool: PgPool) {
    let (user_id, switcher_id) = switcher(&pool).await;
    let user_code = "WXYZ7892";

    let fields = span_fields(async {
        connect::create_pairing(
            &pool,
            "device-code-hash",
            user_code,
            "Studio PC",
            "linux",
            "1.2.3",
            Utc::now() + Duration::minutes(10),
        )
        .await
        .unwrap();
        assert!(
            connect::pairing_by_user_code(&pool, "wxyz-7892")
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            connect::confirm_pairing(&pool, "wxyz-7892", switcher_id, user_id, "Owner")
                .await
                .unwrap()
        );
    })
    .await;

    assert!(
        fields
            .iter()
            .any(|field| field.contains(&switcher_id.to_string()))
    );
    assert_absent(&fields, &[user_code, "wxyz-7892", "WXYZ", "7892"]);
}
