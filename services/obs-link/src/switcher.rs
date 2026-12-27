//! One switcher while its OBS is connected: polls the stream servers, decides
//! which scene should be on air (see [`crate::decide`]), switches OBS, and
//! publishes live status, stats and activity.

use std::{
    collections::{BTreeSet, HashMap},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use async_nats::jetstream::kv::{self, CreateErrorKind};
use chrono::Utc;
use db::stream_servers::{self, StreamServer};
use futures_util::{StreamExt, stream};
use live::{
    BelaboxAction, BelaboxCommand, BelaboxRefusal, EventDetail, FeedState, Intent, IntentAction,
    MoblinAction, MoblinCommand, MoblinRefusal, MoblinReply, ObsFrames, SceneRef, ServerSample,
    StatsSample, SwitchReason,
};
use obs_actions::{ObsClient, types::Event};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    app,
    attribution::{Attribution, SceneChange, SharedAttribution},
    belabox,
    decide::{self, Memory, Observation, Reading, RoleScenes, Stop},
    error::{Error, Result},
    history::{Flush, Recorder},
    source_swap::{SourceSwap, Turn},
    status::StatusHandle,
    stream_servers as ss,
};

/// Stats older than this don't count.
pub const STATS_FRESH_FOR: chrono::TimeDelta = chrono::TimeDelta::seconds(5);
/// After (re)starting, wait this long for every server's first reading before
/// publishing stats or a feed state, so a settings save doesn't flash "offline".
pub const WARM_UP: Duration = Duration::from_secs(3);
/// Re-read the scene list every this many ticks, in case names changed.
const SCENE_REFRESH_TICKS: u32 = 30;
const AITUM_START_CONFIRMATION_WINDOW: Duration = Duration::from_secs(60);
/// How long starting or stopping Moblin with the stream may take.
const MOBLIN_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The triggers for switching based on stream server stats
#[derive(Debug, Clone)]
pub struct Triggers {
    pub low: Option<u32>,
    pub offline: Option<u32>,
    pub rtt: Option<u32>,
    pub rtt_offline: Option<u32>,
}

impl Triggers {
    pub fn of(settings: &db::switchers::Switcher) -> Self {
        Self {
            low: enabled_trigger(settings.trigger_low),
            offline: enabled_trigger(settings.trigger_offline),
            rtt: enabled_trigger(settings.trigger_rtt),
            rtt_offline: enabled_trigger(settings.trigger_rtt_offline),
        }
    }
}

/// The readings recent enough to count ([`STATS_FRESH_FOR`]).
pub fn fresh_stats(
    stats: &HashMap<Uuid, ss::StreamServerStats>,
    now: chrono::DateTime<Utc>,
) -> HashMap<Uuid, &ss::StreamServerStats> {
    stats
        .iter()
        .filter(|(_, stats)| now - stats.timestamp < STATS_FRESH_FOR)
        .map(|(id, stats)| (*id, stats))
        .collect()
}

/// What the dashboard shows for every server: its fresh reading, or offline.
pub fn stats_sample(
    now: chrono::DateTime<Utc>,
    servers: &[StreamServer],
    fresh: &HashMap<Uuid, &ss::StreamServerStats>,
) -> StatsSample {
    StatsSample {
        at: now,
        servers: servers
            .iter()
            .map(|server| match fresh.get(&server.id) {
                Some(stats) => ServerSample {
                    server_id: server.id,
                    bitrate: stats.bitrate,
                    rtt: stats.rtt,
                    state: reading_state(stats.switch_type.reading()),
                },
                None => ServerSample {
                    server_id: server.id,
                    bitrate: 0,
                    rtt: None,
                    state: FeedState::Offline,
                },
            })
            .collect(),
    }
}

