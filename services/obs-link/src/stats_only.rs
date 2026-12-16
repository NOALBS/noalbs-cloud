//! Stream server stats while no OBS is connected. A switcher's servers are
//! normally polled by its OBS connection ([`crate::switcher`]). Without one,
//! the API (an open live feed) and chat (`!bitrate`) ask on
//! [`live::stats_demand_subject`], and one obs-link replica polls the servers
//! and publishes the same [`live::StatsSample`]s: nothing is switched or
//! recorded. It stops [`live::STATS_DEMAND_TTL`] after the last request, or
//! when an OBS connects and takes the polling over.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use async_nats::jetstream::kv;
use chrono::Utc;
use futures_util::StreamExt;
use live::coordination::Lease;
use tokio::sync::{mpsc, watch};
use tracing::Instrument as _;
use uuid::Uuid;

use crate::{
    error::{Error, Result},
    stream_servers as ss,
    switcher::{self, Triggers},
};

const RESUBSCRIBE: Duration = Duration::from_secs(5);
/// Renew the lease and re-read the servers every this many ticks (seconds).
const RENEW_TICKS: u32 = 5;

pub struct Deps {
    pub nats: async_nats::Client,
    pub connections: live::Connections,
    /// [`live::OWNERS_BUCKET`]: one replica polls a switcher at a time.
    pub owners: kv::Store,
    /// [`live::STATUS_BUCKET`]: says whether an OBS is connected.
    pub status: kv::Store,
    pub db: db::DbPool,
    pub fetching: ss::Fetching,
}

struct Poller {
    wanted: watch::Sender<Instant>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Tasks(Vec<tokio::task::JoinHandle<()>>);

impl Drop for Tasks {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

/// Follows the requests of every switcher until aborted.
pub async fn run(deps: Deps) {
    let deps = Arc::new(deps);
    loop {
        match deps.nats.subscribe(live::STATS_DEMAND_SUBJECTS).await {
            Ok(mut demands) => {
                let mut pollers: HashMap<Uuid, Poller> = HashMap::new();
                while let Some(message) = demands.next().await {
                    let Some(switcher_id) = live::stats_demand_switcher(&message.subject) else {
                        continue;
                    };
                    pollers.retain(|_, poller| !poller.task.is_finished());
                    if let Some(poller) = pollers.get(&switcher_id) {
                        poller.wanted.send_replace(Instant::now());
                        continue;
                    }
                    let (wanted, wanted_rx) = watch::channel(Instant::now());
                    let span = tracing::info_span!(
                        target: telemetry::SCOPE,
                        "stats_only",
                        switcher.id = %switcher_id,
                    );
                    let task =
                        tokio::spawn(poll(deps.clone(), switcher_id, wanted_rx).instrument(span));
                    pollers.insert(switcher_id, Poller { wanted, task });
                }
            }
            Err(error) => tracing::warn!(%error, "Couldn't follow requests for stats"),
        }
        tokio::time::sleep(RESUBSCRIBE).await;
    }
}

async fn poll(deps: Arc<Deps>, switcher_id: Uuid, wanted: watch::Receiver<Instant>) {
    if obs_connected(&deps, switcher_id).await {
        return;
    }
    // On a NATS shared with another environment the switcher may not be ours:
    // leave it to a replica that knows it.
    if !matches!(db::switchers::get(&deps.db, switcher_id).await, Ok(Some(_))) {
        return;
    }
    let holder = std::env::var("HOSTNAME").unwrap_or_default();
    let key = live::stats_owner_key(switcher_id);
    let mut lease = match Lease::acquire(&deps.owners, &key, &holder).await {
        Ok(Some(lease)) => lease,
        // Another replica polls it.
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(%error, "Couldn't claim a switcher's stats");
            return;
        }
    };
    tracing::info!("Polling stream servers without an OBS");
    match hold(&deps, switcher_id, wanted, &mut lease).await {
        Ok(why) => tracing::info!(why, "Stopped polling stream servers without an OBS"),
        Err(error) => tracing::warn!(%error, "Polling stream servers without an OBS failed"),
    }
    lease.release().await;
}

async fn obs_connected(deps: &Deps, switcher_id: Uuid) -> bool {
    match deps.status.get(live::status_key(switcher_id)).await {
        Ok(status) => live::stats_come_with_obs(status.as_deref()),
        Err(error) => {
            tracing::debug!(%error, "Couldn't read the switcher status");
            false
        }
    }
}

/// Polls until it should stop; returns why.
async fn hold(
    deps: &Deps,
    switcher_id: Uuid,
    wanted: watch::Receiver<Instant>,
    lease: &mut Lease,
) -> Result<&'static str> {
    let mut connections = deps.connections.clone();
    connections.borrow_and_update();
    let mut config = deps
        .nats
        .subscribe(live::config_subject(switcher_id))
        .await
        .map_err(|error| Error::Nats(error.to_string()))?;

    loop {
        let Some(settings) = db::switchers::get(&deps.db, switcher_id).await? else {
            return Ok("the switcher is gone");
        };
        if db::switchers::is_paused(&deps.db, switcher_id).await? {
            return Ok("the switcher is paused");
        }
        let servers = db::stream_servers::for_switching(&deps.db, switcher_id).await?;
        if servers.is_empty() {
            return Ok("there are no stream servers");
        }
        let (stats_tx, mut stats_rx) = mpsc::unbounded_channel();
        let _tasks = Tasks(ss::spawn_all(
            &servers,
            Triggers::of(&settings),
            &deps.fetching,
            &stats_tx,
        ));
        let mut stats = HashMap::new();
        let started = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ticks: u32 = 0;

        loop {
            tokio::select! {
                Some(reading) = stats_rx.recv() => {
                    stats.insert(reading.stream_server_id, reading);
                }
                Some(_) = config.next() => break,
                _ = connections.changed() => return Ok("NATS reconnected"),
                _ = tick.tick() => {
                    ticks = ticks.wrapping_add(1);
                    if wanted.borrow().elapsed() >= live::STATS_DEMAND_TTL {
                        return Ok("nobody is watching");
                    }
                    if ticks.is_multiple_of(RENEW_TICKS) {
                        if !lease.renew().await {
                            return Ok("the lease was lost");
                        }
                        // Linked feeds can change without a config notification.
                        if db::stream_servers::for_switching(&deps.db, switcher_id).await? != servers {
                            break;
                        }
                    }
                    if obs_connected(deps, switcher_id).await {
                        return Ok("an OBS connected");
                    }
                    let now = Utc::now();
                    let fresh = switcher::fresh_stats(&stats, now);
                    if fresh.len() < servers.len() && started.elapsed() < switcher::WARM_UP {
                        continue;
                    }
                    let sample = switcher::stats_sample(now, &servers, &fresh);
                    switcher::publish_stats(&deps.nats, switcher_id, &sample).await;
                }
            }
        }
    }
}
