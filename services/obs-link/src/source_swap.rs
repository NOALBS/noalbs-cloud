//! Plays a stream server's feed in one of the streamer's own OBS sources while
//! that server is in use, and puts back what the source had when it isn't, or
//! may not be anymore.
//!
//! What the source had is saved (encrypted) before OBS is changed, so a crash,
//! a lost connection or an ended share never costs the streamer their own
//! stream: the next run compares what OBS plays with what was saved.

use std::{collections::HashMap, time::Duration};

use common::crypto::DataKey;
use db::{
    DbPool,
    feeds::Feed,
    swapped_sources::{self, Link, State, SwappedSource},
};
use obs_actions::{
    ClientTransport, ObsClient,
    playback::{Playback, VlcUnsupported, feed_url},
};
use uuid::Uuid;

use crate::{
    decide::{self, Reading},
    error::Result,
};

/// How long one source may hold up the scene switch that follows.
const APPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Checks before a source that couldn't be changed is tried again.
const RETRY_TICKS: u32 = 5;

/// Which server sources play for, held like a scene switch.
#[derive(Debug, Default)]
pub struct Turn {
    /// `None` until a first decision; `Some(None)`: no server, so the originals.
    server: Option<Option<Uuid>>,
    candidate: Option<Uuid>,
    same: u32,
}

impl Turn {
    /// The server to play for from now on, when that changes. `switching`: the
    /// scene switches now, so the sources go first.
    fn next(
        &mut self,
        config: &decide::Config,
        streaming: bool,
        readings: &HashMap<Uuid, Reading>,
        switching: bool,
    ) -> Option<Option<Uuid>> {
        if !config.auto_switch {
            return None;
        }
        let (candidate, force) = if !streaming && config.only_while_streaming {
            (None, true)
        } else {
            let (feed, candidate) = decide::evaluate(config, readings);
            let recovers = config.instant_recover
                && self.server == Some(None)
                && candidate.is_some()
                && !(feed == decide::Feed::Live
                    && config
                        .servers
                        .iter()
                        .any(|server| Some(server.id) == candidate && server.delay_live_recovery));
            (candidate, switching || recovers)
        };
        if candidate == self.candidate {
            self.same = self.same.saturating_add(1);
        } else {
            self.candidate = candidate;
            self.same = 0;
        }
        if self.server == Some(candidate) || (self.same < config.retry_attempts && !force) {
            return None;
        }
        self.server = Some(candidate);
        Some(candidate)
    }
}

/// What a source should play.
#[derive(Clone, Copy)]
enum Wanted<'a> {
    Original,
    Feed(&'a Link),
}

/// `server` is the one in use if that's known, and followed, right now.
/// Otherwise the source keeps the feed it plays, for as long as it may.
fn wanted<'a>(
    source: &SwappedSource,
    links: &'a [Link],
    server: Option<Option<Uuid>>,
) -> Wanted<'a> {
    links
        .iter()
        .find(|link| {
            link.source_id == source.id
                && match server {
                    Some(server) => Some(link.stream_server_id) == server,
                    None => Some(link.feed_id) == source.playing_feed_id,
                }
        })
        .map_or(Wanted::Original, Wanted::Feed)
}

/// What the source plays, compared with what was saved about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// What NOALBS put there.
    Ours,
    /// What the streamer had.
    Original,
    /// Something new of the streamer's.
    New,
    /// A shared feed NOALBS didn't put there. Not to be saved as the
    /// streamer's own.
    SharedFeed,
}

fn compare(
    current: &Playback,
    original: Option<&Playback>,
    written: &[Playback],
    shared: &[String],
) -> Found {
    if written.iter().any(|written| written.same_as(current)) {
        Found::Ours
    } else if original.is_some_and(|original| original.same_as(current)) {
        Found::Original
    } else if shared.iter().any(|url| current.plays(url)) {
        Found::SharedFeed
    } else {
        Found::New
    }
}

/// Why a source isn't being swapped, as stored for the dashboard.
mod problem {
    pub const MISSING: &str = "missing";
    pub const NOT_PLAYABLE: &str = "not_playable";
    pub const SHARED_FEED: &str = "shared_feed";
    pub const VLC_STREAM_ID: &str = "vlc_stream_id";
    pub const VLC_PASSPHRASE: &str = "vlc_passphrase";
}

