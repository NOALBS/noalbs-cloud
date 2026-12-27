//! Plans paid for with GitHub Sponsors: the GitHub account a user connected, the
//! workspace its sponsorship pays for, and what the API last read of it from
//! GitHub. `billing` derives the workspace's plan from this and Stripe together.

use std::collections::HashMap;

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    billing::{PlanChange, set_plan_from_billing},
    error::Result,
};

/// How long a plan stays after GitHub stops listing its sponsorship, so a hiccup
/// at GitHub or a payment that is retried doesn't pause anyone's switchers.
pub const GRACE: TimeDelta = TimeDelta::days(3);

/// A user's connected GitHub account and its sponsorship.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct GithubSponsor {
    pub user_id: Uuid,
    pub github_id: i64,
    pub login: String,
    pub workspace_id: Option<Uuid>,
    /// Per month, in US cents; `None` without a monthly sponsorship.
    pub amount_cents: Option<i32>,
    pub plan_code: Option<String>,
    pub missing_since: Option<DateTime<Utc>>,
}

/// A monthly sponsorship as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sponsorship {
    pub github_id: i64,
    pub login: String,
    /// `None` when GitHub lists the sponsor but not the amount: nothing changes then.
    pub amount_cents: Option<i32>,
}

/// Workspaces whose plan changed.
pub type Changes = Vec<(Uuid, PlanChange)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connected {
    Done(Changes),
    /// Another user already connected this GitHub account.
    Taken,
}

/// Connects a GitHub account to `user_id` and lets its sponsorship pay for
/// `workspace_id`, instead of the workspace it paid for before. Connecting
/// another account replaces the first.
#[tracing::instrument(skip(pool, login))]
pub async fn connect(
    pool: &PgPool,
    user_id: Uuid,
    github_id: i64,
    login: &str,
    workspace_id: Uuid,
) -> Result<Connected> {
    let mut tx = pool.begin().await?;
    let mut affected = take_from_workspace(&mut tx, workspace_id, Some(user_id)).await?;
    let before = for_update(&mut tx, user_id).await?;

    let stored = sqlx::query(
        "
        INSERT INTO github_sponsors (user_id, github_id, login, workspace_id)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (user_id) DO UPDATE SET
            login = EXCLUDED.login,
            workspace_id = EXCLUDED.workspace_id,
            github_id = EXCLUDED.github_id,
            amount_cents = CASE WHEN github_sponsors.github_id = EXCLUDED.github_id
                                THEN github_sponsors.amount_cents END,
            plan_code = CASE WHEN github_sponsors.github_id = EXCLUDED.github_id
                             THEN github_sponsors.plan_code END,
            missing_since = CASE WHEN github_sponsors.github_id = EXCLUDED.github_id
                                 THEN github_sponsors.missing_since END
        ",
    )
    .bind(user_id)
    .bind(github_id)
    .bind(login)
    .bind(workspace_id)
    .execute(&mut *tx)
    .await
    .map_err(crate::Error::from);
    match stored {
        Err(error) if error.constraint() == Some("github_sponsors_github_id_key") => {
            return Ok(Connected::Taken);
        }
        result => result?,
    };

    // Only where a sponsored plan comes or goes: re-deriving the plan elsewhere
    // would undo one staff gave.
    if let Some(before) = before.filter(|before| before.plan_code.is_some()) {
        affected.extend(before.workspace_id);
        if before.github_id == github_id {
            affected.push(workspace_id);
        }
    }
    let changes = derive_plans(&mut tx, affected).await?;
    tx.commit().await?;
    Ok(Connected::Done(changes))
}

