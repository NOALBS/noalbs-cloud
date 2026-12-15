use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration as StdDuration, Instant},
};

use chrono::Duration;
use common::crypto::DataKey;
use db::{
    DbPool,
    chat::{ChatPlatform, GrantStatus, TokenOwner},
    stream_info::Destination,
};
use futures_util::{StreamExt, stream};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{Control, tokens};

#[derive(Clone)]
pub struct Provider {
    pub client_id: String,
    pub client_secret: String,
    pub auth_base: String,
    pub api_base: String,
}

pub struct Providers {
    pub http: Client,
    pub key: DataKey,
    pub twitch: Option<Provider>,
    pub kick: Option<Provider>,
    pub youtube: Option<Provider>,
    pub youtube_categories: Arc<YouTubeCategoryCache>,
}

const YOUTUBE_CATEGORY_TTL: StdDuration = StdDuration::from_secs(24 * 60 * 60);
const YOUTUBE_CATEGORY_LOCALE: CategoryLocale = CategoryLocale {
    region: "US",
    language: None,
};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct CategoryLocale {
    region: &'static str,
    language: Option<&'static str>,
}

struct CachedCategories {
    expires_at: Instant,
    categories: Vec<Category>,
}

#[derive(Default)]
pub struct YouTubeCategoryCache {
    entries: Mutex<HashMap<CategoryLocale, CachedCategories>>,
}