pub async fn publish_stats(nats: &async_nats::Client, switcher_id: Uuid, sample: &StatsSample) {
    if sample.servers.is_empty() {
        return;
    }
    match serde_json::to_vec(sample) {
        Ok(payload) => {
            // A plain publish: the stats stream stores it all the same, and
            // the check doesn't depend on JetStream acknowledging it.
            let subject = live::stats_subject(switcher_id);
            if let Err(error) = nats.publish(subject, payload.into()).await {
                tracing::warn!(%error, "Failed to publish stats");
            }
        }
        Err(error) => tracing::warn!(%error, "Failed to serialize stats"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchType {
    Normal,
    Low,
    Previous,
    Offline,
}

impl SwitchType {
    fn reading(&self) -> Reading {
        match self {
            Self::Normal => Reading::Live,
            Self::Low => Reading::Low,
            Self::Offline => Reading::Offline,
            Self::Previous => Reading::Previous,
        }
    }
}

fn reading_state(reading: Reading) -> FeedState {
    match reading {
        Reading::Live => FeedState::Live,
        Reading::Low => FeedState::Low,
        Reading::Offline | Reading::Previous => FeedState::Offline,
    }
}

/// What a running switcher needs from its connection.
#[derive(Clone)]
pub struct Deps {
    pub lost: tokio::sync::watch::Receiver<bool>,
    pub switcher_id: Uuid,
    pub db: db::DbPool,
    pub nats: async_nats::Client,
    pub reqwest: reqwest::Client,
    /// See `Config::allow_private_stats_urls`.
    pub allow_private_stats_urls: bool,
    pub status: StatusHandle,
    pub inner_comm: mpsc::UnboundedSender<app::InnerCommMessage>,
    /// Kept by the connection, so it survives switcher restarts.
    pub attribution: SharedAttribution,
    /// The recording's current pause was made by "only record on these scenes", so
    /// only we undo it. Kept by the connection like `attribution`: a settings save
    /// restarts the switcher, which must still be able to undo its own pause.
    pub paused_by_scene_control: Arc<AtomicBool>,
    /// The scene on air when the last run stopped, if it owned it, and its role.
    /// Kept by the connection: a config change (e.g. turning a server combination
    /// off) restarts the switcher, which must still be able to leave that scene.
    pub handover: Arc<std::sync::Mutex<Option<(Uuid, FeedState)>>>,
    /// The server swapped sources play for. Kept like `handover`, so a settings
    /// save doesn't make them wait or change.
    pub source_turn: Arc<tokio::sync::Mutex<Turn>>,
    /// Survives a switcher restart or an OBS reconnect within this relay session.
    pub aitum_follow: Arc<tokio::sync::Mutex<AitumFollow>>,
    /// Decrypts stream server secrets (e.g. a MediaMTX password).
    pub data_key: common::crypto::DataKey,
    /// The BELABOX Cloud link, when the switcher has a remote key.
    pub belabox: Option<belabox::Handle>,
    /// The action-claims bucket ([`live::ACTIONS_BUCKET`]): a stream action
    /// the API or chat dispatched holds `stream.<switcher ID>` until OBS
    /// reports the change, and our own stream stops must not interleave.
    pub actions: kv::Store,
}

#[derive(Default)]
pub struct AitumFollow {
    active: BTreeSet<String>,
    pending: HashMap<String, Instant>,
    late: HashMap<String, Instant>,
    main_active: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainStream {
    Idle,
    Live,
    Stopped,
}

impl MainStream {
    fn observed(active: bool) -> Self {
        if active { Self::Live } else { Self::Idle }
    }

    fn transition(was_active: bool, active: bool) -> Self {
        if was_active && !active {
            Self::Stopped
        } else {
            Self::observed(active)
        }
    }
}

impl AitumFollow {
    fn changes(&self, desired: &BTreeSet<String>) -> Vec<(String, bool)> {
        self.active
            .difference(desired)
            .map(|name| (name.clone(), false))
            .chain(
                desired
                    .difference(&self.active)
                    .map(|name| (name.clone(), true)),
            )
            .collect()
    }
}

struct Runtime {
    deps: Deps,
    obs: ObsClient<InnerCommSender>,
    settings: db::switchers::Switcher,
    servers: Vec<StreamServer>,
    config: decide::Config,
    memory: Memory,
    stats: HashMap<Uuid, ss::StreamServerStats>,
    scene_names: HashMap<Uuid, String>,
    current_scene: Option<SceneRef>,
    streaming: bool,
    recording: bool,
    recording_paused: bool,
    source_swap: SourceSwap,
    server_tasks: Vec<tokio::task::JoinHandle<()>>,
    /// Detached timeout stops ([`Self::stop_for_timeout`]), so a restart
    /// cancels one still waiting for its claim.
    stop_tasks: Vec<tokio::task::JoinHandle<()>>,
    started: Instant,
    /// Stream history, while streaming.
    recorder: Option<Recorder>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        for task in self.server_tasks.iter().chain(&self.stop_tasks) {
            task.abort();
        }
        // A restart or OBS going away mid-bucket: write what we have. The next
        // run's writes to the same bucket merge with it.
        if let Some(flush) = self.recorder.as_mut().and_then(Recorder::take)
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let db = self.deps.db.clone();
            handle.spawn(async move { flush.write(&db).await });
        }
    }
}

/// Runs until OBS disconnects (`obs_events` closes) or an error occurs.
pub async fn run(deps: Deps, obs_events: &mut mpsc::UnboundedReceiver<Event>) -> Result<()> {
    while run_until_config_change(deps.clone(), obs_events).await? {}
    Ok(())
}

/// Returns true when a periodic server revalidation requests an immediate reload.
async fn run_until_config_change(
    deps: Deps,
    obs_events: &mut mpsc::UnboundedReceiver<Event>,
) -> Result<bool> {
    let switcher_id = deps.switcher_id;
    let settings = db::switchers::get(&deps.db, switcher_id)
        .await?
        .ok_or(Error::SwitcherGone)?;
    let servers = stream_servers::for_switching(&deps.db, switcher_id).await?;
    // The normal path is a NATS config notification. Check cached grants more
    // often so a missed notification cannot keep an invalid linked poller alive.
    let has_linked = servers
        .iter()
        .any(|server| server.shared_from_feed_id.is_some());
    let revalidate_ticks = if has_linked { 5 } else { SCENE_REFRESH_TICKS };
    let rules = db::scene_rules::by_switcher_id(&deps.db, switcher_id).await?;

    let mut runtime = Runtime {
        obs: ObsClient::new(InnerCommSender(deps.inner_comm.clone()), switcher_id),
        config: decide_config(&settings, &servers, &rules),
        memory: match deps
            .handover
            .lock()
            .ok()
            // Read, not taken: if this run fails before its first check (e.g.
            // reading OBS times out), the next one still needs it. Each check
            // replaces it.
            .and_then(|handover| *handover)
        {
            Some((scene, role)) => Memory::handed_over(scene, role),
            None => Memory::default(),
        },
        stats: HashMap::new(),
        scene_names: HashMap::new(),
        current_scene: None,
        streaming: false,
        recording: false,
        recording_paused: false,
        source_swap: SourceSwap::default(),
        server_tasks: Vec::new(),
        stop_tasks: Vec::new(),
        started: Instant::now(),
        recorder: None,
        settings,
        servers,
        deps,
    };

    runtime.sync_from_obs().await?;
    runtime.reload_sources().await;

    let (stats_tx, mut stats_rx) = mpsc::unbounded_channel();
    runtime.spawn_server_tasks(&stats_tx);

    let mut tick = tokio::time::interval(Duration::from_secs(1));
    // A check that took long (OBS answering slowly) isn't followed at once by
    // the ones it held up: each would count towards `retry_attempts` and
    // publish another sample, with nothing new to look at.
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ticks: u32 = 0;

    loop {
        tokio::select! {
            Some(stats) = stats_rx.recv() => {
                runtime.stats.insert(stats.stream_server_id, stats);
            }
            event = obs_events.recv() => match event {
                Some(event) => runtime.on_obs_event(event).await,
                None => return Ok(false),
            },
            _ = tick.tick() => {
                ticks = ticks.wrapping_add(1);
                if ticks.is_multiple_of(revalidate_ticks) {
                    match stream_servers::for_switching(&runtime.deps.db, switcher_id).await {
                        Ok(current) if current != runtime.servers => return Ok(true),
                        Err(error) if has_linked => return Err(error.into()),
                        Err(error) => tracing::warn!(%error, "Couldn't revalidate stream servers"),
                        Ok(_) => {}
                    }
                }
                // An ended share or changed address isn't always announced.
                let source_ticks = if runtime.source_swap.is_empty() { SCENE_REFRESH_TICKS } else { 5 };
                if ticks.is_multiple_of(source_ticks) {
                    runtime.reload_sources().await;
                }
                if ticks.is_multiple_of(SCENE_REFRESH_TICKS) {
                    match runtime.refresh_scenes().await {
                        Ok(()) => runtime.reconcile_scene_recording().await,
                        Err(error) => tracing::debug!(%error, "Couldn't refresh the scene list"),
                    }
                    if runtime.settings.aitum_enabled {
                        // Recover a missed stop before reconciling Aitum outputs.
                        // Starts still wait for OBS's confirmed STARTED event.
                        match runtime.obs.stream_status().await {
                            Ok(status) if !status.output_active && runtime.streaming => {
                                runtime.on_stream(false).await;
                            }
                            Ok(status) if status.output_active == runtime.streaming => {
                                runtime.sync_aitum(MainStream::observed(runtime.streaming)).await;
                            }
                            Ok(_) => {}
                            Err(error) => tracing::debug!(%error, "Couldn't read main stream status for Aitum"),
                        }
                    } else {
                        runtime.sync_aitum(MainStream::observed(runtime.streaming)).await;
                    }
                } else if !runtime.streaming && runtime.settings.aitum_enabled {
                    let mut follow = runtime.deps.aitum_follow.lock().await;
                    if follow.has_late_suite_start() {
                        follow.sync(MainStream::Idle, true, &[], &runtime.obs).await;
                    }
                }
                runtime.on_tick().await;
            }
        }
    }
}

fn decide_config(
    settings: &db::switchers::Switcher,
    servers: &[StreamServer],
    rules: &[db::scene_rules::SceneRule],
) -> decide::Config {
    decide::Config {
        auto_switch: settings.bitrate_switcher_enabled,
        only_while_streaming: settings.only_switch_when_streaming,
        instant_recover: settings.instantly_switch_on_recover,
        retry_attempts: u32::try_from(settings.retry_attempts).unwrap_or(0),
        scenes: RoleScenes {
            live: settings.scene_live,
            low: settings.scene_low,
            offline: settings.scene_offline,
        },
        starting: settings.scene_starting,
        switch_to_live: settings.switch_to_live,
        // Already in priority order.
        servers: servers
            .iter()
            .map(|server| decide::Server {
                id: server.id,
                overrides: RoleScenes {
                    live: server.override_scene_live,
                    low: server.override_scene_low,
                    offline: server.override_scene_offline,
                },
                instant_degrade: ss::pushes_stats(server.kind),
                delay_live_recovery: ss::pushes_stats(server.kind),
            })
            .collect(),
        // Already in order. A rule with a disabled server never matches (that
        // server has no feed), so it's left out.
        rules: rules
            .iter()
            .filter(|rule| {
                rule.enabled
                    && rule
                        .server_ids
                        .iter()
                        .all(|id| servers.iter().any(|server| server.id == *id))
            })
            .map(|rule| decide::Rule {
                id: rule.id,
                servers: rule.server_ids.clone(),
                scenes: RoleScenes {
                    live: rule.scene_live,
                    low: rule.scene_low,
                    offline: rule.scene_offline,
                },
            })
            .collect(),
        offline_timeout: timeout_duration(settings.offline_timeout),
        ending: settings.scene_ending,
        ending_timeout: timeout_duration(settings.ending_timeout),
    }
}

/// A timeout setting in minutes, if on.
fn timeout_minutes(setting: Option<i32>) -> Option<u32> {
    setting
        .and_then(|minutes| u32::try_from(minutes).ok())
        .filter(|minutes| *minutes > 0)
}

fn timeout_duration(setting: Option<i32>) -> Option<Duration> {
    timeout_minutes(setting).map(|minutes| Duration::from_secs(u64::from(minutes) * 60))
}

/// When an output started, from how long OBS says it has been running.
fn started_at(active: bool, duration_ms: u32) -> Option<chrono::DateTime<Utc>> {
    active.then(|| Utc::now() - chrono::TimeDelta::milliseconds(i64::from(duration_ms)))
}

impl Runtime {
    fn id(&self) -> Uuid {
        self.deps.switcher_id
    }

    /// Reads the current stream, recording and scene state from OBS.
    async fn sync_from_obs(&mut self) -> Result<()> {
        let stream = self.obs.stream_status().await?;
        let record = self.obs.recording_status().await?;
        self.refresh_scenes().await?;
        self.streaming = stream.output_active;
        self.recording = record.output_active;
        self.recording_paused = record.output_paused;

        {
            let mut follow = self.deps.aitum_follow.lock().await;
            let before = if self.settings.aitum_enabled
                && !self.streaming
                && follow.main_active.is_none()
            {
                match db::streams::open(&self.deps.db, self.id()).await {
                    Ok(stream) => stream.is_some(),
                    Err(error) => {
                        tracing::warn!(%error, "Couldn't check the last main stream state for Aitum");
                        false
                    }
                }
            } else {
                false
            };
            let main = follow.reconnect(self.streaming, before);
            follow
                .sync(
                    main,
                    self.settings.aitum_enabled,
                    &self.settings.aitum_destinations,
                    &self.obs,
                )
                .await;
        }

        // Pick up the stream OBS is running (after a restart or reconnect), or
        // end one that stopped while we weren't watching.
        match started_at(stream.output_active, stream.output_duration) {
            Some(started) => self.begin_history(started, true).await,
            None => {
                if let Err(error) = db::streams::end_open(&self.deps.db, self.id(), None).await {
                    tracing::warn!(%error, "Couldn't end the stream in history");
                }
            }
        }

        self.reconcile_scene_recording().await;

        let auto_switch = self.settings.bitrate_switcher_enabled;
        let current_scene = self.current_scene.clone();
        let stream_started_at = started_at(stream.output_active, stream.output_duration);
        let frames = match stream_started_at {
            Some(_) => self.frames().await,
            None => None,
        };
        self.deps.status.update(|status| {
            // Keep the counters from the start of this same stream (a restart of
            // the switcher mid-stream); otherwise count from now, like NOALBS.
            let same_stream = match (status.stream_started_at, stream_started_at) {
                (Some(before), Some(now)) => (now - before).abs() < chrono::TimeDelta::seconds(5),
                _ => false,
            };
            status.stream_frames = match stream_started_at {
                Some(_) if same_stream => status.stream_frames.or(frames),
                Some(_) => frames,
                None => None,
            };
            status.obs_connected = true;
            status.streaming = stream.output_active;
            status.stream_started_at = stream_started_at;
            status.recording = record.output_active;
            status.recording_paused = record.output_paused;
            status.recording_started_at = started_at(record.output_active, record.output_duration);
            status.current_scene = current_scene;
            status.auto_switch = auto_switch;
        });
        Ok(())
    }

    async fn refresh_scenes(&mut self) -> Result<()> {
        let list = self.obs.scene_list().await?;
        self.scene_names = list
            .scenes
            .iter()
            .filter_map(|scene| {
                scene
                    .scene_uuid
                    .map(|uuid| (uuid, scene.scene_name.clone()))
            })
            .collect();
        let current = SceneRef {
            uuid: list.current_program_scene_uuid,
            name: list.current_program_scene_name,
        };
        self.attribution().scene_seen(current.uuid, &current.name);
        if self.current_scene.as_ref() != Some(&current) {
            self.current_scene = Some(current.clone());
            self.deps
                .status
                .update(|status| status.current_scene = Some(current));
        }
        Ok(())
    }

    fn scene_name(&self, uuid: Uuid) -> String {
        self.scene_names
            .get(&uuid)
            .cloned()
            .unwrap_or_else(|| uuid.to_string())
    }

    async fn reload_sources(&mut self) {
        let switcher = self.id();
        if let Err(error) = self.source_swap.reload(&self.deps.db, switcher).await {
            tracing::warn!(%error, "Couldn't read which feeds play in which sources");
        }
    }

    fn spawn_server_tasks(&mut self, stats_tx: &mpsc::UnboundedSender<ss::StreamServerStats>) {
        self.server_tasks = ss::spawn_all(
            &self.servers,
            Triggers::of(&self.settings),
            &ss::Fetching {
                reqwest: self.deps.reqwest.clone(),
                data_key: self.deps.data_key.clone(),
                allow_private: self.deps.allow_private_stats_urls,
            },
            stats_tx,
        );
    }

    /// Once a second: publish stats, decide, and switch if needed.
    async fn on_tick(&mut self) {
        let now = Utc::now();
        let fresh = fresh_stats(&self.stats, now);
        if fresh.len() < self.servers.len() && self.started.elapsed() < WARM_UP {
            return;
        }
        let readings: HashMap<Uuid, Reading> = fresh
            .iter()
            .map(|(id, stats)| (*id, stats.switch_type.reading()))
            .collect();

        let sample = stats_sample(now, &self.servers, &fresh);
        publish_stats(&self.deps.nats, self.id(), &sample).await;
        let raw: HashMap<Uuid, Arc<serde_json::Value>> = if self.recorder.is_some() {
            self.servers
                .iter()
                .filter(|server| server.shared_from_feed_id.is_none())
                .filter_map(|server| {
                    let stats = fresh.get(&server.id)?;
                    (!stats.raw_stats.is_null()).then(|| (server.id, stats.raw_stats.clone()))
                })
                .collect()
        } else {
            HashMap::new()
        };

        let observation = Observation {
            now: Instant::now(),
            streaming: self.streaming,
            recording: self.recording,
            current_scene: self.current_scene.as_ref().and_then(|scene| scene.uuid),
            readings: &readings,
        };
        let outcome = decide::decide(&self.config, &observation, &mut self.memory);
        // Kept current every check (not when this run is dropped: an aborted run
        // can drop after the next one starts), so the next run can leave the
        // scene on air even if a config change takes it out of the config.
        let owned = observation.current_scene.and_then(|scene| {
            decide::owned_role(&self.config, &self.memory, scene).map(|role| (scene, role))
        });
        if let Ok(mut handover) = self.deps.handover.lock() {
            *handover = owned;
        }
        self.deps.status.update(|status| {
            status.state = outcome.state;
            status.active_server_id = outcome.active_server;
            status.active_scene_rule_id = outcome.active_rule;
        });
        if self.streaming
            && let Some(flush) = self
                .recorder
                .as_mut()
                .and_then(|recorder| recorder.add(&sample, &raw, outcome.state))
        {
            self.write_history(flush);
        }

        // Before the scene, so it doesn't come on air with the previous video.
        self.source_swap
            .on_tick(
                &mut *self.deps.source_turn.lock().await,
                &self.config,
                self.streaming,
                &readings,
                outcome.switch_to.is_some(),
                (
                    &self.deps.db,
                    &self.deps.data_key,
                    &self.obs,
                    self.deps.switcher_id,
                ),
            )
            .await;

        if let Some(target) = outcome.switch_to {
            let cause = outcome.active_server.and_then(|id| {
                let server = self.servers.iter().find(|server| server.id == id)?;
                let numbers = sample.servers.iter().find(|s| s.server_id == id)?;
                Some((server.name.clone(), numbers.bitrate, numbers.rtt))
            });
            self.switch_to(target, cause).await;
        }
        if let Some(stop) = outcome.stop {
            self.stop_for_timeout(stop);
        }
    }

    /// The feed has been gone for the offline timeout, or the Ending scene on
    /// for the ending timeout: stop the stream (and, through
    /// [`Self::on_stream`], whatever follows it). Chat hears about it from the
    /// `OfflineTimeout` / `EndingTimeout` event.
    ///
    /// Runs detached: a stream action the API or chat dispatched may still
    /// hold the claim (a start keeps it until OBS reports streaming), and
    /// stopping on top of it can crash the output mid-handshake. Waiting it
    /// out inside the check would stall OBS event processing — the very
    /// events that free the claim — so the stop waits off the loop, and the
    /// claim is taken before the intent is added: a skipped stop leaves
    /// nothing to take back (and `take_intent` could have matched the
    /// in-flight action's own intent).
    fn stop_for_timeout(&mut self, stop: Stop) {
        let (minutes, by, event): (_, _, fn(u32) -> EventDetail) = match stop {
            Stop::OfflineTimeout => (
                timeout_minutes(self.settings.offline_timeout),
                "the offline timeout",
                |minutes| EventDetail::OfflineTimeout { minutes },
            ),
            Stop::EndingTimeout => (
                timeout_minutes(self.settings.ending_timeout),
                "the ending timeout",
                |minutes| EventDetail::EndingTimeout { minutes },
            ),
        };
        let Some(minutes) = minutes else {
            return;
        };
        tracing::info!(minutes, ?stop, "Timeout reached, stopping the stream");
        let deps = self.deps.clone();
        let obs = self.obs.clone();
        self.stop_tasks.push(crate::spawn(async move {
            // `timed_out` already restarted the countdown, so waiting out a
            // held claim (it lapses at `live::ACTION_CLAIM_TTL`) is better than
            // skipping and leaving dead air for a whole extra timeout.
            let key = format!("stream.{}", deps.switcher_id);
            let deadline = Instant::now() + live::ACTION_CLAIM_TTL * 2;
            let revision = loop {
                match deps.actions.create(&key, "".into()).await {
                    Ok(revision) => break Some(revision),
                    Err(error) if error.kind() == CreateErrorKind::AlreadyExists => {
                        if Instant::now() >= deadline {
                            tracing::info!(
                                ?stop,
                                "Timeout stop skipped: a stream action is still running"
                            );
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Couldn't claim the stream action; stopping anyway");
                        break None;
                    }
                }
            };
            let action = IntentAction::Stream { active: false };
            deps.attribution
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .add_intent(Intent {
                    action: action.clone(),
                    by: by.into(),
                    picked: false,
                });
            match obs.stream(false).await {
                Ok(()) => {
                    if let Err(error) =
                        live::record_event(&deps.db, &deps.nats, deps.switcher_id, event(minutes))
                            .await
                    {
                        tracing::warn!(%error, "Failed to record switcher event");
                    }
                }
                Err(error) => {
                    deps.attribution
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take_intent(&action);
                    tracing::warn!(%error, ?stop, "Couldn't stop the stream for the timeout");
                }
            }
            if let Some(revision) = revision
                && let Err(error) = deps
                    .actions
                    .delete_expect_revision(key, Some(revision))
                    .await
            {
                tracing::debug!(%error, "Claim already gone");
            }
        }));
    }

    /// Starts recording history for the stream that started at `started_at`:
    /// the stored one when `resume` (OBS was already streaming), else a new one.
    async fn begin_history(&mut self, started_at: chrono::DateTime<Utc>, resume: bool) {
        if let Some(flush) = self
            .recorder
            .take()
            .and_then(|mut recorder| recorder.take())
        {
            self.write_history(flush);
        }
        let db = &self.deps.db;
        let stream = if resume {
            db::streams::resume(db, self.id(), started_at).await
        } else {
            db::streams::start(db, self.id(), started_at).await
        };
        let stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "Couldn't start stream history");
                return;
            }
        };

        let sources: Vec<db::streams::Source> = self
            .servers
            .iter()
            .map(|server| db::streams::Source {
                server_id: server.id,
                name: server.name.clone(),
                kind: server.kind,
            })
            .collect();
        if let Err(error) = db::streams::upsert_sources(db, stream.id, &sources).await {
            tracing::warn!(%error, "Couldn't record the stream's servers");
        }
        self.recorder = Some(Recorder::new(stream.id));
    }

    /// Writes what's left of the recorded stream and ends it at `at`.
    fn end_history(&mut self, at: chrono::DateTime<Utc>) {
        let Some(mut recorder) = self.recorder.take() else {
            return;
        };
        let stream_id = recorder.stream_id();
        let flush = recorder.take();
        let db = self.deps.db.clone();
        // In order, so the last samples are in before it ends. By ID, so this
        // can't end a stream that starts meanwhile.
        crate::spawn(async move {
            if let Some(flush) = flush {
                flush.write(&db).await;
            }
            if let Err(error) = db::streams::end(&db, stream_id, at).await {
                tracing::warn!(%error, "Couldn't end the stream in history");
            }
        });
    }

    /// Writes finished buckets without holding up the tick.
    fn write_history(&self, flush: Flush) {
        let db = self.deps.db.clone();
        crate::spawn(async move { flush.write(&db).await });
    }

    /// Switches OBS to `target` automatically and logs why.
    async fn switch_to(&mut self, target: Uuid, cause: Option<(String, u32, Option<f64>)>) {
        let from = self.attribution().scene();
        let switched = self.obs.switch_scene_uuid(target).await;
        crate::metrics::SCENE_SWITCHES.add(1, &[crate::metrics::outcome(&switched)]);
        match switched {
            Ok(()) => {
                let to = self.scene_name(target);
                self.attribution().own_switch(target, &to);
                let (server, bitrate, rtt) = match cause {
                    Some((server, bitrate, rtt)) => (Some(server), Some(bitrate), rtt),
                    None => (None, None, None),
                };
                self.record(EventDetail::SceneSwitched {
                    from,
                    to,
                    reason: SwitchReason::Auto,
                    by: None,
                    server,
                    bitrate,
                    rtt,
                    picked: false,
                })
                .await;
            }
            Err(error) => tracing::warn!(%error, %target, "Automatic scene switch failed"),
        }
    }

    /// Make recording match the scene allow-list without ever resuming a pause
    /// that was already present when NOALBS got involved.
    async fn reconcile_scene_recording(&mut self) {
        let scene = self.current_scene.as_ref().and_then(|scene| scene.uuid);
        match recording_scene_action(
            self.recording,
            self.recording_paused,
            self.paused_by_scene_control(),
            scene,
            &self.settings.recording_scene_ids,
        ) {
            Some(RecordingSceneAction::Pause) => self.set_scene_control_pause(true).await,
            Some(RecordingSceneAction::Resume) => self.set_scene_control_pause(false).await,
            Some(RecordingSceneAction::ClearOwnership) => self.set_paused_by_scene_control(false),
            None => {}
        }
    }

    fn paused_by_scene_control(&self) -> bool {
        self.deps.paused_by_scene_control.load(Ordering::Relaxed)
    }

    fn set_paused_by_scene_control(&self, owned: bool) {
        self.deps
            .paused_by_scene_control
            .store(owned, Ordering::Relaxed);
    }

    async fn set_scene_control_pause(&mut self, pause: bool) {
        let scene = self
            .current_scene
            .as_ref()
            .map(|scene| scene.name.clone())
            .unwrap_or_default();
        if let Err(error) = self.obs.pause_recording(pause).await {
            tracing::warn!(%error, "Couldn't change the recording state");
            let message = if pause {
                format!(
                    "Couldn't pause the recording on {scene}: {error}. Some recording formats can't be paused."
                )
            } else {
                format!("Couldn't resume the recording on {scene}: {error}")
            };
            self.record(EventDetail::RecordingSceneError { message })
                .await;
            return;
        }
        // OBS sends a matching event shortly afterwards. Update eagerly to
        // avoid issuing a duplicate command before it reaches us.
        self.recording_paused = pause;
        self.set_paused_by_scene_control(pause);
        self.deps
            .status
            .update(|status| status.recording_paused = pause);
        self.record(if pause {
            EventDetail::RecordingScenePaused { scene }
        } else {
            EventDetail::RecordingSceneResumed { scene }
        })
        .await;
    }

    async fn record(&self, detail: EventDetail) {
        if let Err(error) =
            live::record_event(&self.deps.db, &self.deps.nats, self.id(), detail).await
        {
            tracing::warn!(%error, "Failed to record switcher event");
        }
    }

    /// OBS's frame counters right now, to count a stream's dropped frames from.
    async fn frames(&self) -> Option<ObsFrames> {
        match self.obs.stats().await {
            Ok(stats) => Some(ObsFrames {
                render_total: stats.render_total_frames,
                render_skipped: stats.render_skipped_frames,
                output_total: stats.output_total_frames,
                output_skipped: stats.output_skipped_frames,
            }),
            Err(error) => {
                tracing::debug!(%error, "Couldn't read OBS's stats");
                None
            }
        }
    }

    fn attribution(&self) -> std::sync::MutexGuard<'_, Attribution> {
        self.deps
            .attribution
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Who asked for `action` from the dashboard, if someone did recently.
    fn take_intent(&self, action: &IntentAction) -> Option<String> {
        self.attribution().take_intent(action)
    }

    async fn on_obs_event(&mut self, event: Event) {
        match event {
            Event::StreamStateChanged(change) => match change.output_state.as_str() {
                "OBS_WEBSOCKET_OUTPUT_STARTED" => self.on_stream(true).await,
                "OBS_WEBSOCKET_OUTPUT_STOPPED" if self.streaming => self.on_stream(false).await,
                _ => {}
            },
            Event::RecordStateChanged(change) => match change.output_state.as_str() {
                "OBS_WEBSOCKET_OUTPUT_STARTED" => self.on_record(true).await,
                "OBS_WEBSOCKET_OUTPUT_STOPPED" => self.on_record(false).await,
                "OBS_WEBSOCKET_OUTPUT_PAUSED" => self.on_record_pause(true).await,
                "OBS_WEBSOCKET_OUTPUT_RESUMED" => self.on_record_pause(false).await,
                _ => {}
            },
            Event::CurrentProgramSceneChanged(change) => {
                self.on_scene(change.scene_uuid, change.scene_name).await;
            }
            Event::VendorEvent(event) => {
                if let Some(output) =
                    obs_actions::aitum::output_event(&event).filter(|output| output.active)
                {
                    let mut follow = self.deps.aitum_follow.lock().await;
                    follow
                        .on_output_started(
                            output,
                            self.streaming,
                            self.settings.aitum_enabled,
                            &self.obs,
                        )
                        .await;
                }
            }
            // Audio is relayed by the connection (`audio.rs`).
            Event::InputMuteStateChanged(_)
            | Event::InputVolumeChanged(_)
            | Event::InputVolumeMeters(_)
            | Event::Unknown => {}
        }
    }

    async fn on_stream(&mut self, active: bool) {
        let main = MainStream::transition(self.streaming, active);
        self.streaming = active;
        let frames = if active { self.frames().await } else { None };
        self.deps.status.update(|status| {
            status.streaming = active;
            status.stream_started_at = active.then(Utc::now);
            status.stream_frames = frames;
        });
        self.sync_aitum(main).await;
        if active {
            self.begin_history(Utc::now(), false).await;
        } else {
            self.end_history(Utc::now());
        }
        let by = self.take_intent(&IntentAction::Stream { active });
        self.record(if active {
            EventDetail::StreamStarted { by }
        } else {
            EventDetail::StreamStopped { by }
        })
        .await;

        if self.settings.record_while_streaming
            && self.recording != active
            && let Err(error) = self.obs.record(active).await
        {
            tracing::warn!(%error, "Couldn't start or stop the recording with the stream");
        }

        let follow = if active {
            self.settings.belabox_start_with_stream
        } else {
            self.settings.belabox_stop_with_stream
        };
        if follow {
            self.sync_belabox(active);
        }

        let follow = if active {
            self.settings.moblin_start_with_stream
        } else {
            self.settings.moblin_stop_with_stream
        };
        if follow && self.settings.moblin_password.is_some() {
            self.sync_moblin(active);
        }

        if active
            && self.settings.switch_to_starting
            && let Some(starting) = self.settings.scene_starting
        {
            self.switch_to(starting, None).await;
        }
    }

    async fn sync_aitum(&self, main: MainStream) {
        let mut follow = self.deps.aitum_follow.lock().await;
        follow
            .sync(
                main,
                self.settings.aitum_enabled,
                &self.settings.aitum_destinations,
                &self.obs,
            )
            .await;
    }
}