fn render(
    data_key: &DataKey,
    protocol: &str,
    url: &str,
    encrypted_passphrase: Option<&str>,
    latency_ms: Option<i32>,
    vlc: bool,
) -> Result<std::result::Result<String, VlcUnsupported>> {
    let passphrase = encrypted_passphrase
        .map(|secret| data_key.decrypt_string(secret))
        .transpose()?;
    Ok(feed_url(
        url,
        protocol == "srt",
        latency_ms,
        passphrase.as_deref(),
        vlc,
    ))
}

fn render_feed(data_key: &DataKey, feed: &Feed, vlc: bool) -> Option<String> {
    render(
        data_key,
        &feed.protocol,
        &feed.playback_url,
        feed.encrypted_passphrase.as_deref(),
        feed.latency_ms,
        vlc,
    )
    .ok()?
    .ok()
}

/// The feed whose address, with or without its options, is all this plays.
fn feed_playing<'a>(
    data_key: &DataKey,
    feeds: &'a [Feed],
    playback: &Playback,
) -> Option<&'a Feed> {
    playback.only_url()?;
    feeds.iter().find(|feed| {
        playback.plays(&feed.playback_url)
            || render_feed(data_key, feed, playback.is_vlc())
                .is_some_and(|url| playback.plays(&url))
    })
}

/// The switcher's swapped sources, and what's left to do about them.
#[derive(Default)]
pub struct SourceSwap {
    sources: Vec<SwappedSource>,
    links: Vec<Link>,
    /// The original's own feed, whose address may have changed.
    own_feeds: Vec<Feed>,
    shared_feeds: Vec<Feed>,
    /// The server followed in this run: unknown until it has decided.
    server: Option<Option<Uuid>>,
    /// Ticks until the sources are looked at again; `None`: nothing to do.
    due: Option<u32>,
    /// A change was cut short: what's saved is ahead of `sources`.
    reread: bool,
}

impl SourceSwap {
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Reads what to play where. Anything new is applied at the next check.
    pub async fn reload(&mut self, db: &DbPool, switcher: Uuid) -> Result<()> {
        let sources = swapped_sources::list(db, switcher).await?;
        if sources.is_empty() {
            *self = Self {
                server: self.server,
                ..Self::default()
            };
            return Ok(());
        }
        let links = swapped_sources::links(db, switcher).await?;
        let (own_feeds, shared_feeds) = swapped_sources::workspace_feeds(db, switcher).await?;
        let addresses = |feeds: &[Feed]| -> Vec<_> {
            feeds
                .iter()
                .map(|feed| (feed.id, feed.updated_at))
                .collect()
        };
        if sources != self.sources
            || links != self.links
            || addresses(&own_feeds) != addresses(&self.own_feeds)
        {
            self.due = Some(0);
        }
        self.sources = sources;
        self.links = links;
        self.own_feeds = own_feeds;
        self.shared_feeds = shared_feeds;
        Ok(())
    }

    /// Once a second, before any scene switch.
    pub async fn on_tick<CT: ClientTransport>(
        &mut self,
        turn: &mut Turn,
        config: &decide::Config,
        streaming: bool,
        readings: &HashMap<Uuid, Reading>,
        switching: bool,
        (db, data_key, obs, switcher): (&DbPool, &DataKey, &ObsClient<CT>, Uuid),
    ) {
        if self.is_empty() {
            return;
        }
        let before = turn.server;
        let mut changed = false;
        if let Some(server) = turn.next(config, streaming, readings, switching) {
            self.server = Some(server);
            self.due = Some(0);
            changed = before.is_some();
        } else if self.server.is_none() && config.auto_switch && turn.same >= config.retry_attempts
        {
            // A new run, still on the server the last one followed.
            self.server = turn.server;
            self.due = Some(0);
        }
        match &mut self.due {
            None => return,
            Some(0) => {}
            Some(ticks) => {
                *ticks -= 1;
                return;
            }
        }
        self.due = None;
        if self.reread {
            match swapped_sources::list(db, switcher).await {
                Ok(sources) => self.sources = sources,
                Err(error) => {
                    tracing::warn!(%error, "Couldn't read the swapped sources");
                    self.due = Some(RETRY_TICKS);
                    return;
                }
            }
            self.reread = false;
        }

        for index in 0..self.sources.len() {
            let source = &self.sources[index];
            let applied = tokio::time::timeout(
                APPLY_TIMEOUT,
                self.apply(source, changed, db, data_key, obs),
            )
            .await;
            match applied {
                Ok(Ok(Some(source))) => {
                    self.sources[index] = source;
                    continue;
                }
                Ok(Ok(None)) => continue,
                Ok(Err(error)) => {
                    tracing::warn!(%error, source_id = %source.id, "Couldn't change what a source plays");
                }
                Err(_) => {
                    tracing::warn!(source_id = %source.id, "Changing what a source plays took too long");
                }
            }
            self.due = Some(RETRY_TICKS);
            self.reread = true;
        }
        self.sources
            .retain(|source| source.wanted || source.written.is_some());
    }

