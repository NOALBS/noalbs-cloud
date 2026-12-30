//! Shared sensitive-operation budgets, with local limits during NATS outages.
//!
//! | Limit | Key | Where |
//! |---|---|---|
//! | [`RateLimits::requests`] | client IP | default budget ([`limit_requests`]) |
//! | [`RateLimits::oauth_grants`] | OAuth grant | bearer requests under /v1 |
//! | [`RateLimits::oauth_users`] | user behind the grant | bearer requests under /v1, across all of the user's grants |
//! | [`RateLimits::oauth_invalid_bearer`] | IP | unresolved bearer requests under /v1 |
//! | [`RateLimits::oauth_token`] | OAuth client ID + IP | token exchanges |
//! | [`RateLimits::sign_in`] | client IP | OAuth sign-in/linking, dev login and device pairing |
//! | [`RateLimits::outbound`] | user | stats probe, chatter lookup, Stripe Checkout/portal, stream-info updates, current metadata, categories and YouTube broadcasts |
//! | [`RateLimits::exports`] | user | "Download my data" and its stream history (heavy reads) |
//! | [`RateLimits::pairing_networks`] | client network (IPv6 /64) | Connect pairing code preview and confirm |
//! | [`RateLimits::pairing_attempts`] | user | Connect pairing code preview and confirm |
//! | [`RateLimits::pairing_failures`] | user | wrong Connect pairing codes; none left blocks further tries |
//!
//! The client IP is the proxy's header when `client_ip_header` is configured
//! (`cf-connecting-ip` behind Cloudflare; `x-forwarded-for` behind Caddy alone,
//! which replaces what the client sent), else the connection's address.

use std::{
    collections::HashMap,
    hash::Hash,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

use axum::{
    extract::{ConnectInfo, FromRef, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue},
    middleware::Next,
    response::{IntoResponse, Response},
};
use common::shutdown::ShutdownHandler;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    app::ApiState,
    permissions::{AuthEnv, BearerHeader, ResolvedBearer, bearer_header, has_bearer_header},
    routes::{ApiError, oauth::cors},
};

pub const BUCKET: &str = "api-ratelimits";
/// Longer than the slowest bucket takes to fill up again (wrong pairing codes).
const BUCKET_MAX_AGE: Duration = Duration::from_secs(3610);

fn bucket_config() -> async_nats::jetstream::kv::Config {
    async_nats::jetstream::kv::Config {
        bucket: BUCKET.to_owned(),
        max_age: BUCKET_MAX_AGE,
        storage: async_nats::jetstream::stream::StorageType::Memory,
        ..Default::default()
    }
}

pub async fn open_bucket(
    js: &async_nats::jetstream::Context,
) -> Result<async_nats::jetstream::kv::Store, async_nats::Error> {
    if let Ok(store) = js.get_key_value(BUCKET).await
        && let Ok(status) = store.status().await
        && status.info.config.max_age >= BUCKET_MAX_AGE
    {
        return Ok(store);
    }
    Ok(js.create_or_update_key_value(bucket_config()).await?)
}

/// How often buckets that filled up again are forgotten.
const PRUNE_EVERY: Duration = Duration::from_secs(60);

pub struct RateLimits {
    shared: Option<async_nats::jetstream::kv::Store>,
    /// Any request: generous, so a team on one address (or a carrier's NAT)
    /// never notices; it only stops floods.
    pub requests: Limiter<IpAddr>,
    pub oauth_grants: Limiter<Uuid>,
    /// All of a user's grants together, so registering more apps doesn't
    /// multiply the budget; as generous as [`Self::requests`].
    pub oauth_users: Limiter<Uuid>,
    pub oauth_invalid_bearer: Limiter<IpAddr>,
    pub oauth_token: Limiter<String>,
    /// Starting or finishing an OAuth sign-in (each calls the platform).
    pub sign_in: Limiter<IpAddr>,
    /// Requests that make us call another service for the user.
    pub outbound: Limiter<Uuid>,
    /// Data exports, which read everything a user has.
    pub exports: Limiter<Uuid>,
    /// Connect pairing code tries per client network ([`network`]).
    pub pairing_networks: Limiter<IpAddr>,
    /// Connect pairing code tries per user.
    pub pairing_attempts: Limiter<Uuid>,
    /// Wrong Connect pairing codes per user: 10 an hour.
    pub pairing_failures: Limiter<Uuid>,
    /// Live streams OAuth apps hold open on this process.
    pub oauth_streams: OpenStreams,
}