impl AitumFollow {
    fn reconnect(&self, active: bool, open_history: bool) -> MainStream {
        MainStream::transition(self.main_active.unwrap_or(open_history), active)
    }

    fn has_late_suite_start(&mut self) -> bool {
        self.expire_starts(Instant::now());
        self.late
            .keys()
            .any(|name| obs_actions::aitum::is_suite_output(name))
    }

    async fn on_output_started(
        &mut self,
        event: obs_actions::aitum::OutputEvent<'_>,
        streaming: bool,
        enabled: bool,
        obs: &ObsClient<InnerCommSender>,
    ) {
        let output = event.output_name();
        if event.confirmed {
            if streaming {
                self.pending.remove(&output);
            } else if enabled {
                self.stop_late(&output, obs).await;
            }
        } else if enabled && !streaming && self.late.contains_key(&output) {
            // Suite emits after requesting a start, not when the output becomes active.
            self.sync(MainStream::Idle, true, &[], obs).await;
        }
    }

    async fn stop_late(&mut self, output: &str, obs: &ObsClient<InnerCommSender>) {
        self.expire_starts(Instant::now());
        if !self.late.contains_key(output) {
            return;
        }
        match obs.stop_output(output).await {
            Ok(()) => {
                self.late.remove(output);
            }
            Err(error) => tracing::warn!(%error, output, "Couldn't stop late Aitum output"),
        }
    }