    /// Makes one source play what it should. Gives what's saved about it now,
    /// if that changed.
    async fn apply<CT: ClientTransport>(
        &self,
        source: &SwappedSource,
        server_changed: bool,
        db: &DbPool,
        data_key: &DataKey,
        obs: &ObsClient<CT>,
    ) -> Result<Option<SwappedSource>> {
        let decrypt = |secret: &str| -> Result<String> { Ok(data_key.decrypt_string(secret)?) };
        let saved_original: Option<Playback> = source
            .original
            .as_deref()
            .map(|secret| Ok::<_, crate::error::Error>(serde_json::from_str(&decrypt(secret)?)?))
            .transpose()?;
        let written: Vec<Playback> = match source.written.as_deref() {
            Some(secret) => serde_json::from_str(&decrypt(secret)?)?,
            None => Vec::new(),
        };
        let mut next = source.clone();
        if server_changed {
            next.held_for_server_id = None;
        }

        let Some(found) = obs.playback_source(source.input_uuid).await? else {
            next.problem = Some(problem::MISSING.into());
            return store(db, source, next).await;
        };
        next.input_name = found.name;
        let Some(current) = found.playback else {
            next.problem = Some(problem::NOT_PLAYABLE.into());
            return store(db, source, next).await;
        };
        next.problem = None;
        let vlc = current.is_vlc();

        let shared: Vec<String> = self
            .shared_feeds
            .iter()
            .flat_map(|feed| {
                render_feed(data_key, feed, vlc)
                    .into_iter()
                    .chain([feed.playback_url.clone()])
            })
            .collect();
        let mut wanted = wanted(source, &self.links, self.server);
        let original = match (
            compare(&current, saved_original.as_ref(), &written, &shared),
            saved_original,
        ) {
            (Found::Ours | Found::Original | Found::SharedFeed, Some(original)) => original,
            (Found::SharedFeed, None) => {
                next.problem = Some(problem::SHARED_FEED.into());
                return store(db, source, next).await;
            }
            // The streamer changed it: that's theirs now, and it stays until
            // another server is in use.
            (_, before) => {
                let mut original = current.clone();
                if let Playback::Media {
                    is_local_file: true,
                    input,
                    ..
                } = &mut original
                {
                    // Not on show, but it may still be the feed's address.
                    *input = match before {
                        Some(Playback::Media { input, .. }) => input,
                        _ if written.is_empty() => std::mem::take(input),
                        _ => String::new(),
                    };
                }
                next.original =
                    Some(data_key.encrypt_to_string(&serde_json::to_string(&original)?));
                let feed = feed_playing(data_key, &self.own_feeds, &original);
                next.original_feed_id = feed.map(|feed| feed.id);
                next.original_feed_at = feed.map(|feed| feed.updated_at);
                if !written.is_empty() && !server_changed {
                    next.held_for_server_id = self
                        .links
                        .iter()
                        .find(|link| match wanted {
                            Wanted::Feed(wanted) => *link == wanted,
                            Wanted::Original => false,
                        })
                        .map(|link| link.stream_server_id);
                }
                next.written = None;
                next.playing_feed_id = None;
                original
            }
        };
        if let Wanted::Feed(link) = wanted
            && next.held_for_server_id == Some(link.stream_server_id)
        {
            wanted = Wanted::Original;
        }

        // The streamer's own feed, when its address changed since.
        let moved = next
            .original_feed_id
            .and_then(|id| self.own_feeds.iter().find(|feed| feed.id == id))
            .filter(|feed| next.original_feed_at != Some(feed.updated_at));
        let original = match moved.and_then(|feed| {
            let url = render_feed(data_key, feed, original.is_vlc())?;
            Some((feed.updated_at, url))
        }) {
            Some((at, url)) => {
                let original = original.moved_to(url);
                next.original =
                    Some(data_key.encrypt_to_string(&serde_json::to_string(&original)?));
                next.original_feed_at = Some(at);
                original
            }
            None => original,
        };
        let (target, playing) = match wanted {
            Wanted::Original => (original, None),
            Wanted::Feed(link) => match render(
                data_key,
                &link.protocol,
                &link.playback_url,
                link.encrypted_passphrase.as_deref(),
                link.latency_ms,
                vlc,
            )? {
                Ok(url) => (current.playing(url), Some(link.feed_id)),
                Err(unsupported) => {
                    next.problem = Some(
                        match unsupported {
                            VlcUnsupported::StreamId => problem::VLC_STREAM_ID,
                            VlcUnsupported::Passphrase => problem::VLC_PASSPHRASE,
                        }
                        .into(),
                    );
                    (original, None)
                }
            },
        };
        let encrypt = |played: &[&Playback]| -> Result<String> {
            Ok(data_key.encrypt_to_string(&serde_json::to_string(played)?))
        };
        if !target.same_as(&current) {
            // Saved first, with what's there now, so whichever of them OBS ends
            // up with is known to be ours.
            let mut before = next.clone();
            before.written = Some(encrypt(
                &written.iter().chain([&target]).collect::<Vec<_>>(),
            )?);
            before.playing_feed_id = playing.or(source.playing_feed_id);
            write(db, &before).await?;
            obs.set_playback(&next.input_name, &target).await?;
            tracing::info!(source_id = %source.id, feed_id = ?playing, "Changed what a source plays");
        }
        next.playing_feed_id = playing;
        next.written = match playing {
            // Encrypting gives something else each time: keep it if it says the same.
            Some(_) if target.same_as(&current) && written.len() == 1 => source.written.clone(),
            Some(_) => Some(encrypt(&[&target])?),
            None => None,
        };
        store(db, source, next).await
    }
}

