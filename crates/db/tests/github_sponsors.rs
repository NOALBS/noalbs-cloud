//! Plans paid for with GitHub Sponsors, on their own and next to Stripe.

use chrono::Utc;
use db::{
    billing::{self, ItemKind, ItemSync, SubscriptionSync},
    github_sponsors::{self, Connected, GRACE, Sponsorship},
    users,
    workspaces::{self, WorkspaceRoleEnum},
};
use sqlx::PgPool;
use uuid::Uuid;

const KATE: i64 = 583_231;

async fn owner_with_workspace(pool: &PgPool, slug: &str) -> (Uuid, Uuid) {
    let owner = users::create(pool).await.unwrap().id;
    let workspace = workspaces::create(pool, owner, slug, slug).await.unwrap();
    (owner, workspace.id)
}

/// Pro for $5 a month.
async fn sell_pro(pool: &PgPool) {
    github_sponsors::set_price(pool, "pro", Some(500))
        .await
        .unwrap();
}

fn sponsoring(cents: i32) -> Vec<Sponsorship> {
    vec![Sponsorship {
        github_id: KATE,
        login: "kate".into(),
        amount_cents: Some(cents),
    }]
}

async fn connect(pool: &PgPool, user: Uuid, workspace: Uuid) -> Connected {
    github_sponsors::connect(pool, user, KATE, "kate", workspace)
        .await
        .unwrap()
}

async fn plan(pool: &PgPool, workspace_id: Uuid) -> String {
    workspaces::get_by_id(pool, workspace_id)
        .await
        .unwrap()
        .unwrap()
        .plan_code
}

/// As if GitHub stopped listing the sponsorship longer ago than the grace period.
async fn backdate_missing(pool: &PgPool) {
    sqlx::query("UPDATE github_sponsors SET missing_since = $1 WHERE missing_since IS NOT NULL")
        .bind(Utc::now() - GRACE)
        .execute(pool)
        .await
        .unwrap();
}