    fn expire_starts(&mut self, now: Instant) {
        self.pending.retain(|_, deadline| *deadline > now);
        self.late.retain(|_, deadline| *deadline > now);
    }

    async fn sync(
        &mut self,
        main: MainStream,
        enabled: bool,
        destinations: &[String],
        obs: &ObsClient<InnerCommSender>,
    ) {
        let live = matches!(main, MainStream::Live);
        if !enabled || (live && self.main_active != Some(true)) {
            self.pending.clear();
            self.late.clear();
        }
        self.main_active = Some(live);
        self.expire_starts(Instant::now());
        if !live {
            self.active.clear();
            let stopped = matches!(main, MainStream::Stopped);
            if stopped {
                self.late.extend(self.pending.drain());
            }
            if !enabled || (!stopped && self.late.is_empty()) {
                return;
            }
            let outputs = match obs.active_aitum_outputs().await {
                Ok(outputs) => outputs,
                Err(error) => {
                    tracing::warn!(%error, "Couldn't list active Aitum outputs");
                    return;
                }
            };
            self.expire_starts(Instant::now());
            let late = &self.late;
            let cleared: Vec<_> = stream::iter(outputs)
                .filter(|name| {
                    std::future::ready(
                        stopped
                            || late
                                .get(name)
                                .is_some_and(|deadline| *deadline > Instant::now()),
                    )
                })
                .map(|name| async move {
                    if let Err(error) = obs.stop_output(&name).await {
                        tracing::warn!(%error, %name, "Couldn't stop Aitum output");
                        None
                    } else {
                        Some(name)
                    }
                })
                .buffer_unordered(8)
                .filter_map(std::future::ready)
                .collect()
                .await;
            for output in cleared {
                self.late.remove(&output);
            }
            return;
        }
        let desired: BTreeSet<_> = if enabled {
            destinations.iter().cloned().collect()
        } else {
            BTreeSet::new()
        };
        let changes = self.changes(&desired);
        let active_outputs = if !self.pending.is_empty()
            || !self.late.is_empty()
            || changes.iter().any(|(_, active)| *active)
        {
            match obs.active_aitum_outputs().await {
                Ok(outputs) => outputs,
                Err(error) => {
                    tracing::warn!(%error, "Couldn't list active Aitum outputs");
                    return;
                }
            }
        } else {
            Vec::new()
        };
        for output in &active_outputs {
            self.pending.remove(output);
            self.late.remove(output);
        }
        if changes.is_empty() {
            return;
        }
        let outputs = match obs.aitum_destinations().await {
            Ok(outputs) => outputs,
            Err(error) => {
                tracing::warn!(%error, "Couldn't list Aitum destinations");
                return;
            }
        };
        let mut changes = stream::iter(changes)
            .map(|(name, active)| {
                let outputs = &outputs;
                let active_outputs = &active_outputs;
                async move {
                    let Some(destination) = obs_actions::aitum::find_destination(outputs, &name)
                        .filter(|output| output.name == name)
                    else {
                        tracing::warn!(%name, "Aitum destination missing or ambiguous");
                        let missing = !outputs.iter().any(|output| output.name == name);
                        return (!active && missing).then_some((name, active, None));
                    };
                    let output = destination.output_name();
                    if active && active_outputs.contains(&output) {
                        return Some((name, active, None));
                    }
                    let deadline = Instant::now() + AITUM_START_CONFIRMATION_WINDOW;
                    if let Err(error) = obs.aitum_stream(destination, active).await {
                        tracing::warn!(%error, %name, active, "Couldn't change Aitum destination");
                        return None;
                    }
                    Some((name, active, active.then_some((output, deadline))))
                }
            })
            .buffer_unordered(8);
        while let Some(change) = changes.next().await {
            if let Some((name, active, pending)) = change {
                if active {
                    self.active.insert(name);
                    if let Some((output, deadline)) = pending {
                        self.late.remove(&output);
                        self.pending.insert(output, deadline);
                    }
                } else {
                    self.active.remove(&name);
                }
            }
        }
    }
}