impl Default for RateLimits {
    fn default() -> Self {
        Self {
            shared: None,
            requests: Limiter::new(600, Duration::from_millis(50)),
            oauth_grants: Limiter::new(120, Duration::from_millis(500)),
            oauth_users: Limiter::new(600, Duration::from_millis(50)),
            oauth_invalid_bearer: Limiter::new(60, Duration::from_secs(1)),
            oauth_token: Limiter::new(60, Duration::from_secs(1)),
            sign_in: Limiter::new(20, Duration::from_secs(6)),
            outbound: Limiter::new(20, Duration::from_secs(3)),
            exports: Limiter::new(5, Duration::from_secs(60)),
            pairing_networks: Limiter::new(20, Duration::from_secs(6)),
            pairing_attempts: Limiter::new(10, Duration::from_secs(6)),
            pairing_failures: Limiter::new(10, Duration::from_secs(360)),
            oauth_streams: OpenStreams::new(
                MAX_OAUTH_STREAMS_PER_GRANT,
                MAX_OAUTH_STREAMS_PER_USER,
            ),
        }
    }
}

impl RateLimits {
    pub fn shared(store: async_nats::jetstream::kv::Store) -> Self {
        Self {
            shared: Some(store),
            ..Self::default()
        }
    }

    async fn check<K: Hash + Eq + std::fmt::Display>(
        &self,
        class: &str,
        limiter: &Limiter<K>,
        key: K,
    ) -> Result<(), Duration> {
        let Some(store) = &self.shared else {
            return limiter.check(key, Instant::now());
        };
        with_fallback(
            live::coordination::take_token(
                store,
                &key_name(class, &key),
                limiter.capacity,
                limiter.refill.mul_f64(limiter.capacity),
                Duration::ZERO,
            ),
            || limiter.check(key, Instant::now()),
            limiter.refill,
        )
        .await
    }

    /// Gives back a token taken with [`Self::check`].
    async fn refund<K: Hash + Eq + std::fmt::Display>(
        &self,
        class: &str,
        limiter: &Limiter<K>,
        key: K,
    ) {
        if let Some(store) = &self.shared {
            let name = key_name(class, &key);
            let shared = live::coordination::return_token(
                store,
                &name,
                limiter.capacity,
                limiter.refill.mul_f64(limiter.capacity),
            );
            if let Ok(Ok(())) = tokio::time::timeout(Duration::from_millis(200), shared).await {
                return;
            }
        }
        limiter.refund(&key, Instant::now());
    }
    fn prune(&self, now: Instant) {
        self.requests.prune(now);
        self.oauth_grants.prune(now);
        self.oauth_users.prune(now);
        self.oauth_invalid_bearer.prune(now);
        self.oauth_token.prune(now);
        self.sign_in.prune(now);
        self.outbound.prune(now);
        self.exports.prune(now);
        self.pairing_networks.prune(now);
        self.pairing_attempts.prune(now);
        self.pairing_failures.prune(now);
    }

    pub async fn oauth_grant(
        &self,
        grant_id: Uuid,
    ) -> Result<(u32, u32, u64), (u32, u32, u64, Duration)> {
        let limiter = &self.oauth_grants;
        let local = || limiter.take(grant_id, Instant::now());
        let balance = if let Some(store) = &self.shared {
            let key = key_name("oauth-grants", &grant_id);
            let shared = live::coordination::take_token_with_balance(
                store,
                &key,
                limiter.capacity,
                limiter.refill.mul_f64(limiter.capacity),
                Duration::ZERO,
            );
            match tokio::time::timeout(Duration::from_millis(200), shared).await {
                Ok(Ok(result)) => result.map(|bucket| bucket.tokens),
                _ => local(),
            }
        } else {
            local()
        };
        let limit = limiter.capacity as u32;
        match balance {
            Ok(tokens) => Ok((
                limit,
                tokens as u32,
                reset_epoch(limiter.refill.mul_f64(limiter.capacity - tokens)),
            )),
            Err(wait) => Err((
                limit,
                0,
                reset_epoch(limiter.refill.mul_f64(limiter.capacity - 1.0) + wait),
                wait,
            )),
        }
    }