impl YouTubeCategoryCache {
    async fn get_or_load(
        &self,
        locale: CategoryLocale,
        load: impl AsyncFnOnce() -> Result<Vec<Category>, Error>,
    ) -> Result<Vec<Category>, Error> {
        let mut entries = self.entries.lock().await;
        if let Some(cached) = entries.get(&locale)
            && cached.expires_at > Instant::now()
        {
            return Ok(cached.categories.clone());
        }
        let categories = load().await?;
        entries.insert(
            locale,
            CachedCategories {
                expires_at: Instant::now() + YOUTUBE_CATEGORY_TTL,
                categories: categories.clone(),
            },
        );
        Ok(categories)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub twitch: Option<TwitchFields>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TwitchFields {
    pub broadcaster_language: Option<String>,
    pub content_classification_labels: Option<Vec<Classification>>,
    pub is_branded_content: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Classification {
    pub id: String,
    pub is_enabled: bool,
}

fn editable_twitch_classification(id: &str) -> bool {
    id != "MatureGame"
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub channel_id: Uuid,
    pub category_id: Option<String>,
    pub broadcast_id: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Outcome {
    pub channel_id: Uuid,
    pub status: &'static str,
    pub message: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Category {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Broadcast {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub category_id: Option<String>,
    pub scheduled_start_time: Option<String>,
}

#[derive(Debug, Default, Serialize, ToSchema)]
pub struct Metadata {
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub category: Option<Category>,
    pub twitch: Option<TwitchFields>,
    pub broadcast_id: Option<String>,
}

#[derive(Debug)]
pub enum Error {
    Database(db::Error),
    NotLinked,
    NeedsConsent,
    NotConfigured,
    NoBroadcast,
    ChooseBroadcast,
    TooMany,
    Invalid(&'static str),
    RateLimited,
    Upstream,
}

impl From<db::Error> for Error {
    fn from(error: db::Error) -> Self {
        Self::Database(error)
    }
}

impl Error {
    pub fn details(&self) -> (&'static str, &'static str) {
        match self {
            Self::NotLinked => ("not_linked", "Channel not linked to this switcher"),
            Self::NeedsConsent => ("needs_consent", "Authorize stream editing for this channel"),
            Self::NotConfigured => ("not_configured", "Provider is not configured"),
            Self::NoBroadcast => ("no_broadcast", "No matching YouTube broadcast"),
            Self::ChooseBroadcast => ("choose_broadcast", "Choose a YouTube broadcast"),
            Self::TooMany => (
                "too_many_targets",
                "Select between 1 and 32 distinct channels",
            ),
            Self::Invalid(message) => ("invalid_field", message),
            Self::RateLimited => ("rate_limited", "Provider rate limit or quota exceeded"),
            Self::Database(_) | Self::Upstream => {
                ("upstream_error", "Could not access stream information")
            }
        }
    }
}

impl Providers {
    fn get(&self, platform: ChatPlatform) -> Result<&Provider, Error> {
        match platform {
            ChatPlatform::Twitch => self.twitch.as_ref(),
            ChatPlatform::Kick => self.kick.as_ref(),
            ChatPlatform::YouTube => self.youtube.as_ref(),
        }
        .ok_or(Error::NotConfigured)
    }

    async fn access_token(
        &self,
        pool: &DbPool,
        grant_id: Uuid,
        rejected: Option<&str>,
    ) -> Result<String, Error> {
        self.token_valid_for(pool, grant_id, rejected, Duration::minutes(2))
            .await
    }

    pub async fn keep_token_alive(&self, pool: &DbPool, grant_id: Uuid) -> Result<(), Error> {
        self.token_valid_for(pool, grant_id, None, Duration::hours(1))
            .await
            .map(|_| ())
    }

    async fn token_valid_for(
        &self,
        pool: &DbPool,
        grant_id: Uuid,
        rejected: Option<&str>,
        margin: Duration,
    ) -> Result<String, Error> {
        tokens::access_token(
            pool,
            &self.key,
            TokenOwner::StreamInfo(grant_id),
            margin,
            rejected,
            |platform, refresh| async move { self.refresh(platform, &refresh).await },
            |_, error| matches!(error, Error::NeedsConsent),
        )
        .await
        .map_err(|error| match error {
            tokens::Error::Missing => Error::NeedsConsent,
            tokens::Error::Invalid => Error::Upstream,
            tokens::Error::Db(error) => Error::Database(error),
            tokens::Error::Refresh(error) => error,
        })
    }

    async fn refresh(
        &self,
        platform: ChatPlatform,
        refresh: &str,
    ) -> Result<tokens::Renewed, Error> {
        let provider = self.get(platform)?;
        let path = match platform {
            ChatPlatform::Twitch => "/oauth2/token",
            ChatPlatform::Kick => "/oauth/token",
            ChatPlatform::YouTube => "/token",
        };
        let response = self
            .http
            .post(format!("{}{path}", provider.auth_base))
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh),
                ("client_id", &provider.client_id),
                ("client_secret", &provider.client_secret),
            ])
            .send()
            .await
            .map_err(|_| Error::Upstream)?;
        let status = response.status();
        if status == StatusCode::BAD_REQUEST || status == StatusCode::UNAUTHORIZED {
            let body = response.json::<Value>().await.unwrap_or_default();
            let message = body["message"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if body["error"] == "invalid_grant"
                || message.contains("invalid refresh token")
                || message.contains("refresh token is invalid")
            {
                return Err(Error::NeedsConsent);
            }
            return Err(Error::Upstream);
        }
        let reply: RefreshReply = decode(response).await?;
        Ok(tokens::Renewed {
            access_token: reply.access_token,
            refresh_token: reply.refresh_token,
            expires_in: reply.expires_in,
        })
    }

    pub async fn validate_twitch(&self, pool: &DbPool, grant_id: Uuid) -> Result<(), Error> {
        let provider = self.get(ChatPlatform::Twitch)?;
        let token = self.access_token(pool, grant_id, None).await?;
        let request = |token: &str| {
            self.http
                .get(format!("{}/oauth2/validate", provider.auth_base))
                .header("Authorization", format!("OAuth {token}"))
        };
        let mut response = request(&token).send().await.map_err(|_| Error::Upstream)?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let fresh = self.access_token(pool, grant_id, Some(&token)).await?;
            response = request(&fresh).send().await.map_err(|_| Error::Upstream)?;
        }
        check(response).await.map(|_| ())
    }

    async fn with_channel(
        &self,
        pool: &DbPool,
        channel: &Destination,
        request: impl Fn(&Provider, &str) -> RequestBuilder,
    ) -> Result<Response, Error> {
        let id = active_grant(channel)?;
        let provider = self.get(channel.platform)?;
        let token = self.access_token(pool, id, None).await?;
        let mut response = request(provider, &token)
            .send()
            .await
            .map_err(|_| Error::Upstream)?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let fresh = self.access_token(pool, id, Some(&token)).await?;
            response = request(provider, &fresh)
                .send()
                .await
                .map_err(|_| Error::Upstream)?;
        }
        check(response).await
    }
}

fn active_grant(channel: &Destination) -> Result<Uuid, Error> {
    channel
        .grant_id
        .filter(|_| channel.grant_status == Some(GrantStatus::Active))
        .ok_or(Error::NeedsConsent)
}

#[derive(Deserialize)]
struct RefreshReply {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

async fn check(response: Response) -> Result<Response, Error> {
    match response.status() {
        status if status.is_success() => Ok(response),
        StatusCode::TOO_MANY_REQUESTS => Err(Error::RateLimited),
        StatusCode::UNAUTHORIZED => Err(Error::NeedsConsent),
        StatusCode::FORBIDDEN => {
            let body = response.json::<Value>().await.unwrap_or_default();
            match body
                .pointer("/error/errors/0/reason")
                .and_then(Value::as_str)
            {
                Some(
                    "quotaExceeded"
                    | "dailyLimitExceeded"
                    | "rateLimitExceeded"
                    | "userRateLimitExceeded",
                ) => Err(Error::RateLimited),
                Some("insufficientPermissions") => Err(Error::NeedsConsent),
                _ => Err(Error::Upstream),
            }
        }
        StatusCode::BAD_REQUEST => Err(Error::Invalid("Provider rejected the stream information")),
        _ => Err(Error::Upstream),
    }
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, Error> {
    check(response)
        .await?
        .json()
        .await
        .map_err(|_| Error::Upstream)
}

fn channel_request(
    http: &Client,
    provider: &Provider,
    method: reqwest::Method,
    platform: ChatPlatform,
    id: &str,
    token: &str,
) -> RequestBuilder {
    match platform {
        ChatPlatform::Twitch => http
            .request(method, format!("{}/helix/channels", provider.api_base))
            .header("Client-Id", &provider.client_id)
            .query(&[("broadcaster_id", id)]),
        ChatPlatform::Kick => {
            http.request(method, format!("{}/public/v1/channels", provider.api_base))
        }
        ChatPlatform::YouTube => unreachable!("YouTube stream info uses live broadcasts"),
    }
    .bearer_auth(token)
}

fn insert<T: Serialize>(
    object: &mut serde_json::Map<String, Value>,
    field: &str,
    value: &Option<T>,
) {
    if let Some(value) = value {
        object.insert(field.to_owned(), json!(value));
    }
}

fn metadata_payload(
    platform: ChatPlatform,
    fields: &Fields,
    target: &Target,
) -> Result<serde_json::Map<String, Value>, Error> {
    let mut body = serde_json::Map::new();
    if let Some(title) = &fields.title {
        let max = match platform {
            ChatPlatform::YouTube => 100,
            ChatPlatform::Twitch => 140,
            ChatPlatform::Kick => usize::MAX,
        };
        if title.trim().is_empty()
            || title.chars().count() > max
            || (platform == ChatPlatform::YouTube && title.contains(['<', '>']))
        {
            return Err(Error::Invalid("Invalid title for this provider"));
        }
    }
    if let Some(tags) = &fields.tags
        && platform != ChatPlatform::YouTube
    {
        if tags.iter().any(|tag| tag.trim().is_empty()) {
            return Err(Error::Invalid("Tags cannot be empty"));
        }
        match platform {
            ChatPlatform::Twitch
                if tags.len() > 10
                    || tags.iter().any(|tag| {
                        tag.chars().count() > 25 || !tag.chars().all(char::is_alphanumeric)
                    }) =>
            {
                return Err(Error::Invalid(
                    "Twitch accepts up to 10 alphanumeric tags of 25 characters each",
                ));
            }
            ChatPlatform::Kick if tags.len() > 10 => {
                return Err(Error::Invalid("Kick accepts up to 10 tags"));
            }
            _ => {}
        }
    }
    if platform != ChatPlatform::YouTube && target.broadcast_id.is_some() {
        return Err(Error::Invalid("Only YouTube takes a broadcast ID"));
    }
    match platform {
        ChatPlatform::Twitch => {
            insert(&mut body, "title", &fields.title);
            insert(&mut body, "tags", &fields.tags);
            if let Some(category) = &target.category_id {
                if category.is_empty() || !category.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(Error::Invalid("Invalid Twitch category ID"));
                }
                body.insert("game_id".into(), json!(category));
            }
            if let Some(twitch) = &fields.twitch {
                if let Some(language) = &twitch.broadcaster_language
                    && language != "other"
                    && !(language.len() == 2
                        && language.bytes().all(|byte| byte.is_ascii_lowercase()))
                {
                    return Err(Error::Invalid("Invalid Twitch language code"));
                }
                if let Some(labels) = &twitch.content_classification_labels {
                    let labels: Vec<_> = labels
                        .iter()
                        .filter(|label| editable_twitch_classification(&label.id))
                        .collect();
                    let mut ids = std::collections::HashSet::new();
                    if labels.len() > 20
                        || labels.iter().any(|label| {
                            label.id.is_empty() || label.id.len() > 64 || !ids.insert(&label.id)
                        })
                    {
                        return Err(Error::Invalid("Invalid Twitch classification labels"));
                    }
                    if !labels.is_empty() {
                        body.insert("content_classification_labels".into(), json!(labels));
                    }
                }
                insert(
                    &mut body,
                    "broadcaster_language",
                    &twitch.broadcaster_language,
                );
                insert(&mut body, "is_branded_content", &twitch.is_branded_content);
            }
        }
        ChatPlatform::Kick => {
            insert(&mut body, "stream_title", &fields.title);
            insert(&mut body, "custom_tags", &fields.tags);
            if let Some(category) = &target.category_id {
                let id = category
                    .parse::<i64>()
                    .ok()
                    .filter(|id| *id > 0)
                    .ok_or(Error::Invalid("Invalid Kick category ID"))?;
                body.insert("category_id".into(), json!(id));
            }
        }
        ChatPlatform::YouTube => {
            insert(&mut body, "title", &fields.title);
            if let Some(description) = &fields.description
                && (description.chars().count() > 5000 || description.contains(['<', '>']))
            {
                return Err(Error::Invalid("Invalid YouTube description"));
            }
            insert(&mut body, "description", &fields.description);
            if let Some(id) = &target.category_id {
                if id.parse::<u32>().ok().filter(|value| *value > 0).is_none() {
                    return Err(Error::Invalid("Invalid YouTube category ID"));
                }
                body.insert("categoryId".into(), json!(id));
            }
        }
    }
    Ok(body)
}

#[derive(Deserialize)]
struct Items<T> {
    items: Vec<T>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct Data<T> {
    data: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleBroadcast {
    id: String,
    snippet: BroadcastSnippet,
    status: Option<BroadcastStatus>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BroadcastSnippet {
    title: String,
    channel_id: String,
    description: Option<String>,
    category_id: Option<String>,
    scheduled_start_time: Option<String>,
    scheduled_end_time: Option<String>,
}

impl From<GoogleBroadcast> for Broadcast {
    fn from(item: GoogleBroadcast) -> Self {
        Self {
            id: item.id,
            title: item.snippet.title,
            description: item.snippet.description,
            category_id: item.snippet.category_id,
            scheduled_start_time: item.snippet.scheduled_start_time,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BroadcastStatus {
    life_cycle_status: String,
}

#[derive(Serialize, ToSchema)]
pub struct BroadcastPage {
    pub broadcasts: Vec<Broadcast>,
    pub next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct TwitchChannel {
    title: String,
    tags: Vec<String>,
    game_id: String,
    game_name: String,
    broadcaster_language: String,
    content_classification_labels: Vec<String>,
    is_branded_content: bool,
}

#[derive(Deserialize)]
struct KickCategory {
    id: i64,
    name: String,
}

#[derive(Deserialize)]
struct KickChannel {
    stream_title: String,
    category: Option<KickCategory>,
    stream: Option<KickStream>,
}

#[derive(Deserialize)]
struct KickStream {
    custom_tags: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct TwitchCategory {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct VideoCategory {
    id: String,
    snippet: VideoCategorySnippet,
}

#[derive(Deserialize)]
struct VideoCategorySnippet {
    title: String,
    assignable: bool,
}

impl Providers {
    async fn broadcasts(
        &self,
        pool: &DbPool,
        channel: &Destination,
        filter: (&str, &str),
        page: Option<&str>,
    ) -> Result<Items<GoogleBroadcast>, Error> {
        if channel.platform != ChatPlatform::YouTube {
            return Err(Error::Invalid("This channel is not on YouTube"));
        }
        let response = self
            .with_channel(pool, channel, |provider, token| {
                let request = self
                    .http
                    .get(format!("{}/youtube/v3/liveBroadcasts", provider.api_base))
                    .bearer_auth(token)
                    .query(&[("part", "id,snippet,status"), filter]);
                if filter.0 == "id" {
                    request
                } else {
                    request
                        .query(&[("maxResults", "50"), ("broadcastType", "all")])
                        .query(&page.map(|page| [("pageToken", page)]).unwrap_or_default())
                }
            })
            .await?;
        let mut result: Items<GoogleBroadcast> = decode(response).await?;
        result
            .items
            .retain(|item| item.snippet.channel_id == channel.platform_id);
        Ok(result)
    }

    async fn resolve_broadcast(
        &self,
        pool: &DbPool,
        channel: &Destination,
        id: Option<&str>,
    ) -> Result<GoogleBroadcast, Error> {
        if let Some(id) = id {
            if id.len() != 11
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                return Err(Error::Invalid("Invalid YouTube broadcast ID"));
            }
            let result = self.broadcasts(pool, channel, ("id", id), None).await?;
            return result
                .items
                .into_iter()
                .find(|item| {
                    item.id == id
                        && item.status.as_ref().is_some_and(|status| {
                            matches!(
                                status.life_cycle_status.as_str(),
                                "created"
                                    | "ready"
                                    | "testStarting"
                                    | "testing"
                                    | "liveStarting"
                                    | "live"
                            )
                        })
                })
                .ok_or(Error::NoBroadcast);
        }
        let mut result = self
            .broadcasts(pool, channel, ("broadcastStatus", "active"), None)
            .await?;
        if result.items.len() > 1 || result.next_page_token.is_some() {
            return Err(Error::ChooseBroadcast);
        }
        result.items.pop().ok_or(Error::NoBroadcast)
    }

    async fn update(
        &self,
        pool: &DbPool,
        channel: &Destination,
        fields: &Fields,
        target: &Target,
    ) -> Result<(), Error> {
        let changes = metadata_payload(channel.platform, fields, target)?;
        if changes.is_empty() {
            return Err(Error::Invalid("No fields to update for this provider"));
        }
        if channel.platform == ChatPlatform::YouTube {
            let broadcast = self
                .resolve_broadcast(pool, channel, target.broadcast_id.as_deref())
                .await?;
            let snippet = broadcast_update_snippet(broadcast.snippet, changes)?;
            let body = json!({ "id": broadcast.id, "snippet": snippet });
            self.with_channel(pool, channel, |provider, token| {
                self.http
                    .put(format!("{}/youtube/v3/liveBroadcasts", provider.api_base))
                    .bearer_auth(token)
                    .query(&[("part", "snippet")])
                    .json(&body)
            })
            .await?;
        } else {
            self.with_channel(pool, channel, |provider, token| {
                channel_request(
                    &self.http,
                    provider,
                    reqwest::Method::PATCH,
                    channel.platform,
                    &channel.platform_id,
                    token,
                )
                .json(&changes)
            })
            .await?;
        }
        Ok(())
    }
}

fn broadcast_update_snippet(
    current: BroadcastSnippet,
    changes: serde_json::Map<String, Value>,
) -> Result<serde_json::Map<String, Value>, Error> {
    let scheduled_start = current.scheduled_start_time.ok_or(Error::Upstream)?;
    let mut snippet = serde_json::Map::from_iter([
        ("title".into(), json!(current.title)),
        ("scheduledStartTime".into(), json!(scheduled_start)),
    ]);
    insert(&mut snippet, "categoryId", &current.category_id);
    insert(&mut snippet, "description", &current.description);
    insert(
        &mut snippet,
        "scheduledEndTime",
        &current.scheduled_end_time,
    );
    snippet.extend(changes);
    Ok(snippet)
}

impl Control {
    pub async fn update_stream_info(
        &self,
        providers: &Providers,
        switcher: Uuid,
        fields: Fields,
        targets: Vec<Target>,
    ) -> Result<Vec<Outcome>, Error> {
        let mut ids = std::collections::HashSet::new();
        if targets.is_empty()
            || targets.len() > 32
            || targets.iter().any(|target| !ids.insert(target.channel_id))
        {
            return Err(Error::TooMany);
        }
        let channels = db::stream_info::destinations(&self.db, switcher).await?;
        Ok(stream::iter(targets.into_iter().map(|target| {
            let channel = channels
                .iter()
                .find(|channel| channel.id == target.channel_id);
            let fields = &fields;
            async move {
                let result = match channel {
                    Some(channel) => providers.update(&self.db, channel, fields, &target).await,
                    None => Err(Error::NotLinked),
                };
                let (status, message) = match result {
                    Ok(()) => ("updated", None),
                    Err(error) => {
                        let (status, message) = error.details();
                        (status, Some(message))
                    }
                };
                Outcome {
                    channel_id: target.channel_id,
                    status,
                    message,
                }
            }
        }))
        .buffered(4)
        .collect()
        .await)
    }

    pub async fn upcoming_broadcasts(
        &self,
        providers: &Providers,
        channel: &Destination,
        status: &str,
        page: Option<&str>,
    ) -> Result<BroadcastPage, Error> {
        if !matches!(status, "active" | "upcoming") {
            return Err(Error::Invalid("Choose active or upcoming broadcasts"));
        }
        let result = providers
            .broadcasts(&self.db, channel, ("broadcastStatus", status), page)
            .await?;
        Ok(BroadcastPage {
            broadcasts: result.items.into_iter().map(Broadcast::from).collect(),
            next_page_token: result.next_page_token,
        })
    }

    pub async fn current_stream_info(
        &self,
        providers: &Providers,
        channel: &Destination,
        broadcast_id: Option<&str>,
    ) -> Result<Metadata, Error> {
        match channel.platform {
            ChatPlatform::Twitch => {
                let response = providers
                    .with_channel(&self.db, channel, |provider, token| {
                        channel_request(
                            &providers.http,
                            provider,
                            reqwest::Method::GET,
                            channel.platform,
                            &channel.platform_id,
                            token,
                        )
                    })
                    .await?;
                let data: Data<TwitchChannel> = decode(response).await?;
                let row = data.data.into_iter().next().ok_or(Error::Upstream)?;
                Ok(Metadata {
                    title: Some(row.title),
                    tags: Some(row.tags),
                    category: (!row.game_id.is_empty()).then_some(Category {
                        id: row.game_id,
                        name: row.game_name,
                    }),
                    twitch: Some(TwitchFields {
                        broadcaster_language: Some(row.broadcaster_language),
                        content_classification_labels: Some(
                            row.content_classification_labels
                                .into_iter()
                                .filter(|id| editable_twitch_classification(id))
                                .map(|id| Classification {
                                    id,
                                    is_enabled: true,
                                })
                                .collect(),
                        ),
                        is_branded_content: Some(row.is_branded_content),
                    }),
                    ..Metadata::default()
                })
            }
            ChatPlatform::Kick => {
                let response = providers
                    .with_channel(&self.db, channel, |provider, token| {
                        channel_request(
                            &providers.http,
                            provider,
                            reqwest::Method::GET,
                            channel.platform,
                            &channel.platform_id,
                            token,
                        )
                    })
                    .await?;
                let data: Data<KickChannel> = decode(response).await?;
                let row = data.data.into_iter().next().ok_or(Error::Upstream)?;
                Ok(Metadata {
                    title: Some(row.stream_title),
                    tags: row.stream.and_then(|stream| stream.custom_tags),
                    category: row.category.map(|row| Category {
                        id: row.id.to_string(),
                        name: row.name,
                    }),
                    ..Metadata::default()
                })
            }
            ChatPlatform::YouTube => {
                let broadcast = providers
                    .resolve_broadcast(&self.db, channel, broadcast_id)
                    .await?;
                Ok(Metadata {
                    title: Some(broadcast.snippet.title),
                    description: broadcast.snippet.description,
                    category: broadcast.snippet.category_id.map(|id| Category {
                        id,
                        name: String::new(),
                    }),
                    broadcast_id: Some(broadcast.id),
                    ..Metadata::default()
                })
            }
        }
    }

    pub async fn stream_categories(
        &self,
        providers: &Providers,
        channel: &Destination,
        query: &str,
    ) -> Result<Vec<Category>, Error> {
        if (channel.platform == ChatPlatform::Twitch && query.is_empty())
            || (channel.platform == ChatPlatform::Kick && query.chars().count() < 3)
        {
            return Ok(Vec::new());
        }
        let mut categories = if channel.platform == ChatPlatform::YouTube {
            providers.youtube_category_list(&self.db, channel).await?
        } else {
            providers
                .search_categories(&self.db, channel, query)
                .await?
        };
        let query = query.to_lowercase();
        categories.sort_by_key(|row| {
            let name = row.name.to_lowercase();
            if name == query {
                0
            } else if !query.is_empty() && name.starts_with(&query) {
                1
            } else if !query.is_empty() && name.contains(&query) {
                2
            } else if channel.platform == ChatPlatform::YouTube && row.id == "20" {
                3
            } else {
                4
            }
        });
        Ok(categories)
    }
}

impl Providers {
    async fn youtube_category_list(
        &self,
        pool: &DbPool,
        channel: &Destination,
    ) -> Result<Vec<Category>, Error> {
        active_grant(channel)?;
        self.get(ChatPlatform::YouTube)?;
        let locale = YOUTUBE_CATEGORY_LOCALE;
        self.youtube_categories
            .get_or_load(locale, async || {
                let response = self
                    .with_channel(pool, channel, |provider, token| {
                        let mut request = self
                            .http
                            .get(format!("{}/youtube/v3/videoCategories", provider.api_base))
                            .query(&[("part", "snippet"), ("regionCode", locale.region)])
                            .bearer_auth(token);
                        if let Some(language) = locale.language {
                            request = request.query(&[("hl", language)]);
                        }
                        request
                    })
                    .await?;
                Ok(decode::<Items<VideoCategory>>(response)
                    .await?
                    .items
                    .into_iter()
                    .filter(|row| row.snippet.assignable)
                    .map(|row| Category {
                        id: row.id,
                        name: row.snippet.title,
                    })
                    .collect())
            })
            .await
    }

    async fn search_categories(
        &self,
        pool: &DbPool,
        channel: &Destination,
        query: &str,
    ) -> Result<Vec<Category>, Error> {
        let response = self
            .with_channel(pool, channel, |provider, token| {
                let http = &self.http;
                match channel.platform {
                    ChatPlatform::Twitch => http
                        .get(format!("{}/helix/search/categories", provider.api_base))
                        .header("Client-Id", &provider.client_id)
                        .query(&[("query", query), ("first", "20")]),
                    ChatPlatform::Kick => http
                        .get(format!("{}/public/v2/categories", provider.api_base))
                        .query(&[("name", query), ("limit", "20")]),
                    ChatPlatform::YouTube => unreachable!("YouTube uses a category list"),
                }
                .bearer_auth(token)
            })
            .await?;
        Ok(match channel.platform {
            ChatPlatform::Twitch => decode::<Data<TwitchCategory>>(response)
                .await?
                .data
                .into_iter()
                .map(|row| Category {
                    id: row.id,
                    name: row.name,
                })
                .collect(),
            ChatPlatform::Kick => decode::<Data<KickCategory>>(response)
                .await?
                .data
                .into_iter()
                .map(|row| Category {
                    id: row.id.to_string(),
                    name: row.name,
                })
                .collect(),
            ChatPlatform::YouTube => unreachable!("YouTube uses a category list"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_categories_are_cached_by_locale_for_24_hours() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let cache = YouTubeCategoryCache::default();
                let locale = YOUTUBE_CATEGORY_LOCALE;
                let localized = CategoryLocale {
                    language: Some("fr"),
                    ..locale
                };
                let categories = |name: &str| {
                    vec![Category {
                        id: "20".into(),
                        name: name.into(),
                    }]
                };
                let started_at = Instant::now();
                let mut first = cache
                    .get_or_load(locale, async || Ok(categories("Gaming")))
                    .await
                    .unwrap();
                first[0].name = "Edited locally".into();
                let cached = cache
                    .get_or_load(locale, async || {
                        panic!("a warm cache must not call YouTube")
                    })
                    .await
                    .unwrap();
                assert_eq!(cached[0].name, "Gaming");
                assert!(
                    cache.entries.lock().await[&locale].expires_at
                        >= started_at + StdDuration::from_secs(24 * 60 * 60)
                );
                let french = cache
                    .get_or_load(localized, async || Ok(categories("Jeux vidéo")))
                    .await
                    .unwrap();
                assert_eq!(french[0].name, "Jeux vidéo");
                cache
                    .entries
                    .lock()
                    .await
                    .get_mut(&locale)
                    .unwrap()
                    .expires_at = Instant::now();
                let failed = cache
                    .get_or_load(locale, async || Err(Error::RateLimited))
                    .await;
                assert!(matches!(failed, Err(Error::RateLimited)));
                let refreshed = cache
                    .get_or_load(locale, async || Ok(categories("Games")))
                    .await
                    .unwrap();
                assert_eq!(refreshed[0].name, "Games");
            });
    }

    #[test]
    fn concurrent_youtube_category_searches_share_the_same_fetch() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let cache = YouTubeCategoryCache::default();
                let (first, second) = futures_util::future::join(
                    cache.get_or_load(YOUTUBE_CATEGORY_LOCALE, async || {
                        tokio::task::yield_now().await;
                        Ok(vec![Category {
                            id: "20".into(),
                            name: "Gaming".into(),
                        }])
                    }),
                    cache.get_or_load(YOUTUBE_CATEGORY_LOCALE, async || {
                        panic!("concurrent category requests must share the first fetch")
                    }),
                )
                .await;
                assert_eq!(first.unwrap()[0].name, second.unwrap()[0].name);
            });
    }

    #[test]
    fn provider_payloads_keep_twitch_fields_on_twitch_and_distinguish_empty_tags() {
        let fields = Fields {
            tags: Some(vec![]),
            twitch: Some(TwitchFields {
                is_branded_content: Some(false),
                ..TwitchFields::default()
            }),
            ..Fields::default()
        };
        let target = Target {
            channel_id: Uuid::nil(),
            category_id: Some("20".into()),
            broadcast_id: None,
        };
        assert_eq!(
            json!(metadata_payload(ChatPlatform::Twitch, &fields, &target).unwrap()),
            json!({"tags":[], "game_id":"20", "is_branded_content":false})
        );
        assert_eq!(
            json!(metadata_payload(ChatPlatform::Kick, &fields, &target).unwrap()),
            json!({"custom_tags":[], "category_id":20})
        );
        assert_eq!(
            json!(metadata_payload(ChatPlatform::YouTube, &fields, &target).unwrap()),
            json!({"categoryId":"20"})
        );
    }

    #[test]
    fn twitch_does_not_send_mature_game_with_other_classifications() {
        let fields = Fields {
            twitch: Some(TwitchFields {
                content_classification_labels: Some(vec![
                    Classification {
                        id: "MatureGame".into(),
                        is_enabled: true,
                    },
                    Classification {
                        id: "Gambling".into(),
                        is_enabled: false,
                    },
                ]),
                ..TwitchFields::default()
            }),
            ..Fields::default()
        };
        let target = Target {
            channel_id: Uuid::nil(),
            category_id: None,
            broadcast_id: None,
        };
        assert_eq!(
            json!(metadata_payload(ChatPlatform::Twitch, &fields, &target).unwrap()),
            json!({"content_classification_labels":[{"id":"Gambling","is_enabled":false}]})
        );
    }

    #[test]
    fn twitch_rejects_invalid_tags_and_youtube_ignores_shared_tags() {
        let mut fields = Fields {
            tags: Some(vec!["two words".into()]),
            ..Fields::default()
        };
        let target = Target {
            channel_id: Uuid::nil(),
            category_id: None,
            broadcast_id: None,
        };
        assert!(matches!(
            metadata_payload(ChatPlatform::Twitch, &fields, &target),
            Err(Error::Invalid(_))
        ));
        fields.tags = Some(vec!["".into(), "x".repeat(501)]);
        assert!(
            metadata_payload(ChatPlatform::YouTube, &fields, &target)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn youtube_description_limit_counts_characters_not_utf8_bytes() {
        let target = Target {
            channel_id: Uuid::nil(),
            category_id: None,
            broadcast_id: None,
        };
        let mut fields = Fields {
            description: Some("界".repeat(5000)),
            ..Fields::default()
        };
        assert!(metadata_payload(ChatPlatform::YouTube, &fields, &target).is_ok());
        fields.description = Some("界".repeat(5001));
        assert!(matches!(
            metadata_payload(ChatPlatform::YouTube, &fields, &target),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn youtube_merge_preserves_untouched_writable_fields() {
        let current = json!({"title":"Old", "categoryId":"20", "description":"Keep", "liveChatId":"read-only", "channelId":"channel", "scheduledStartTime":"2030-01-01T00:00:00Z", "scheduledEndTime":"2030-01-01T02:00:00Z"});
        let patch = json!({"title":"New"});
        assert_eq!(
            json!(
                broadcast_update_snippet(
                    serde_json::from_value(current).unwrap(),
                    patch.as_object().unwrap().clone()
                )
                .unwrap()
            ),
            json!({"title":"New", "categoryId":"20", "description":"Keep", "scheduledStartTime":"2030-01-01T00:00:00Z", "scheduledEndTime":"2030-01-01T02:00:00Z"})
        );
    }

    #[test]
    fn youtube_broadcast_list_exposes_the_existing_snippet_metadata() {
        let item = serde_json::from_value::<GoogleBroadcast>(json!({
            "id": "event",
            "snippet": {
                "title": "Current title",
                "channelId": "channel",
                "description": "Current description",
                "categoryId": "20",
                "scheduledStartTime": "2030-01-01T00:00:00Z"
            }
        }))
        .unwrap();
        assert_eq!(
            json!(Broadcast::from(item)),
            json!({
                "id": "event",
                "title": "Current title",
                "description": "Current description",
                "category_id": "20",
                "scheduled_start_time": "2030-01-01T00:00:00Z"
            })
        );
    }

    #[test]
    fn youtube_update_requires_the_existing_scheduled_start_time() {
        let current = json!({"title":"Old", "channelId":"channel"});
        assert!(matches!(
            broadcast_update_snippet(serde_json::from_value(current).unwrap(), Default::default()),
            Err(Error::Upstream)
        ));
    }
}