impl Runtime {
    /// Starts or stops BELABOX with the OBS stream (in the background: BELABOX
    /// Cloud may be slow). Failures show in the activity feed.
    fn sync_belabox(&mut self, active: bool) {
        let Some(belabox) = self.deps.belabox.clone() else {
            return;
        };
        if belabox.streaming() == active {
            return;
        }
        let (db, nats, switcher_id) = (self.deps.db.clone(), self.deps.nats.clone(), self.id());

        self.stop_tasks.retain(|task| !task.is_finished());
        self.stop_tasks.push(crate::ownership::spawn(
            self.deps.lost.clone(),
            async move {
                let command = BelaboxCommand {
                    action: if active {
                        BelaboxAction::Start
                    } else {
                        BelaboxAction::Stop
                    },
                    by: "the OBS stream".into(),
                };
                let refusal = match belabox.send(command).await {
                    Ok(())
                    | Err(BelaboxRefusal::AlreadyStreaming | BelaboxRefusal::NotStreaming) => {
                        return;
                    }
                    Err(refusal) => refusal,
                };
                let verb = if active { "start" } else { "stop" };
                let detail = EventDetail::BelaboxError {
                    message: format!("Couldn't {verb} BELABOX with the OBS stream: {refusal}"),
                };
                if let Err(error) = live::record_event(&db, &nats, switcher_id, detail).await {
                    tracing::warn!(%error, "Failed to record switcher event");
                }
            },
        ));
    }