    /// Takes one of the user's outbound requests, or 429.
    pub async fn outbound(&self, user_id: Uuid) -> Result<(), ApiError> {
        self.check("outbound", &self.outbound, user_id)
            .await
            .map_err(ApiError::rate_limited)
    }

    /// Takes one of the user's data exports, or 429.
    pub async fn export(&self, user_id: Uuid) -> Result<(), ApiError> {
        self.check("exports", &self.exports, user_id)
            .await
            .map_err(ApiError::rate_limited)
    }

    /// Takes one of the user's Connect pairing code tries, or 429. Each try
    /// counts as a wrong code until [`Self::pairing_succeeded`] gives it back,
    /// so concurrent tries can't share the last one.
    pub async fn pairing_attempt(&self, user_id: Uuid) -> Result<(), ApiError> {
        self.check("pairing-attempts", &self.pairing_attempts, user_id)
            .await
            .map_err(ApiError::rate_limited)?;
        self.check("pairing-failures", &self.pairing_failures, user_id)
            .await
            .map_err(ApiError::rate_limited)
    }

    /// The user's pairing code was right: it doesn't count as a wrong one.
    pub async fn pairing_succeeded(&self, user_id: Uuid) {
        self.refund("pairing-failures", &self.pairing_failures, user_id)
            .await;
    }
}

fn key_name(class: &str, key: &impl std::fmt::Display) -> String {
    let digest = Sha256::digest(key.to_string().as_bytes());
    format!(
        "{class}.{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

async fn with_fallback(
    global: impl Future<Output = live::coordination::Result<bool>>,
    local: impl FnOnce() -> Result<(), Duration>,
    refill: Duration,
) -> Result<(), Duration> {
    match tokio::time::timeout(Duration::from_millis(200), global).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err(refill),
        _ => local(),
    }
}

/// Forgets idle buckets now and then, so memory follows recent clients only.
pub fn spawn_upkeep(
    limits: std::sync::Arc<RateLimits>,
    js: async_nats::jetstream::Context,
    mut shutdown: ShutdownHandler,
) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(PRUNE_EVERY);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = every.tick() => {
                    limits.prune(Instant::now());
                    let _ = open_bucket(&js).await;
                },
            }
        }
    });
}

/// Token buckets per key: `capacity` requests at once, one more every `refill`.
pub struct Limiter<K> {
    capacity: f64,
    refill: Duration,
    buckets: Mutex<HashMap<K, Bucket>>,
}

#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    at: Instant,
}

impl<K: Hash + Eq> Limiter<K> {
    pub fn new(capacity: u32, refill: Duration) -> Self {
        Self {
            capacity: f64::from(capacity),
            refill,
            buckets: Mutex::default(),
        }
    }

    /// Takes a token for `key`; `Err` says how long until one is back.
    pub fn check(&self, key: K, now: Instant) -> Result<(), Duration> {
        self.take(key, now).map(|_| ())
    }

    fn take(&self, key: K, now: Instant) -> Result<f64, Duration> {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bucket = buckets.entry(key).or_insert(Bucket {
            tokens: self.capacity,
            at: now,
        });
        bucket.tokens = self.tokens_at(*bucket, now);
        bucket.at = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(bucket.tokens)
        } else {
            Err(self.refill.mul_f64(1.0 - bucket.tokens))
        }
    }

    /// Gives back a token taken with [`Self::check`], up to the capacity.
    pub fn refund(&self, key: &K, now: Instant) {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(bucket) = buckets.get_mut(key) {
            bucket.tokens = (self.tokens_at(*bucket, now) + 1.0).min(self.capacity);
            bucket.at = now;
        }
    }

    fn tokens_at(&self, bucket: Bucket, now: Instant) -> f64 {
        let refilled =
            now.saturating_duration_since(bucket.at).as_secs_f64() / self.refill.as_secs_f64();
        (bucket.tokens + refilled).min(self.capacity)
    }

    /// Drops buckets that are full again: a new one would be the same.
    fn prune(&self, now: Instant) {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        buckets.retain(|_, bucket| self.tokens_at(*bucket, now) < self.capacity);
    }
}