async fn write(db: &DbPool, source: &SwappedSource) -> Result<()> {
    swapped_sources::save(
        db,
        source.id,
        State {
            input_name: &source.input_name,
            original: source.original.as_deref(),
            original_feed_id: source.original_feed_id,
            original_feed_at: source.original_feed_at,
            written: source.written.as_deref(),
            playing_feed_id: source.playing_feed_id,
            held_for_server_id: source.held_for_server_id,
            problem: source.problem.as_deref(),
        },
    )
    .await?;
    Ok(())
}

async fn store(
    db: &DbPool,
    before: &SwappedSource,
    after: SwappedSource,
) -> Result<Option<SwappedSource>> {
    if *before == after && (after.wanted || after.written.is_some()) {
        return Ok(None);
    }
    write(db, &after).await?;
    if !after.wanted && after.written.is_none() {
        swapped_sources::forget(db, after.id).await?;
    }
    Ok(Some(after))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use db::{feed_shares, feeds, stream_servers, switchers, users, workspaces};
    use obs_actions::types::{ObsMessage, RequestResponse, RequestStatus};
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::*;

    const OWN: &str = "srt://own.example:9000?streamid=read:me";
    const GUEST: &str = "srt://guest.example:9000";
    const SOURCE: Uuid = Uuid::from_u128(7);

    /// One source in OBS, which keeps what is set and can fail.
    #[derive(Clone)]
    struct Obs(Arc<Mutex<Source>>);

    struct Source {
        kind: &'static str,
        settings: Value,
        present: bool,
        /// Refuse the next change, after (`true`) or without making it.
        fail: Option<bool>,
        changes: usize,
    }

    #[async_trait::async_trait]
    impl ClientTransport for Obs {
        async fn request(
            &self,
            payload: String,
            _: Uuid,
        ) -> obs_actions::error::Result<ObsMessage> {
            let request: Value = serde_json::from_str(&payload)?;
            let d = &request["d"];
            let kind = d["requestType"].as_str().unwrap();
            let mut source = self.0.lock().unwrap();
            let mut result = true;
            let answer = match kind {
                "GetInputList" if source.present => json!({ "inputs": [
                    { "inputName": "Camera", "inputKind": source.kind, "inputUuid": SOURCE }
                ] }),
                "GetInputList" => json!({ "inputs": [] }),
                "GetInputSettings" => {
                    json!({ "inputKind": source.kind, "inputSettings": source.settings })
                }
                "SetInputSettings" => {
                    let fail = source.fail.take();
                    if fail != Some(false) {
                        let new = d["requestData"]["inputSettings"].as_object().unwrap();
                        let settings = source.settings.as_object_mut().unwrap();
                        settings.extend(new.clone());
                        source.changes += 1;
                    }
                    result = fail.is_none();
                    Value::Null
                }
                _ => panic!("unexpected OBS request: {kind}"),
            };
            Ok(ObsMessage::RequestResponse(RequestResponse {
                request_type: kind.to_owned(),
                request_id: d["requestId"].as_str().unwrap().to_owned(),
                request_status: RequestStatus {
                    code: if result { 100 } else { 500 },
                    result,
                    comment: None,
                },
                response_data: result.then_some(answer),
            }))
        }
    }

    struct Setup {
        pool: PgPool,
        key: DataKey,
        obs: Obs,
        switcher: Uuid,
        workspace: Uuid,
        friend: Uuid,
        own_feed: Uuid,
        guest_feed: Uuid,
        own: Uuid,
        guest: Uuid,
        config: decide::Config,
        swap: SourceSwap,
        turn: Turn,
    }

    fn settings(url: &str, server: Uuid) -> feeds::Settings<'_> {
        feeds::Settings {
            name: "Feed",
            protocol: "srt",
            playback_url: url,
            encrypted_passphrase: None,
            clear_passphrase: false,
            latency_ms: None,
            stream_server_id: Some(server),
        }
    }

    impl Setup {
        /// The streamer's own server comes first, a friend's shared one second,
        /// and only the friend's plays in the source.
        async fn new(pool: PgPool) -> Self {
            let mut ids = Vec::new();
            for name in ["me", "friend"] {
                let user = users::create(&pool).await.unwrap();
                let workspace = workspaces::create(&pool, user.id, name, name)
                    .await
                    .unwrap()
                    .id;
                let switcher = switchers::create(&pool, workspace, name, name.as_bytes())
                    .await
                    .unwrap()
                    .id;
                let server = stream_servers::create_last(
                    &pool,
                    switcher,
                    name,
                    stream_servers::StreamServerKind::Sls,
                    "https://stats.example",
                    &Default::default(),
                )
                .await
                .unwrap()
                .id;
                let url = if name == "me" { OWN } else { GUEST };
                let feed = feeds::create(&pool, workspace, settings(url, server))
                    .await
                    .unwrap()
                    .unwrap()
                    .id;
                ids.push((workspace, switcher, server, feed));
            }
            let (workspace, switcher, own, own_feed) = ids[0];
            let (friend, _, _, guest_feed) = ids[1];
            feed_shares::create(&pool, friend, guest_feed, b"code", None, None, None)
                .await
                .unwrap();
            feed_shares::redeem(&pool, workspace, None, b"code")
                .await
                .unwrap();
            let stream_servers::LinkOutcome::Created(guest) = stream_servers::link_received(
                &pool,
                switcher,
                workspace,
                guest_feed,
                Some("Guest"),
            )
            .await
            .unwrap() else {
                panic!("expected a linked server");
            };
            let source: Uuid = sqlx::query_scalar(
                "INSERT INTO swapped_sources (switcher_id, input_uuid, input_name)
                 VALUES ($1, $2, 'Camera') RETURNING id",
            )
            .bind(switcher)
            .bind(SOURCE)
            .fetch_one(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO feed_sources (stream_server_id, feed_id, source_id) VALUES ($1, $2, $3)",
            )
            .bind(guest.id)
            .bind(guest_feed)
            .bind(source)
            .execute(&pool)
            .await
            .unwrap();

            let config = decide::Config {
                auto_switch: true,
                only_while_streaming: true,
                instant_recover: true,
                retry_attempts: 2,
                scenes: Default::default(),
                starting: None,
                switch_to_live: false,
                servers: [own, guest.id]
                    .map(|id| decide::Server {
                        id,
                        ..Default::default()
                    })
                    .into(),
                rules: Vec::new(),
                offline_timeout: None,
                ending: None,
                ending_timeout: None,
            };
            let mut setup = Self {
                key: DataKey::from_hex(&"ab".repeat(32)).unwrap(),
                obs: Obs(Arc::new(Mutex::new(Source {
                    kind: "ffmpeg_source",
                    settings: json!({ "is_local_file": false, "input": OWN, "input_format": "mpegts" }),
                    present: true,
                    fail: None,
                    changes: 0,
                }))),
                pool,
                switcher,
                workspace,
                friend,
                own_feed,
                guest_feed,
                own,
                guest: guest.id,
                config,
                swap: SourceSwap::default(),
                turn: Turn::default(),
            };
            setup.reload().await;
            setup
        }

        async fn reload(&mut self) {
            self.swap.reload(&self.pool, self.switcher).await.unwrap();
        }

        /// A settings save: the run starts over, the turn stays.
        async fn restart(&mut self) {
            self.swap = SourceSwap::default();
            self.reload().await;
        }

        async fn ticks(&mut self, count: usize, streaming: bool, live: &[Uuid]) {
            let readings = live.iter().map(|id| (*id, Reading::Live)).collect();
            let client = ObsClient::new(self.obs.clone(), self.switcher);
            for _ in 0..count {
                self.swap
                    .on_tick(
                        &mut self.turn,
                        &self.config,
                        streaming,
                        &readings,
                        false,
                        (&self.pool, &self.key, &client, self.switcher),
                    )
                    .await;
            }
        }

        /// The friend's feed is on.
        async fn swapped(pool: PgPool) -> Self {
            let mut setup = Self::new(pool).await;
            setup.ticks(1, true, &[]).await;
            let guest = setup.guest;
            setup.ticks(4, true, &[guest]).await;
            assert_eq!(setup.input(), GUEST);
            setup
        }

        fn source(&self) -> std::sync::MutexGuard<'_, Source> {
            self.obs.0.lock().unwrap()
        }

        fn input(&self) -> String {
            self.source().settings["input"].as_str().unwrap().to_owned()
        }

        fn edit(&self, url: &str) {
            self.source().settings["input"] = url.into();
        }

        async fn row(&self) -> Option<SwappedSource> {
            swapped_sources::list(&self.pool, self.switcher)
                .await
                .unwrap()
                .pop()
        }

        async fn unlink(&self) {
            sqlx::query("DELETE FROM feed_sources")
                .execute(&self.pool)
                .await
                .unwrap();
        }
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn plays_the_server_in_use_and_puts_the_original_back(pool: PgPool) {
        let mut setup = Setup::new(pool).await;
        let (own, guest) = (setup.own, setup.guest);
        setup.ticks(5, true, &[own, guest]).await;
        assert_eq!((setup.input().as_str(), setup.source().changes), (OWN, 0));

        // Held like a scene switch.
        setup.ticks(2, true, &[guest]).await;
        assert_eq!(setup.input(), OWN);
        setup.ticks(1, true, &[guest]).await;
        assert_eq!(setup.input(), GUEST);
        assert_eq!(setup.source().settings["input_format"], "");
        let row = setup.row().await.unwrap();
        assert_eq!(row.playing_feed_id, Some(setup.guest_feed));
        assert!(!row.original.unwrap().contains("own.example"));

        setup.ticks(3, true, &[own, guest]).await;
        assert_eq!(setup.input(), OWN);
        assert_eq!(setup.source().settings["input_format"], "mpegts");
        assert_eq!(setup.source().changes, 2);
        assert!(setup.row().await.unwrap().written.is_none());

        // The friend again, who then ends too, and the stream after that.
        setup.ticks(3, true, &[guest]).await;
        setup.ticks(3, true, &[]).await;
        assert_eq!(setup.input(), OWN);
        setup.ticks(1, true, &[guest]).await;
        assert_eq!(setup.input(), GUEST, "recovers at once");
        setup.ticks(1, false, &[guest]).await;
        assert_eq!(setup.input(), OWN);
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn an_ended_share_restores_even_without_auto_switch(pool: PgPool) {
        let mut setup = Setup::swapped(pool).await;
        let guest = setup.guest;
        setup.config.auto_switch = false;
        setup.restart().await;
        setup.ticks(3, true, &[]).await;
        assert_eq!(setup.input(), GUEST, "stays while the share lasts");

        feeds::delete(&setup.pool, setup.friend, setup.guest_feed)
            .await
            .unwrap();
        assert_eq!(
            swapped_sources::saved_inputs(&setup.pool, setup.switcher)
                .await
                .unwrap(),
            [SOURCE]
        );
        setup.reload().await;
        setup.ticks(1, true, &[guest]).await;
        assert_eq!(setup.input(), OWN);
        assert!(setup.row().await.is_none(), "nothing plays in it anymore");
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn restores_after_a_reconnect_and_then_forgets(pool: PgPool) {
        let mut setup = Setup::swapped(pool).await;
        setup.source().present = false;
        setup.unlink().await;
        setup.turn = Turn::default();
        setup.restart().await;
        setup.ticks(1, true, &[]).await;
        let row = setup.row().await.unwrap();
        assert_eq!(row.problem.as_deref(), Some("missing"));
        assert!(row.original.is_some());

        setup.source().present = true;
        setup.restart().await;
        setup.ticks(1, true, &[]).await;
        assert_eq!(setup.input(), OWN);
        assert!(setup.row().await.is_none());
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn a_service_restart_doesnt_interrupt_the_feed(pool: PgPool) {
        let mut setup = Setup::swapped(pool).await;
        let guest = setup.guest;
        let changes = setup.source().changes;
        setup.turn = Turn::default();
        setup.restart().await;
        setup.ticks(6, true, &[guest]).await;
        assert_eq!(
            (setup.input().as_str(), setup.source().changes),
            (GUEST, changes)
        );

        // The friend stopped while the service was down.
        setup.turn = Turn::default();
        setup.restart().await;
        setup.ticks(4, true, &[]).await;
        assert_eq!(setup.input(), OWN);
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn a_change_cut_short_never_loses_the_original(pool: PgPool) {
        for applied in [true, false] {
            let mut setup = Setup::new(pool.clone()).await;
            let (own, guest) = (setup.own, setup.guest);
            setup.ticks(3, true, &[own]).await;
            setup.source().fail = Some(applied);
            setup.ticks(3, true, &[guest]).await;
            assert_eq!(setup.input(), if applied { GUEST } else { OWN });
            // As if the service died right there.
            setup.turn = Turn::default();
            setup.restart().await;
            setup.ticks(4, true, &[own]).await;
            assert_eq!(setup.input(), OWN);
            setup.source().fail = Some(applied);
            setup.ticks(3 + 6, true, &[guest]).await;
            assert_eq!(setup.input(), GUEST, "tried again");
            setup.ticks(3, true, &[own]).await;
            assert_eq!(setup.input(), OWN);
            // Room for the second round's accounts.
            for workspace in [setup.workspace, setup.friend] {
                sqlx::query("DELETE FROM workspaces WHERE id = $1")
                    .bind(workspace)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        }
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn a_change_by_the_streamer_is_theirs(pool: PgPool) {
        let mut setup = Setup::swapped(pool).await;
        let (own, guest) = (setup.own, setup.guest);
        const MINE: &str = "srt://other.example:9000";
        setup.edit(MINE);
        for _ in 0..2 {
            setup.restart().await;
            setup.ticks(5, true, &[guest]).await;
            assert_eq!(setup.input(), MINE, "left alone while the friend is on");
        }
        setup.ticks(3, true, &[own]).await;
        assert_eq!(setup.input(), MINE);
        setup.ticks(3, true, &[guest]).await;
        assert_eq!(setup.input(), GUEST);
        setup.ticks(3, true, &[own]).await;
        assert_eq!(setup.input(), MINE);
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn changed_addresses_are_followed(pool: PgPool) {
        const GUEST_MOVED: &str = "srt://moved.example:9000";
        const OWN_MOVED: &str = "srt://own-moved.example:9000";
        let mut setup = Setup::swapped(pool).await;
        let (own, guest) = (setup.own, setup.guest);
        let guest_server = feeds::get(&setup.pool, setup.friend, setup.guest_feed)
            .await
            .unwrap()
            .unwrap()
            .stream_server_id
            .unwrap();
        let pool = setup.pool.clone();
        let update = |workspace, feed, url, server| {
            let pool = pool.clone();
            async move {
                feeds::update(&pool, workspace, feed, settings(url, server))
                    .await
                    .unwrap()
                    .unwrap();
            }
        };
        update(setup.friend, setup.guest_feed, GUEST_MOVED, guest_server).await;
        update(setup.workspace, setup.own_feed, OWN_MOVED, own).await;
        setup.reload().await;
        setup.ticks(1, true, &[guest]).await;
        assert_eq!(setup.input(), GUEST_MOVED);
        setup.ticks(3, true, &[own]).await;
        assert_eq!(setup.input(), OWN_MOVED);

        // And while the original is on.
        update(setup.workspace, setup.own_feed, OWN, own).await;
        setup.reload().await;
        setup.ticks(1, true, &[own]).await;
        assert_eq!(setup.input(), OWN);
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn a_shared_feed_is_never_saved_as_the_original(pool: PgPool) {
        let mut setup = Setup::new(pool).await;
        let guest = setup.guest;
        setup.edit(GUEST);
        setup.ticks(4, true, &[guest]).await;
        let row = setup.row().await.unwrap();
        assert_eq!(row.problem.as_deref(), Some("shared_feed"));
        assert!(row.original.is_none());
        assert_eq!(setup.source().changes, 0);
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn keeps_a_whole_vlc_playlist(pool: PgPool) {
        let mut setup = Setup::new(pool).await;
        let (own, guest) = (setup.own, setup.guest);
        let playlist = json!([{ "value": OWN, "selected": true }, { "value": "/clip.mp4" }]);
        {
            let mut source = setup.source();
            source.kind = "vlc_source";
            source.settings = json!({ "playlist": playlist, "loop": false });
        }
        setup.ticks(3, true, &[]).await;
        setup.ticks(1, true, &[guest]).await;
        assert_eq!(setup.source().settings["playlist"][0]["value"], GUEST);
        assert_eq!(setup.source().settings["loop"], false);
        setup.ticks(3, true, &[own]).await;
        assert_eq!(setup.source().settings["playlist"], playlist);

        // One VLC can't play says so, and leaves the source as it was.
        sqlx::query(
            "UPDATE feeds SET playback_url = 'srt://g.example:1?streamid=#!::r=x' WHERE id = $1",
        )
        .bind(setup.guest_feed)
        .execute(&setup.pool)
        .await
        .unwrap();
        setup.reload().await;
        setup.ticks(3, true, &[guest]).await;
        assert_eq!(setup.source().settings["playlist"], playlist);
        assert_eq!(
            setup.row().await.unwrap().problem.as_deref(),
            Some("vlc_stream_id")
        );
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn swaps_plugin_sources_and_puts_their_options_back(pool: PgPool) {
        let mut setup = Setup::new(pool).await;
        let (own, guest) = (setup.own, setup.guest);
        for (kind, key) in [("irl_source", "url"), ("smooth_media_source", "input")] {
            let settings = json!({ key: OWN, "ffmpeg_options": "mode=listener", "volume": 1 });
            {
                let mut source = setup.source();
                source.kind = kind;
                source.settings = settings.clone();
            }
            setup.ticks(3, true, &[own]).await;
            assert_eq!(setup.source().settings, settings, "{kind}");
            setup.ticks(3, true, &[guest]).await;
            assert_eq!(setup.source().settings[key], GUEST);
            // `mode=listener` would keep the friend's feed from connecting.
            assert_eq!(setup.source().settings["ffmpeg_options"], "");
            setup.ticks(3, true, &[own]).await;
            for (setting, value) in settings.as_object().unwrap() {
                assert_eq!(&setup.source().settings[setting], value, "{kind}");
            }
            // The next kind is another source, with nothing saved yet.
            sqlx::query("UPDATE swapped_sources SET original = NULL")
                .execute(&setup.pool)
                .await
                .unwrap();
            setup.restart().await;
        }
    }

    #[test]
    fn a_scene_switch_takes_the_sources_along_and_no_bitrate_yet_holds() {
        let [a, b] = [1, 2].map(Uuid::from_u128);
        let config = decide::Config {
            auto_switch: true,
            only_while_streaming: false,
            instant_recover: false,
            retry_attempts: 5,
            scenes: Default::default(),
            starting: None,
            switch_to_live: false,
            servers: [a, b]
                .map(|id| decide::Server {
                    id,
                    ..Default::default()
                })
                .into(),
            rules: Vec::new(),
            offline_timeout: None,
            ending: None,
            ending_timeout: None,
        };
        let mut turn = Turn::default();
        let live_b = [(b, Reading::Live)].into();
        assert_eq!(turn.next(&config, true, &live_b, false), None);
        assert_eq!(turn.next(&config, true, &live_b, true), Some(Some(b)));
        for _ in 0..10 {
            let connecting = [(b, Reading::Previous)].into();
            assert_eq!(turn.next(&config, true, &connecting, false), None);
        }
        let off = decide::Config {
            auto_switch: false,
            ..config
        };
        assert_eq!(turn.next(&off, true, &HashMap::new(), true), None);
    }
}