    /// Starts or stops Moblin's stream with the OBS stream, through its
    /// connection (which may be on another obs-link). Failures show in the
    /// activity feed.
    fn sync_moblin(&mut self, active: bool) {
        let (db, nats, switcher_id) = (self.deps.db.clone(), self.deps.nats.clone(), self.id());

        self.stop_tasks.retain(|task| !task.is_finished());
        self.stop_tasks.push(crate::ownership::spawn(
            self.deps.lost.clone(),
            async move {
                let command = MoblinCommand {
                    action: MoblinAction::Stream { active },
                    by: "the OBS stream".into(),
                };
                let reply = match serde_json::to_vec(&command) {
                    Ok(payload) => tokio::time::timeout(
                        MOBLIN_REQUEST_TIMEOUT,
                        nats.request(live::moblin_request_subject(switcher_id), payload.into()),
                    )
                    .await
                    .map_err(|_| MoblinRefusal::Timeout)
                    .and_then(|reply| reply.map_err(|_| MoblinRefusal::NotConnected))
                    .and_then(|message| {
                        serde_json::from_slice::<MoblinReply>(&message.payload)
                            .unwrap_or(Err(MoblinRefusal::Failed))
                    }),
                    Err(_) => Err(MoblinRefusal::Failed),
                };
                let refusal = match reply {
                    Ok(()) | Err(MoblinRefusal::AlreadyStreaming | MoblinRefusal::NotStreaming) => {
                        return;
                    }
                    Err(refusal) => refusal,
                };
                let verb = if active { "start" } else { "stop" };
                let detail = EventDetail::MoblinError {
                    message: format!("Couldn't {verb} Moblin with the OBS stream: {refusal}"),
                };
                if let Err(error) = live::record_event(&db, &nats, switcher_id, detail).await {
                    tracing::warn!(%error, "Failed to record switcher event");
                }
            },
        ));
    }

    async fn on_record(&mut self, active: bool) {
        self.recording = active;
        self.recording_paused &= active;
        if !active {
            self.set_paused_by_scene_control(false);
        }
        self.deps.status.update(|status| {
            status.recording = active;
            status.recording_paused &= active;
            status.recording_started_at = active.then(Utc::now);
        });
        let by = self.take_intent(&IntentAction::Record { active });
        self.record(if active {
            EventDetail::RecordingStarted { by }
        } else {
            EventDetail::RecordingStopped { by }
        })
        .await;

        if active {
            self.reconcile_scene_recording().await;
        }
    }

    async fn on_record_pause(&mut self, paused: bool) {
        self.recording_paused = paused;
        self.deps.status.update(|status| {
            status.recording_paused = paused;
        });
        if !paused {
            self.reconcile_scene_recording().await;
        }
    }