fn reset_epoch(until_full: Duration) -> u64 {
    let reset = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        + until_full;
    reset.as_secs() + u64::from(reset.subsec_nanos() > 0)
}

/// Live streams (`/live`, `/obs/audio/live`) one OAuth grant may hold open.
pub const MAX_OAUTH_STREAMS_PER_GRANT: usize = 20;
/// Live streams all of one user's OAuth grants may hold open together.
pub const MAX_OAUTH_STREAMS_PER_USER: usize = 50;

/// Counts the open streams per grant and per user, on this process.
pub struct OpenStreams {
    per_grant: usize,
    per_user: usize,
    open: Arc<Mutex<StreamCounts>>,
}

#[derive(Default)]
struct StreamCounts {
    grants: HashMap<Uuid, usize>,
    users: HashMap<Uuid, usize>,
}

impl OpenStreams {
    pub fn new(per_grant: usize, per_user: usize) -> Self {
        Self {
            per_grant,
            per_user,
            open: Arc::default(),
        }
    }

    /// A place for one more stream, held until the [`StreamSlot`] is dropped;
    /// `None` when the grant or the user already holds the most allowed.
    pub fn open(&self, grant_id: Uuid, user_id: Uuid) -> Option<StreamSlot> {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let grant = open.grants.get(&grant_id).copied().unwrap_or(0);
        let user = open.users.get(&user_id).copied().unwrap_or(0);
        if grant >= self.per_grant || user >= self.per_user {
            return None;
        }
        open.grants.insert(grant_id, grant + 1);
        open.users.insert(user_id, user + 1);
        Some(StreamSlot {
            open: self.open.clone(),
            grant_id,
            user_id,
        })
    }

    /// Takes a place for an OAuth app's stream, or 429 `too_many_streams`.
    pub fn open_or_reject(&self, grant_id: Uuid, user_id: Uuid) -> Result<StreamSlot, ApiError> {
        self.open(grant_id, user_id).ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "too_many_streams",
                "Too many live streams are open for this app or user; close one first",
            )
        })
    }
}

/// One open stream, counted until dropped.
pub struct StreamSlot {
    open: Arc<Mutex<StreamCounts>>,
    grant_id: Uuid,
    user_id: Uuid,
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let StreamCounts { grants, users } = &mut *open;
        for (counts, key) in [(grants, self.grant_id), (users, self.user_id)] {
            if let Some(count) = counts.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    counts.remove(&key);
                }
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct RequestLimits {
    pub(crate) limits: Arc<RateLimits>,
    pub(crate) client_ip_header: Option<HeaderName>,
}

impl FromRef<ApiState> for RequestLimits {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            limits: state.limits.clone(),
            client_ip_header: state.client_ip_header.clone(),
        }
    }
}

impl RequestLimits {
    pub(crate) fn ip(&self, request: &Request) -> Option<IpAddr> {
        let peer = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(address)| address.ip());
        client_ip(request.headers(), self.client_ip_header.as_ref(), peer)
    }

    pub(crate) async fn oauth_token(
        &self,
        client_id: Option<&str>,
        ip: Option<IpAddr>,
    ) -> Result<(), Duration> {
        let client_id = client_id.filter(|id| {
            id.strip_prefix(common::tokens::OAUTH_CLIENT_ID_PREFIX)
                .is_some_and(|suffix| {
                    suffix.len() == 43
                        && suffix
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                })
        });
        let ip = ip.map_or_else(|| "unknown".to_owned(), |address| address.to_string());
        let key = format!("{}:{ip}", client_id.unwrap_or("unknown"));
        self.limits
            .check("oauth-token", &self.limits.oauth_token, key)
            .await
    }
}

pub(crate) fn v1_layers<S>(
    router: axum::Router<S>,
    env: AuthEnv,
    limits: RequestLimits,
) -> axum::Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router
        .fallback(|| async { axum::http::StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(
            (env, limits),
            limit_oauth_grant,
        ))
        .layer(axum::middleware::from_fn(cors::allow))
}