/// Forgets the user's GitHub account. The sponsorship itself goes on until they
/// cancel it at GitHub.
#[tracing::instrument(skip(pool))]
pub async fn disconnect(pool: &PgPool, user_id: Uuid) -> Result<Changes> {
    let mut tx = pool.begin().await?;
    let removed = sqlx::query_as::<_, GithubSponsor>(
        "DELETE FROM github_sponsors WHERE user_id = $1 RETURNING *",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let affected = removed
        .filter(|sponsor| sponsor.plan_code.is_some())
        .and_then(|sponsor| sponsor.workspace_id);
    let changes = derive_plans(&mut tx, affected.into_iter().collect()).await?;
    tx.commit().await?;
    Ok(changes)
}

/// Stops a sponsorship paying for a workspace that got another owner. The
/// sponsor can use it for a workspace of their own.
#[tracing::instrument(skip(pool))]
pub async fn release_workspace(pool: &PgPool, workspace_id: Uuid) -> Result<Changes> {
    let mut tx = pool.begin().await?;
    let affected = take_from_workspace(&mut tx, workspace_id, None).await?;
    let changes = derive_plans(&mut tx, affected).await?;
    tx.commit().await?;
    Ok(changes)
}

/// Stores the monthly sponsorships GitHub lists. `complete` says the list has
/// every sponsor; only then does an account that isn't on it start to lose its plan.
#[tracing::instrument(skip(pool, sponsorships), fields(sponsorships = sponsorships.len()))]
pub async fn apply(pool: &PgPool, sponsorships: &[Sponsorship], complete: bool) -> Result<Changes> {
    let listed: HashMap<i64, &Sponsorship> = sponsorships
        .iter()
        .map(|sponsorship| (sponsorship.github_id, sponsorship))
        .collect();
    let now = Utc::now();
    let mut tx = pool.begin().await?;
    let prices = sqlx::query_as::<_, (String, i32)>(
        "SELECT code, sponsors_cents FROM plans
         WHERE is_active AND sponsors_cents IS NOT NULL
         ORDER BY position DESC, max_switchers DESC",
    )
    .fetch_all(&mut *tx)
    .await?;
    let sponsors = sqlx::query_as::<_, GithubSponsor>(
        "SELECT * FROM github_sponsors ORDER BY user_id FOR UPDATE",
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut affected = Vec::new();
    for before in sponsors {
        let after = match listed.get(&before.github_id) {
            Some(sponsorship) => seen(&before, sponsorship, &prices),
            None if complete => unlisted(&before, now),
            None => continue,
        };
        if after == before {
            continue;
        }
        sqlx::query(
            "UPDATE github_sponsors
             SET login = $2, amount_cents = $3, plan_code = $4, missing_since = $5
             WHERE user_id = $1",
        )
        .bind(after.user_id)
        .bind(&after.login)
        .bind(after.amount_cents)
        .bind(&after.plan_code)
        .bind(after.missing_since)
        .execute(&mut *tx)
        .await?;
        if after.plan_code != before.plan_code {
            affected.extend(after.workspace_id);
        }
    }
    let changes = derive_plans(&mut tx, affected).await?;
    tx.commit().await?;
    Ok(changes)
}

/// `prices` are the plans sold through GitHub Sponsors, best first.
fn seen(
    before: &GithubSponsor,
    sponsorship: &Sponsorship,
    prices: &[(String, i32)],
) -> GithubSponsor {
    let mut after = GithubSponsor {
        login: sponsorship.login.clone(),
        missing_since: None,
        ..before.clone()
    };
    if let Some(amount) = sponsorship.amount_cents
        && (before.amount_cents != Some(amount) || before.plan_code.is_none())
    {
        after.amount_cents = Some(amount);
        after.plan_code = prices
            .iter()
            .find(|(_, least)| *least <= amount)
            .map(|(code, _)| code.clone());
    }
    after
}

fn unlisted(before: &GithubSponsor, now: DateTime<Utc>) -> GithubSponsor {
    let mut after = before.clone();
    match before.missing_since {
        _ if before.amount_cents.is_none() => {}
        Some(since) if now - since >= GRACE => {
            after.amount_cents = None;
            after.plan_code = None;
            after.missing_since = None;
        }
        Some(_) => {}
        None => after.missing_since = Some(now),
    }
    after
}

/// The sponsorship that pays (or would pay) for a workspace.
#[tracing::instrument(skip(pool))]
pub async fn for_workspace(pool: &PgPool, workspace_id: Uuid) -> Result<Option<GithubSponsor>> {
    let sponsor =
        sqlx::query_as::<_, GithubSponsor>("SELECT * FROM github_sponsors WHERE workspace_id = $1")
            .bind(workspace_id)
            .fetch_optional(pool)
            .await?;
    Ok(sponsor)
}

/// What plans cost per month through GitHub Sponsors, in US cents, by plan code.
#[tracing::instrument(skip(pool))]
pub async fn prices(pool: &PgPool) -> Result<HashMap<String, i32>> {
    let prices = sqlx::query_as::<_, (String, i32)>(
        "SELECT code, sponsors_cents FROM plans WHERE sponsors_cents IS NOT NULL",
    )
    .fetch_all(pool)
    .await?;
    Ok(prices.into_iter().collect())
}

/// Sets a plan's price through GitHub Sponsors, or stops selling it there.
/// Workspaces that already have the plan keep it.
#[tracing::instrument(skip(pool))]
pub async fn set_price(pool: &PgPool, plan_code: &str, cents: Option<i32>) -> Result<()> {
    sqlx::query("UPDATE plans SET sponsors_cents = $2 WHERE code = $1")
        .bind(plan_code)
        .bind(cents)
        .execute(pool)
        .await?;
    Ok(())
}

async fn for_update(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
) -> Result<Option<GithubSponsor>> {
    let sponsor = sqlx::query_as::<_, GithubSponsor>(
        "SELECT * FROM github_sponsors WHERE user_id = $1 FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(sponsor)
}

/// Unassigns the workspace from whoever's sponsorship pays for it, except
/// `keep`'s. Returns it when that takes a plan away.
async fn take_from_workspace(
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: Uuid,
    keep: Option<Uuid>,
) -> Result<Vec<Uuid>> {
    let plans = sqlx::query_scalar::<_, Option<String>>(
        "UPDATE github_sponsors SET workspace_id = NULL
         WHERE workspace_id = $1 AND user_id IS DISTINCT FROM $2
         RETURNING plan_code",
    )
    .bind(workspace_id)
    .bind(keep)
    .fetch_all(&mut **tx)
    .await?;
    Ok(plans.into_iter().flatten().map(|_| workspace_id).collect())
}

async fn derive_plans(
    tx: &mut Transaction<'_, Postgres>,
    mut workspaces: Vec<Uuid>,
) -> Result<Changes> {
    // Always in the same order, so two of these can't deadlock.
    workspaces.sort_unstable();
    workspaces.dedup();
    let mut changes = Vec::new();
    for workspace_id in workspaces {
        let Some(before) = sqlx::query_scalar::<_, String>(
            "SELECT plan_code FROM workspaces WHERE id = $1 FOR UPDATE",
        )
        .bind(workspace_id)
        .fetch_optional(&mut **tx)
        .await?
        else {
            continue;
        };
        let after = set_plan_from_billing(tx, workspace_id, &before).await?;
        let change = PlanChange { before, after };
        if change.changed() {
            changes.push((workspace_id, change));
        }
    }
    Ok(changes)
}