    async fn on_scene(&mut self, uuid: Option<Uuid>, name: String) {
        let scene = SceneRef {
            uuid,
            name: name.clone(),
        };
        if let Some(uuid) = uuid {
            self.scene_names.insert(uuid, name.clone());
        }
        self.current_scene = Some(scene.clone());
        self.deps
            .status
            .update(|status| status.current_scene = Some(scene));

        self.reconcile_scene_recording().await;

        let change = self.attribution().scene_changed(uuid, &name);
        let SceneChange::Changed { from, by, picked } = change else {
            // A repeat, or our own switch coming back: nothing new to log.
            return;
        };
        self.record(EventDetail::SceneSwitched {
            from,
            to: name,
            reason: if by.is_some() {
                SwitchReason::Dashboard
            } else {
                SwitchReason::Obs
            },
            by,
            server: None,
            bitrate: None,
            rtt: None,
            picked,
        })
        .await;
    }
}

#[cfg(test)]
#[test]
fn aitum_reconciles_only_the_configured_destinations() {
    let enabled = BTreeSet::from(["Channel A".into(), "Channel B".into()]);
    let mut follow = AitumFollow::default();
    assert!(follow.changes(&BTreeSet::new()).is_empty());
    assert_eq!(
        follow.changes(&enabled),
        vec![("Channel A".into(), true), ("Channel B".into(), true)]
    );
    follow.active = enabled.clone();
    assert!(follow.changes(&enabled).is_empty());
    assert_eq!(
        follow.changes(&BTreeSet::from(["Channel B".into(), "Channel C".into()])),
        vec![("Channel A".into(), false), ("Channel C".into(), true)]
    );
    assert_eq!(
        follow.changes(&BTreeSet::new()),
        vec![("Channel A".into(), false), ("Channel B".into(), false)]
    );
}

#[cfg(test)]
#[tokio::test]
async fn aitum_leaves_outputs_alone_while_main_stays_idle() {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let obs = ObsClient::new(InnerCommSender(tx), Uuid::nil());
    let mut follow = AitumFollow {
        active: BTreeSet::from(["Previously followed".into()]),
        ..AitumFollow::default()
    };
    for (main, enabled) in [
        (MainStream::observed(false), false),
        (MainStream::observed(false), true),
        (MainStream::transition(false, false), true),
    ] {
        follow.sync(main, enabled, &[], &obs).await;
        assert!(matches!(
            requests.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }
    assert!(follow.active.is_empty());
}

#[cfg(test)]
#[tokio::test]
async fn aitum_stops_manual_and_followed_outputs_when_main_stops() {
    use serde_json::{Value, json};

    let (tx, mut requests) = mpsc::unbounded_channel::<app::InnerCommMessage>();
    let obs = ObsClient::new(InnerCommSender(tx), Uuid::nil());
    let receiver = async {
        let mut stopped = BTreeSet::new();
        for expected in ["GetOutputList", "StopOutput", "StopOutput"] {
            let request = requests.recv().await.unwrap();
            let payload: Value = serde_json::from_str(&request.message).unwrap();
            assert_eq!(payload["d"]["requestType"], expected);
            let data = if expected == "GetOutputList" {
                json!({"outputs": [
                    {"outputName": "aitum_multi_output_Followed", "outputActive": true},
                    {"outputName": "vertical_canvas_stream_Manual", "outputActive": true},
                    {"outputName": "aitum_multi_output_Idle", "outputActive": false}
                ]})
            } else {
                stopped.insert(
                    payload["d"]["requestData"]["outputName"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                );
                Value::Null
            };
            let app::InnerReply::Chan(reply) = request.reply else {
                panic!("expected an OBS reply channel")
            };
            reply
                .send(json!({"op": 7, "d": {
                    "requestType": expected, "requestId": payload["d"]["requestId"],
                    "requestStatus": {"code": 100, "result": true}, "responseData": data
                }}))
                .unwrap();
        }
        assert_eq!(
            stopped,
            BTreeSet::from([
                "aitum_multi_output_Followed".into(),
                "vertical_canvas_stream_Manual".into()
            ])
        );
    };
    let mut follow = AitumFollow {
        active: BTreeSet::from(["Followed".into()]),
        ..AitumFollow::default()
    };
    tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(
            follow.sync(MainStream::transition(true, false), true, &[], &obs),
            receiver
        );
    })
    .await
    .unwrap();
    assert!(follow.active.is_empty());
}

#[cfg(test)]
#[test]
fn aitum_reconnect_only_interprets_a_previously_live_main_stream_as_stopped() {
    let mut follow = AitumFollow::default();
    assert_eq!(follow.reconnect(false, false), MainStream::Idle);
    assert_eq!(follow.reconnect(false, true), MainStream::Stopped);
    follow.main_active = Some(true);
    assert_eq!(follow.reconnect(true, false), MainStream::Live);
    assert_eq!(follow.reconnect(false, false), MainStream::Stopped);
    follow.main_active = Some(false);
    assert_eq!(follow.reconnect(false, true), MainStream::Idle);
}

#[cfg(test)]
#[tokio::test]
async fn aitum_stops_only_outstanding_follow_starts_after_the_main_stop_sweep() {
    use serde_json::{Value, json};

    let (tx, mut requests) = mpsc::unbounded_channel::<app::InnerCommMessage>();
    let obs = ObsClient::new(InnerCommSender(tx), Uuid::nil());
    let receiver = async {
        for (kind, output, data) in [
            ("GetOutputList", None, json!({"outputs": []})),
            (
                "GetOutputList",
                None,
                json!({"outputs": [
                    {"outputName": "aitum_multi_output_Late", "outputActive": true},
                    {"outputName": "aitum_multi_output_Standalone", "outputActive": true}
                ]}),
            ),
            ("StopOutput", Some("aitum_multi_output_Late"), Value::Null),
            ("StopOutput", Some("aitum_multi_output_Event"), Value::Null),
        ] {
            let request = requests.recv().await.unwrap();
            let payload: Value = serde_json::from_str(&request.message).unwrap();
            assert_eq!(payload["d"]["requestType"], kind);
            if let Some(output) = output {
                assert_eq!(payload["d"]["requestData"]["outputName"], output);
            }
            let app::InnerReply::Chan(reply) = request.reply else {
                panic!("expected an OBS reply channel")
            };
            reply
                .send(json!({"op": 7, "d": {
                    "requestType": kind, "requestId": payload["d"]["requestId"],
                    "requestStatus": {"code": 100, "result": true}, "responseData": data
                }}))
                .unwrap();
        }
    };
    let mut follow = AitumFollow {
        pending: HashMap::from([
            (
                "aitum_multi_output_Late".into(),
                Instant::now() + AITUM_START_CONFIRMATION_WINDOW,
            ),
            (
                "aitum_multi_output_Event".into(),
                Instant::now() + AITUM_START_CONFIRMATION_WINDOW,
            ),
        ]),
        ..AitumFollow::default()
    };
    tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(
            async {
                follow.sync(MainStream::Stopped, true, &[], &obs).await;
                assert!(follow.pending.is_empty());
                follow
                    .stop_late("aitum_multi_output_Standalone", &obs)
                    .await;
                follow.sync(MainStream::Idle, true, &[], &obs).await;
                follow.stop_late("aitum_multi_output_Event", &obs).await;
                assert!(follow.late.is_empty());
            },
            receiver
        );
    })
    .await
    .unwrap();
}