async fn limit_oauth_grant(
    State((env, state)): State<(AuthEnv, RequestLimits)>,
    mut request: Request,
    next: Next,
) -> Response {
    let token = match bearer_header(request.headers()) {
        BearerHeader::Absent => return next.run(request).await,
        BearerHeader::Malformed => None,
        BearerHeader::Token(token) => Some(token),
    };
    let ip = state.ip(&request);
    if let Some(ip) = ip
        && let Err(wait) = state
            .limits
            .check(
                "oauth-invalid-bearer",
                &state.limits.oauth_invalid_bearer,
                ip,
            )
            .await
    {
        return no_grant_headers(&state, ApiError::rate_limited(wait).into_response());
    }
    let Some(token) = token else {
        return next.run(request).await;
    };
    let active =
        match db::oauth::lookup_active_access_token(&env.db, &common::tokens::hash_text(token))
            .await
        {
            Ok(active) => active,
            Err(error) => return ApiError::from(error).into_response(),
        };
    let ids = active.as_ref().map(|token| (token.grant_id, token.user.id));
    request.extensions_mut().insert(ResolvedBearer(active));
    let Some((grant_id, user_id)) = ids else {
        return next.run(request).await;
    };
    if let Some(ip) = ip {
        state
            .limits
            .refund(
                "oauth-invalid-bearer",
                &state.limits.oauth_invalid_bearer,
                ip,
            )
            .await;
    }
    if let Err(wait) = state
        .limits
        .check("oauth-users", &state.limits.oauth_users, user_id)
        .await
    {
        return grant_headers(
            ApiError::rate_limited(wait).into_response(),
            state.limits.oauth_grants.capacity as u32,
            0,
            reset_epoch(wait),
        );
    }
    let (limit, remaining, reset, response) = match state.limits.oauth_grant(grant_id).await {
        Ok((limit, remaining, reset)) => (limit, remaining, reset, next.run(request).await),
        Err((limit, remaining, reset, wait)) => (
            limit,
            remaining,
            reset,
            ApiError::rate_limited(wait).into_response(),
        ),
    };
    grant_headers(response, limit, remaining, reset)
}

fn no_grant_headers(state: &RequestLimits, response: Response) -> Response {
    grant_headers(
        response,
        state.limits.oauth_grants.capacity as u32,
        0,
        reset_epoch(Duration::ZERO),
    )
}

fn grant_headers(mut response: Response, limit: u32, remaining: u32, reset: u64) -> Response {
    for (name, value) in [
        ("x-ratelimit-limit", HeaderValue::from(limit)),
        ("x-ratelimit-remaining", HeaderValue::from(remaining)),
        ("x-ratelimit-reset", HeaderValue::from(reset)),
    ] {
        response.headers_mut().insert(name, value);
    }
    response
}

/// The per-IP limits, as middleware in front of every route.
pub(crate) async fn limit_requests(
    State(state): State<RequestLimits>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    // Stripe retries on its own and may send bursts; the signature guards it.
    if path == "/billing/webhook"
        || (cors::v1_path(path) && has_bearer_header(request.headers()))
        || (cors::surface(path) && cors::is_preflight(&request))
    {
        return next.run(request).await;
    }

    if let Some(ip) = state.ip(&request) {
        let now = Instant::now();
        let mut result = state.limits.requests.check(ip, now);
        if result.is_ok() && is_sign_in(path) {
            result = state
                .limits
                .check("sign-in", &state.limits.sign_in, ip)
                .await;
        }
        if result.is_ok() && is_pairing_code(path) {
            result = state
                .limits
                .check(
                    "pairing-network",
                    &state.limits.pairing_networks,
                    network(ip),
                )
                .await;
        }
        if let Err(wait) = result {
            let mut response = ApiError::rate_limited(wait).into_response();
            if cors::surface(path) {
                cors::headers(response.headers_mut());
            }
            return response;
        }
    }

    next.run(request).await
}

/// The visitor's address: the configured proxy header if it holds one, else the
/// connection's. With several `x-forwarded-for` entries, the last is the one
/// our proxy added.
fn client_ip(
    headers: &HeaderMap,
    header: Option<&HeaderName>,
    peer: Option<IpAddr>,
) -> Option<IpAddr> {
    header
        .and_then(|name| headers.get(name))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit(',').next())
        .and_then(|value| value.trim().parse().ok())
        .or(peer)
}