fn stripe_subscription(workspace_id: Uuid, status: &str) -> SubscriptionSync {
    SubscriptionSync {
        workspace_id,
        stripe_subscription_id: "sub_1".into(),
        billing_interval: "month".into(),
        status: status.into(),
        current_period_start: None,
        current_period_end: None,
        cancel_at_period_end: false,
        canceled_at: None,
        items: vec![ItemSync {
            stripe_item_id: "si_1".into(),
            stripe_price_id: "price_pro".into(),
            kind: ItemKind::Plan,
            code: "pro".into(),
            quantity: 1,
        }],
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_large_enough_sponsorship_gives_the_plan_until_it_ends(pool: PgPool) {
    sell_pro(&pool).await;
    let (kate, workspace) = owner_with_workspace(&pool, "kate").await;
    assert_eq!(
        connect(&pool, kate, workspace).await,
        Connected::Done(vec![])
    );

    // Too little for Pro.
    let changes = github_sponsors::apply(&pool, &sponsoring(300), true)
        .await
        .unwrap();
    assert!(changes.is_empty());
    assert_eq!(plan(&pool, workspace).await, "free");

    // Raised to more than it takes.
    let changes = github_sponsors::apply(&pool, &sponsoring(700), true)
        .await
        .unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].0, workspace);
    assert_eq!(plan(&pool, workspace).await, "pro");

    // Gone from GitHub's list: Pro stays for the grace period, then ends.
    github_sponsors::apply(&pool, &[], true).await.unwrap();
    assert_eq!(plan(&pool, workspace).await, "pro");
    backdate_missing(&pool).await;
    github_sponsors::apply(&pool, &[], true).await.unwrap();
    assert_eq!(plan(&pool, workspace).await, "free");
    let sponsor = github_sponsors::for_workspace(&pool, workspace)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((sponsor.amount_cents, sponsor.plan_code), (None, None));

    // Lowered below the price: Pro goes with the next read.
    github_sponsors::apply(&pool, &sponsoring(500), true)
        .await
        .unwrap();
    assert_eq!(plan(&pool, workspace).await, "pro");
    github_sponsors::apply(&pool, &sponsoring(100), true)
        .await
        .unwrap();
    assert_eq!(plan(&pool, workspace).await, "free");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_incomplete_list_takes_nothing_away(pool: PgPool) {
    sell_pro(&pool).await;
    let (kate, workspace) = owner_with_workspace(&pool, "kate").await;
    connect(&pool, kate, workspace).await;
    github_sponsors::apply(&pool, &sponsoring(500), true)
        .await
        .unwrap();
    github_sponsors::apply(&pool, &[], true).await.unwrap();
    backdate_missing(&pool).await;

    github_sponsors::apply(&pool, &[], false).await.unwrap();
    assert_eq!(plan(&pool, workspace).await, "pro");

    // Listed without an amount: known to be there still, so nothing changes.
    let unknown = [Sponsorship {
        amount_cents: None,
        ..sponsoring(0).remove(0)
    }];
    github_sponsors::apply(&pool, &unknown, true).await.unwrap();
    assert_eq!(plan(&pool, workspace).await, "pro");
    let sponsor = github_sponsors::for_workspace(&pool, workspace)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sponsor.amount_cents, Some(500));
    assert_eq!(sponsor.missing_since, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_higher_price_is_for_new_sponsors(pool: PgPool) {
    sell_pro(&pool).await;
    let (kate, workspace) = owner_with_workspace(&pool, "kate").await;
    connect(&pool, kate, workspace).await;
    github_sponsors::apply(&pool, &sponsoring(500), true)
        .await
        .unwrap();

    github_sponsors::set_price(&pool, "pro", Some(900))
        .await
        .unwrap();
    github_sponsors::apply(&pool, &sponsoring(500), true)
        .await
        .unwrap();
    assert_eq!(plan(&pool, workspace).await, "pro");
    // Another amount is a new choice, at today's price.
    github_sponsors::apply(&pool, &sponsoring(600), true)
        .await
        .unwrap();
    assert_eq!(plan(&pool, workspace).await, "free");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn one_sponsorship_pays_for_one_workspace_of_one_user(pool: PgPool) {
    sell_pro(&pool).await;
    let (kate, first) = owner_with_workspace(&pool, "kate").await;
    let second = workspaces::create(&pool, kate, "Two", "two")
        .await
        .unwrap()
        .id;
    connect(&pool, kate, first).await;
    github_sponsors::apply(&pool, &sponsoring(500), true)
        .await
        .unwrap();

    let Connected::Done(changes) = connect(&pool, kate, second).await else {
        panic!("her own account");
    };
    assert_eq!(changes.len(), 2);
    assert_eq!(plan(&pool, first).await, "free");
    assert_eq!(plan(&pool, second).await, "pro");

    let (sam, sams) = owner_with_workspace(&pool, "sam").await;
    assert_eq!(connect(&pool, sam, sams).await, Connected::Taken);
    assert_eq!(plan(&pool, second).await, "pro");

    // Another GitHub account that sponsors nothing (yet).
    github_sponsors::connect(&pool, kate, 1, "kate-two", second)
        .await
        .unwrap();
    assert_eq!(plan(&pool, second).await, "free");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn stripe_and_a_sponsorship_can_overlap(pool: PgPool) {
    sell_pro(&pool).await;
    let (kate, workspace) = owner_with_workspace(&pool, "kate").await;
    connect(&pool, kate, workspace).await;
    github_sponsors::apply(&pool, &sponsoring(500), true)
        .await
        .unwrap();
    billing::apply_subscription(&pool, &stripe_subscription(workspace, "active"))
        .await
        .unwrap();

    // Ending either one leaves the plan to the other.
    billing::apply_subscription(&pool, &stripe_subscription(workspace, "canceled"))
        .await
        .unwrap();
    assert_eq!(plan(&pool, workspace).await, "pro");
    billing::apply_subscription(&pool, &stripe_subscription(workspace, "active"))
        .await
        .unwrap();
    assert!(
        github_sponsors::disconnect(&pool, kate)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(plan(&pool, workspace).await, "pro");
    billing::apply_subscription(&pool, &stripe_subscription(workspace, "canceled"))
        .await
        .unwrap();
    assert_eq!(plan(&pool, workspace).await, "free");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn connecting_without_sponsoring_keeps_a_plan_staff_gave(pool: PgPool) {
    sell_pro(&pool).await;
    let (kate, workspace) = owner_with_workspace(&pool, "kate").await;
    workspaces::set_plan(&pool, workspace, "pro").await.unwrap();
    connect(&pool, kate, workspace).await;
    github_sponsors::apply(&pool, &[], true).await.unwrap();
    github_sponsors::disconnect(&pool, kate).await.unwrap();
    assert_eq!(plan(&pool, workspace).await, "pro");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_owner_does_not_inherit_the_sponsorship(pool: PgPool) {
    sell_pro(&pool).await;
    let (kate, workspace) = owner_with_workspace(&pool, "kate").await;
    connect(&pool, kate, workspace).await;
    github_sponsors::apply(&pool, &sponsoring(500), true)
        .await
        .unwrap();
    let sam = users::create(&pool).await.unwrap().id;
    workspaces::add_member(&pool, workspace, sam, WorkspaceRoleEnum::Admin)
        .await
        .unwrap();
    workspaces::transfer_ownership(&pool, workspace, sam, false)
        .await
        .unwrap();

    let changes = github_sponsors::release_workspace(&pool, workspace)
        .await
        .unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(plan(&pool, workspace).await, "free");

    // Kate can still use it for a workspace of her own, without a new read.
    let own = workspaces::create(&pool, kate, "Own", "own")
        .await
        .unwrap()
        .id;
    connect(&pool, kate, own).await;
    assert_eq!(plan(&pool, own).await, "pro");
}