#[cfg(test)]
#[tokio::test]
async fn aitum_suite_start_event_keeps_a_connecting_output_eligible_for_late_cleanup() {
    use serde_json::{Value, json};

    let (tx, mut requests) = mpsc::unbounded_channel::<app::InnerCommMessage>();
    let obs = ObsClient::new(InnerCommSender(tx), Uuid::nil());
    let output_name = "Aitum Stream Suite Output Late";
    let mut follow = AitumFollow {
        pending: HashMap::from([(
            output_name.into(),
            Instant::now() + AITUM_START_CONFIRMATION_WINDOW,
        )]),
        ..AitumFollow::default()
    };
    let event = serde_json::from_value(json!({
        "vendorName": "aitum-stream-suite",
        "eventType": "start_output",
        "eventData": {"output": "Late"}
    }))
    .unwrap();
    let receiver = async {
        for (kind, data) in [
            ("GetOutputList", json!({"outputs": []})),
            (
                "GetOutputList",
                json!({"outputs": [
                    {"outputName": output_name, "outputActive": false}
                ]}),
            ),
            (
                "GetOutputList",
                json!({"outputs": [
                    {"outputName": output_name, "outputActive": true}
                ]}),
            ),
            (
                "CallVendorRequest",
                json!({"responseData": {
                    "success": true, "outputs": [{"name": "Late", "type": "stream"}]
                }}),
            ),
            ("StopOutput", Value::Null),
        ] {
            let request = requests.recv().await.unwrap();
            let payload: Value = serde_json::from_str(&request.message).unwrap();
            assert_eq!(payload["d"]["requestType"], kind);
            if kind == "StopOutput" {
                assert_eq!(payload["d"]["requestData"]["outputName"], output_name);
            }
            let app::InnerReply::Chan(reply) = request.reply else {
                panic!("expected an OBS reply channel");
            };
            reply
                .send(json!({"op": 7, "d": {
                    "requestType": kind, "requestId": payload["d"]["requestId"],
                    "requestStatus": {"code": 100, "result": true}, "responseData": data
                }}))
                .unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(
            async {
                follow.sync(MainStream::Stopped, true, &[], &obs).await;
                let started = obs_actions::aitum::output_event(&event).unwrap();
                follow.on_output_started(started, false, true, &obs).await;
                assert!(follow.has_late_suite_start());
                follow.sync(MainStream::Idle, true, &[], &obs).await;
                assert!(follow.late.is_empty());
            },
            receiver
        );
    })
    .await
    .unwrap();
}

#[cfg(test)]
#[tokio::test]
async fn aitum_cancelled_start_does_not_stop_a_later_standalone_start() {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let obs = ObsClient::new(InnerCommSender(tx), Uuid::nil());
    let output = "aitum_multi_output_Cancelled";
    let mut follow = AitumFollow {
        late: HashMap::from([(output.into(), Instant::now())]),
        main_active: Some(false),
        ..AitumFollow::default()
    };
    follow.stop_late(output, &obs).await;
    follow.sync(MainStream::Idle, true, &[], &obs).await;
    assert!(follow.late.is_empty());
    assert!(matches!(
        requests.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
}

#[cfg(test)]
#[tokio::test]
async fn aitum_new_main_stream_discards_starts_from_the_previous_stream() {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let obs = ObsClient::new(InnerCommSender(tx), Uuid::nil());
    let deadline = Instant::now() + AITUM_START_CONFIRMATION_WINDOW;
    let mut follow = AitumFollow {
        late: HashMap::from([("aitum_multi_output_Previous".into(), deadline)]),
        pending: HashMap::from([("aitum_multi_output_Old".into(), deadline)]),
        main_active: Some(false),
        ..AitumFollow::default()
    };
    follow.sync(MainStream::Live, true, &[], &obs).await;
    assert!(follow.pending.is_empty());
    assert!(follow.late.is_empty());
    assert!(matches!(
        requests.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordingSceneAction {
    Pause,
    Resume,
    /// The pause we made is gone (resumed by someone else, or recording stopped).
    ClearOwnership,
}

/// Determines the one safe action for recording state. An empty allow-list is
/// off; a missing OBS scene UUID is necessarily outside a non-empty list. A
/// pause is only resumed when scene control made it (`owned`).
fn recording_scene_action(
    recording: bool,
    paused: bool,
    owned: bool,
    current_scene: Option<Uuid>,
    recording_scenes: &[Uuid],
) -> Option<RecordingSceneAction> {
    if !recording || (owned && !paused) {
        return owned.then_some(RecordingSceneAction::ClearOwnership);
    }
    let enabled_here = current_scene.is_some_and(|scene| recording_scenes.contains(&scene));
    if paused {
        (owned && (enabled_here || recording_scenes.is_empty()))
            .then_some(RecordingSceneAction::Resume)
    } else {
        (!recording_scenes.is_empty() && !enabled_here).then_some(RecordingSceneAction::Pause)
    }
}

/// Sends OBS requests over the browser source's connection.
#[derive(Clone)]
pub struct InnerCommSender(pub mpsc::UnboundedSender<app::InnerCommMessage>);

#[async_trait::async_trait]
impl obs_actions::ClientTransport for InnerCommSender {
    async fn request(
        &self,
        payload: String,
        _switcher_id: uuid::Uuid,
    ) -> obs_actions::error::Result<obs_actions::types::ObsMessage> {
        let (tx, rx) = tokio::sync::oneshot::channel::<serde_json::Value>();
        let inner = app::InnerCommMessage {
            message: payload,
            reply: app::InnerReply::Chan(tx),
            span: tracing::Span::none(),
        };

        self.0
            .send(inner)
            .map_err(|_| obs_actions::error::Error::ObsRequestError("Connection closed".into()))?;

        let response = tokio::time::timeout(std::time::Duration::from_secs(5), rx)
            .await
            .map_err(|_| obs_actions::error::Error::RequestTimeout)?
            .map_err(|_| obs_actions::error::Error::RequestTimeout)?;

        let response = serde_json::from_value::<obs_actions::types::ObsMessage>(response)?;

        Ok(response)
    }
}

/// A trigger from the database, where `NULL` (and, defensively, 0) means off.
/// An RTT trigger of 0 would otherwise fire on every sample.
fn enabled_trigger(value: Option<i32>) -> Option<u32> {
    value
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
}

#[cfg(test)]
mod tests {
    use super::{RecordingSceneAction, enabled_trigger, recording_scene_action};
    use uuid::Uuid;

    #[test]
    fn null_zero_and_negative_triggers_are_off() {
        assert_eq!(enabled_trigger(None), None);
        assert_eq!(enabled_trigger(Some(0)), None);
        assert_eq!(enabled_trigger(Some(-5)), None);
        assert_eq!(enabled_trigger(Some(800)), Some(800));
    }

    #[test]
    fn recording_scene_control_only_undoes_its_own_pause() {
        let live = Uuid::from_u128(1);
        let brb = Uuid::from_u128(2);
        let selected = [live];

        assert_eq!(
            recording_scene_action(true, false, false, Some(brb), &selected),
            Some(RecordingSceneAction::Pause)
        );
        assert_eq!(
            recording_scene_action(true, true, true, Some(live), &selected),
            Some(RecordingSceneAction::Resume)
        );
        assert_eq!(
            recording_scene_action(true, true, false, Some(live), &selected),
            None
        );
        assert_eq!(
            recording_scene_action(true, true, true, Some(brb), &[]),
            Some(RecordingSceneAction::Resume)
        );
        // A settings save restarts the switcher, which still owns its pause:
        // adding the scene on air to the list resumes it.
        assert_eq!(
            recording_scene_action(true, true, true, Some(brb), &[live, brb]),
            Some(RecordingSceneAction::Resume)
        );
        assert_eq!(
            recording_scene_action(false, false, true, Some(live), &selected),
            Some(RecordingSceneAction::ClearOwnership)
        );
    }
}