/// Routes that start or finish a sign-in or account link (not `/auth/me` etc.).
fn is_sign_in(path: &str) -> bool {
    path.strip_prefix("/auth/")
        .is_some_and(|rest| !matches!(rest, "me" | "providers" | "logout"))
        || matches!(path, "/connect/pair" | "/connect/pair/poll")
}

/// Routes that take a Connect pairing code: the preview and the confirmation.
fn is_pairing_code(path: &str) -> bool {
    if let Some(code) = path.strip_prefix("/connect/pair/") {
        return code != "poll";
    }
    let segments: Vec<&str> = path.split('/').collect();
    matches!(
        segments.as_slice(),
        ["", "workspaces", _, "switchers", _, "connect", "pair"]
    )
}

/// The address's network: IPv6 clients usually hold a whole /64.
fn network(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(std::net::Ipv6Addr::from(
                u128::from(v6) & !u128::from(u64::MAX),
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{Limiter, client_ip, is_pairing_code, is_sign_in, network};
    use axum::http::{HeaderMap, HeaderName, HeaderValue};
    use std::{
        net::IpAddr,
        time::{Duration, Instant},
    };

    #[test]
    fn open_streams_are_capped_per_grant_and_per_user_until_closed() {
        let streams = super::OpenStreams::new(2, 3);
        let (user, other_user) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let (grant, second_grant) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let first = streams.open(grant, user).unwrap();
        let _second = streams.open(grant, user).unwrap();
        assert!(streams.open(grant, user).is_none());
        let _third = streams.open(second_grant, user).unwrap();
        assert!(streams.open(second_grant, user).is_none());
        assert!(streams.open(uuid::Uuid::new_v4(), other_user).is_some());
        let error = streams.open_or_reject(grant, user).err().unwrap();
        assert_eq!(
            axum::response::IntoResponse::into_response(error).status(),
            axum::http::StatusCode::TOO_MANY_REQUESTS
        );
        drop(first);
        assert!(streams.open(grant, user).is_some());
    }

    #[tokio::test]
    async fn outbound_requests_use_an_independent_budget_for_each_user() {
        use axum::response::IntoResponse;

        let limits = super::RateLimits::default();
        let user = uuid::Uuid::new_v4();
        for _ in 0..20 {
            assert!(limits.outbound(user).await.is_ok());
        }
        let response = limits.outbound(user).await.unwrap_err().into_response();
        assert_eq!(response.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
        assert!(
            response
                .headers()
                .contains_key(axum::http::header::RETRY_AFTER)
        );
        assert!(limits.outbound(uuid::Uuid::new_v4()).await.is_ok());
    }

    #[tokio::test]
    async fn backend_failure_and_timeout_preserve_local_limits() {
        let local = super::Limiter::new(1, Duration::from_secs(60));
        for expected in [true, false] {
            let result = super::with_fallback(
                async { Err(live::coordination::Error::Nats("unavailable".into())) },
                || local.check("user", Instant::now()),
                Duration::from_secs(60),
            )
            .await;
            assert_eq!(result.is_ok(), expected);
        }
        assert!(
            super::with_fallback(
                std::future::pending(),
                || local.check("other", Instant::now()),
                Duration::from_secs(60)
            )
            .await
            .is_ok()
        );
        assert!(
            super::with_fallback(
                async { Ok(false) },
                || panic!("shared rejection fell back"),
                Duration::from_secs(60)
            )
            .await
            .is_err()
        );
        assert!(
            super::with_fallback(
                async { Ok(true) },
                || panic!("shared success consumed fallback"),
                Duration::from_secs(60)
            )
            .await
            .is_ok()
        );
    }

    #[tokio::test]
    #[ignore = "requires NATS with JetStream on port 4222"]
    async fn replicas_share_one_budget_and_encode_ipv6_keys() {
        let js = async_nats::jetstream::new(async_nats::connect("127.0.0.1:4222").await.unwrap());
        let name = format!("api_limits_{}", uuid::Uuid::new_v4().simple());
        let store = js
            .create_key_value(async_nats::jetstream::kv::Config {
                bucket: name.clone(),
                storage: async_nats::jetstream::stream::StorageType::Memory,
                max_age: super::BUCKET_MAX_AGE,
                ..Default::default()
            })
            .await
            .unwrap();
        let one = super::RateLimits::shared(store.clone());
        let two = super::RateLimits::shared(store);
        let user = uuid::Uuid::new_v4();
        for replica in [&one, &two, &one, &two, &one] {
            assert!(replica.export(user).await.is_ok());
        }
        assert!(one.export(user).await.is_err());
        assert!(two.export(user).await.is_err());
        let ip: IpAddr = "2001:db8::1".parse().unwrap();
        for replica in [&one, &two] {
            assert!(replica.check("sign-in", &replica.sign_in, ip).await.is_ok());
        }
        js.delete_key_value(name).await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires NATS with JetStream on port 4222"]
    async fn replicas_share_wrong_pairing_codes_for_an_hour() {
        let js = async_nats::jetstream::new(async_nats::connect("127.0.0.1:4222").await.unwrap());
        // An existing bucket from before is kept long enough for the hourly cap.
        let _ = js.delete_key_value(super::BUCKET).await;
        js.create_key_value(async_nats::jetstream::kv::Config {
            bucket: super::BUCKET.to_owned(),
            storage: async_nats::jetstream::stream::StorageType::Memory,
            max_age: Duration::from_secs(310),
            ..Default::default()
        })
        .await
        .unwrap();
        let store = super::open_bucket(&js).await.unwrap();
        let status = store.status().await.unwrap();
        assert_eq!(status.info.config.max_age, super::BUCKET_MAX_AGE);

        let one = super::RateLimits::shared(store.clone());
        let two = super::RateLimits::shared(store);
        let user = uuid::Uuid::new_v4();
        for replica in [&one, &two].into_iter().cycle().take(10) {
            replica.pairing_attempt(user).await.unwrap();
        }
        let response = axum::response::IntoResponse::into_response(
            two.pairing_attempt(user).await.unwrap_err(),
        );
        assert_eq!(response.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
        assert!(one.pairing_attempt(uuid::Uuid::new_v4()).await.is_ok());
        js.delete_key_value(super::BUCKET).await.unwrap();
    }

    #[test]
    fn a_bucket_empties_refills_and_says_how_long_to_wait() {
        let limiter = Limiter::new(3, Duration::from_secs(2));
        let start = Instant::now();
        for _ in 0..3 {
            assert!(limiter.check("a", start).is_ok());
        }
        assert_eq!(limiter.check("a", start), Err(Duration::from_secs(2)));
        // Other keys have buckets of their own.
        assert!(limiter.check("b", start).is_ok());

        let later = start + Duration::from_secs(1);
        assert_eq!(limiter.check("a", later), Err(Duration::from_secs(1)));
        assert!(limiter.check("a", start + Duration::from_secs(2)).is_ok());
        // Never more than the capacity, however long it waited.
        let much_later = start + Duration::from_secs(3600);
        for _ in 0..3 {
            assert!(limiter.check("a", much_later).is_ok());
        }
        assert!(limiter.check("a", much_later).is_err());
    }

    #[test]
    fn pruning_forgets_only_full_buckets() {
        let limiter = Limiter::new(2, Duration::from_secs(1));
        let start = Instant::now();
        limiter.check("used", start).unwrap();
        limiter.prune(start);
        assert_eq!(limiter.buckets.lock().unwrap().len(), 1);
        limiter.prune(start + Duration::from_secs(1));
        assert!(limiter.buckets.lock().unwrap().is_empty());
    }

    #[test]
    fn the_client_ip_comes_from_the_configured_header_or_the_connection() {
        let peer: IpAddr = "10.0.0.2".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.7"));
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("198.51.100.1, 2001:db8::1"),
        );
        headers.insert("x-real-ip", HeaderValue::from_static("nonsense"));

        let ip = |header: Option<&'static str>| {
            let header = header.map(HeaderName::from_static);
            client_ip(&headers, header.as_ref(), Some(peer))
                .unwrap()
                .to_string()
        };
        assert_eq!(ip(Some("cf-connecting-ip")), "203.0.113.7");
        assert_eq!(ip(Some("x-forwarded-for")), "2001:db8::1");
        // Not configured: headers are the client's to make up.
        assert_eq!(ip(None), "10.0.0.2");
        // Configured but missing or garbage: the connection.
        assert_eq!(ip(Some("x-client-ip")), "10.0.0.2");
        assert_eq!(ip(Some("x-real-ip")), "10.0.0.2");
    }

    #[test]
    fn sign_in_routes_are_the_oauth_and_dev_login_ones() {
        assert!(is_sign_in("/auth/twitch"));
        assert!(is_sign_in("/auth/kick/callback"));
        assert!(is_sign_in("/auth/link/twitch"));
        assert!(is_sign_in("/auth/dev-login"));
        assert!(!is_sign_in("/auth/me"));
        assert!(!is_sign_in("/auth/providers"));
        assert!(!is_sign_in("/auth/logout"));
        assert!(!is_sign_in("/workspaces"));
        assert!(is_sign_in("/connect/pair"));
        assert!(is_sign_in("/connect/pair/poll"));
    }

    #[tokio::test]
    async fn wrong_pairing_codes_lock_out_the_user_but_not_others() {
        let limits = super::RateLimits::default();
        let user = uuid::Uuid::new_v4();
        let start = Instant::now();
        for attempt in 0..10 {
            // Spread out so only the wrong-code cap can stop them.
            limits.pairing_attempts.buckets.lock().unwrap().clear();
            assert!(limits.pairing_attempt(user).await.is_ok(), "try {attempt}");
        }
        limits.pairing_attempts.buckets.lock().unwrap().clear();
        let response = axum::response::IntoResponse::into_response(
            limits.pairing_attempt(user).await.unwrap_err(),
        );
        assert_eq!(response.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
        assert!(
            response
                .headers()
                .contains_key(axum::http::header::RETRY_AFTER)
        );
        assert!(limits.pairing_attempt(uuid::Uuid::new_v4()).await.is_ok());
        // One wrong code is forgiven every 6 minutes.
        let later = start + Duration::from_secs(361);
        assert!(limits.pairing_failures.check(user, later).is_ok());
    }

    #[tokio::test]
    async fn pairing_code_tries_are_limited_per_user_even_when_right() {
        let limits = super::RateLimits::default();
        let user = uuid::Uuid::new_v4();
        for _ in 0..10 {
            assert!(limits.pairing_attempt(user).await.is_ok());
        }
        assert!(limits.pairing_attempt(user).await.is_err());
    }

    #[tokio::test]
    async fn right_pairing_codes_are_not_counted_as_wrong() {
        let limits = super::RateLimits::default();
        let user = uuid::Uuid::new_v4();
        for _ in 0..30 {
            limits.pairing_attempts.buckets.lock().unwrap().clear();
            assert!(limits.pairing_attempt(user).await.is_ok());
            limits.pairing_succeeded(user).await;
        }
    }

    #[test]
    fn a_refund_returns_a_token_up_to_the_capacity() {
        let limiter = Limiter::new(1, Duration::from_secs(60));
        let now = Instant::now();
        assert!(limiter.check("a", now).is_ok());
        assert!(limiter.check("a", now).is_err());
        limiter.refund(&"a", now);
        limiter.refund(&"a", now);
        assert!(limiter.check("a", now).is_ok());
        assert!(limiter.check("a", now).is_err());
    }

    #[test]
    fn pairing_code_routes_are_preview_and_confirm() {
        assert!(is_pairing_code("/connect/pair/ABCD-EFGH"));
        assert!(is_pairing_code(
            "/workspaces/7c3f/switchers/9a1b/connect/pair"
        ));
        assert!(!is_pairing_code("/connect/pair"));
        assert!(!is_pairing_code("/connect/pair/poll"));
        assert!(!is_pairing_code(
            "/workspaces/7c3f/switchers/9a1b/connect/devices"
        ));
        assert!(!is_pairing_code(
            "/workspaces/7c3f/switchers/9a1b/connect/pair/x"
        ));
    }

    #[test]
    fn ipv6_clients_share_a_budget_per_64() {
        let ip = |text: &str| network(text.parse().unwrap()).to_string();
        assert_eq!(ip("2001:db8:1:2:aaaa::1"), "2001:db8:1:2::");
        assert_eq!(ip("2001:db8:1:2:ffff:ffff:ffff:ffff"), "2001:db8:1:2::");
        assert_ne!(ip("2001:db8:1:3::1"), "2001:db8:1:2::");
        assert_eq!(ip("203.0.113.7"), "203.0.113.7");
        assert_eq!(ip("::ffff:203.0.113.7"), "203.0.113.7");
    }
}
