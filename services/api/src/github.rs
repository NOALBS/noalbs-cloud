//! GitHub, for plans paid for with GitHub Sponsors: who a visitor is there (a
//! sign-in that asks for nothing else), and the sponsorships we receive.

use db::github_sponsors::Sponsorship;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::Sha256;
use tokio::sync::Notify;

use crate::config::GithubSponsorsConfig;

/// GitHub refuses requests without one.
const USER_AGENT: &str = "noalbs-cloud";
/// Sponsors per request (GitHub's maximum), and more requests than we'll need.
const PAGE_SIZE: u32 = 100;
const MAX_PAGES: usize = 50;

/// `includePrivate`: only the sponsored account itself sees private sponsors.
/// `activeOnly` keeps one that was cancelled until its paid month is over.
const SPONSORSHIPS: &str = "
query($size: Int!, $after: String) {
  viewer {
    login
    sponsorshipsAsMaintainer(first: $size, after: $after, activeOnly: true, includePrivate: true) {
      pageInfo { hasNextPage endCursor }
      nodes {
        isOneTimePayment
        sponsorEntity {
          __typename
          ... on User { databaseId login }
        }
        tier { monthlyPriceInCents }
      }
    }
  }
}";

/// Why GitHub couldn't be asked, for the logs.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("GitHub didn't answer: {0}")]
    Request(#[from] reqwest::Error),
    #[error("GitHub answered {0}")]
    Status(reqwest::StatusCode),
    #[error("GitHub refused: {0}")]
    Refused(String),
    #[error("the token is {actual}'s, not {expected}'s")]
    WrongAccount { expected: String, actual: String },
}

/// A GitHub account.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Account {
    pub id: i64,
    pub login: String,
}

/// The monthly sponsorships we have now.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sponsorships {
    pub monthly: Vec<Sponsorship>,
    /// Whether GitHub named every sponsor. It leaves out who one is, without an
    /// error, when the token lacks the `read:user` scope.
    pub complete: bool,
}

pub struct Client {
    http: reqwest::Client,
    config: GithubSponsorsConfig,
    /// A webhook said a sponsorship changed. Several while the list is being read
    /// lead to one more read.
    pub changed: Notify,
}

impl Client {
    pub fn new(http: reqwest::Client, config: GithubSponsorsConfig) -> Self {
        Self {
            http,
            config,
            changed: Notify::new(),
        }
    }

    /// What a webhook has to be signed with. `None`: webhooks aren't set up.
    pub fn webhook_secret(&self) -> Option<&str> {
        self.config
            .webhook_secret
            .as_deref()
            .filter(|secret| !secret.is_empty())
    }

    /// Where people sponsor us.
    pub fn sponsor_url(&self) -> String {
        format!("https://github.com/sponsors/{}", self.config.login)
    }

    /// Where a visitor says who they are. No scopes: only their public profile.
    pub fn authorize_url(&self, redirect_uri: &str, state: &str, challenge: &str) -> String {
        let mut url =
            reqwest::Url::parse(&format!("{}/login/oauth/authorize", self.config.auth_base))
                .expect("valid GitHub authorization URL");
        url.query_pairs_mut()
            .append_pair("client_id", &self.config.client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", state)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256");
        url.into()
    }

    /// Who came back from [`Self::authorize_url`]. Their token isn't kept.
    pub async fn account(
        &self,
        code: &str,
        redirect_uri: &str,
        code_verifier: &str,
    ) -> Result<Account, Error> {
        /// GitHub answers 200 with `error` for a code it doesn't accept.
        #[derive(Deserialize)]
        struct Token {
            access_token: Option<String>,
            error: Option<String>,
        }
        let token: Token = read(
            self.http
                .post(format!(
                    "{}/login/oauth/access_token",
                    self.config.auth_base
                ))
                .header("Accept", "application/json")
                .form(&[
                    ("client_id", self.config.client_id.as_str()),
                    ("client_secret", self.config.client_secret.as_str()),
                    ("code", code),
                    ("redirect_uri", redirect_uri),
                    ("code_verifier", code_verifier),
                ]),
        )
        .await?;
        let access_token = token
            .access_token
            .ok_or_else(|| Error::Refused(token.error.unwrap_or_else(|| "no token".into())))?;
        read(
            self.http
                .get(format!("{}/user", self.config.api_base))
                .header("Accept", "application/vnd.github+json")
                .bearer_auth(access_token),
        )
        .await
    }

    /// Everyone sponsoring us monthly. One-time sponsorships are left out: they
    /// have no period to give a plan for.
    pub async fn sponsorships(&self) -> Result<Sponsorships, Error> {
        let mut all = Sponsorships {
            complete: true,
            ..Sponsorships::default()
        };
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let answer: Answer = read(
                self.http
                    .post(format!("{}/graphql", self.config.api_base))
                    .bearer_auth(&self.config.token)
                    .json(&serde_json::json!({
                        "query": SPONSORSHIPS,
                        "variables": { "size": PAGE_SIZE, "after": after },
                    })),
            )
            .await?;
            let page = answer.into_viewer()?;
            if !page.login.eq_ignore_ascii_case(&self.config.login) {
                return Err(Error::WrongAccount {
                    expected: self.config.login.clone(),
                    actual: page.login,
                });
            }
            let page = page.sponsorships;
            all.add(page.nodes);
            match page.page_info {
                PageInfo {
                    has_next_page: true,
                    end_cursor: Some(cursor),
                } => after = Some(cursor),
                _ => return Ok(all),
            }
        }
        // More than we read: nobody may lose a plan over it.
        all.complete = false;
        Ok(all)
    }
}

/// Checks a webhook's `X-Hub-Signature-256` header (`sha256=…`), the HMAC-SHA256
/// of the body with the webhook's secret.
pub fn verify_webhook(header: &str, body: &[u8], secret: &str) -> bool {
    let Some(signature) = header
        .strip_prefix("sha256=")
        .and_then(crate::stripe::decode_hex)
    else {
        return false;
    };
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes keys of any length");
    mac.update(body);
    // Constant-time comparison.
    mac.verify_slice(&signature).is_ok()
}

async fn read<T: DeserializeOwned>(request: reqwest::RequestBuilder) -> Result<T, Error> {
    let response = request.header("User-Agent", USER_AGENT).send().await?;
    if !response.status().is_success() {
        return Err(Error::Status(response.status()));
    }
    Ok(response.json().await?)
}

#[derive(Deserialize)]
struct Answer {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<GraphqlError>,
}

#[derive(Deserialize)]
struct GraphqlError {
    message: String,
}

#[derive(Deserialize)]
struct Data {
    viewer: Viewer,
}

#[derive(Deserialize)]
struct Viewer {
    login: String,
    #[serde(rename = "sponsorshipsAsMaintainer")]
    sponsorships: Page,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    page_info: PageInfo,
    nodes: Vec<Option<Node>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    is_one_time_payment: bool,
    sponsor_entity: Option<Sponsor>,
    tier: Option<Tier>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Sponsor {
    #[serde(rename_all = "camelCase")]
    User {
        database_id: Option<i64>,
        login: String,
    },
    /// An organization can't sign in to say it's theirs.
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tier {
    monthly_price_in_cents: i32,
}

impl Answer {
    fn into_viewer(self) -> Result<Viewer, Error> {
        if let Some(error) = self.errors.into_iter().next() {
            return Err(Error::Refused(error.message));
        }
        self.data
            .map(|data| data.viewer)
            .ok_or_else(|| Error::Refused("no data".into()))
    }
}

impl Sponsorships {
    fn add(&mut self, nodes: Vec<Option<Node>>) {
        for node in nodes {
            let Some(node) = node else {
                self.complete = false;
                continue;
            };
            if node.is_one_time_payment {
                continue;
            }
            match node.sponsor_entity {
                Some(Sponsor::User {
                    database_id: Some(github_id),
                    login,
                }) => self.monthly.push(Sponsorship {
                    github_id,
                    login,
                    amount_cents: node.tier.map(|tier| tier.monthly_price_in_cents),
                }),
                Some(Sponsor::Other) => {}
                Some(Sponsor::User {
                    database_id: None, ..
                })
                | None => self.complete = false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use db::github_sponsors::Sponsorship;
    use serde_json::json;

    use super::{Answer, Client, Error, Sponsorships, verify_webhook};
    use crate::config::GithubSponsorsConfig;

    fn read(nodes: serde_json::Value) -> Sponsorships {
        let answer: Answer = serde_json::from_value(json!({
            "data": { "viewer": {
                "login": "noalbs",
                "sponsorshipsAsMaintainer": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": nodes,
                },
            } },
        }))
        .unwrap();
        let mut all = Sponsorships {
            complete: true,
            ..Sponsorships::default()
        };
        all.add(answer.into_viewer().unwrap().sponsorships.nodes);
        all
    }

    #[test]
    fn monthly_sponsorships_of_people_count() {
        let all = read(json!([
            { "isOneTimePayment": false, "tier": { "monthlyPriceInCents": 500 },
              "sponsorEntity": { "__typename": "User", "databaseId": 1, "login": "kate" } },
            { "isOneTimePayment": true, "tier": { "monthlyPriceInCents": 5000 },
              "sponsorEntity": { "__typename": "User", "databaseId": 2, "login": "once" } },
            { "isOneTimePayment": false, "tier": { "monthlyPriceInCents": 5000 },
              "sponsorEntity": { "__typename": "Organization" } },
            { "isOneTimePayment": false, "tier": null,
              "sponsorEntity": { "__typename": "User", "databaseId": 3, "login": "sam" } },
        ]));
        let sponsorship = |github_id, login: &str, amount_cents| Sponsorship {
            github_id,
            login: login.into(),
            amount_cents,
        };
        assert_eq!(
            all,
            Sponsorships {
                monthly: vec![
                    sponsorship(1, "kate", Some(500)),
                    sponsorship(3, "sam", None)
                ],
                complete: true,
            }
        );
    }

    #[test]
    fn a_sponsor_github_does_not_name_makes_the_list_incomplete() {
        let all = read(json!([
            { "isOneTimePayment": false, "tier": { "monthlyPriceInCents": 500 }, "sponsorEntity": null },
        ]));
        assert!(all.monthly.is_empty());
        assert!(!all.complete);
        assert!(!read(json!([null])).complete);
    }

    #[test]
    fn a_graphql_error_is_not_an_empty_list() {
        let answer: Answer = serde_json::from_value(json!({
            "data": null, "errors": [{ "message": "Bad credentials" }],
        }))
        .unwrap();
        assert!(matches!(
            answer.into_viewer(),
            Err(Error::Refused(message)) if message == "Bad credentials"
        ));
    }

    /// The example in GitHub's docs on validating webhook deliveries.
    #[test]
    fn only_a_webhook_signed_with_the_secret_is_accepted() {
        const SECRET: &str = "It's a Secret to Everybody";
        const HEX: &str = "757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        let signed = format!("sha256={HEX}");
        assert!(verify_webhook(&signed, b"Hello, World!", SECRET));
        assert!(!verify_webhook(&signed, b"Hello, World?", SECRET));
        assert!(!verify_webhook(&signed, b"Hello, World!", "another"));
        for header in ["", "sha256=", HEX, &signed[..signed.len() - 2]] {
            assert!(!verify_webhook(header, b"Hello, World!", SECRET));
        }
    }

    #[test]
    fn signing_in_asks_for_no_scopes() {
        let client = Client::new(
            reqwest::Client::new(),
            GithubSponsorsConfig {
                login: "noalbs".into(),
                token: "ghp_x".into(),
                client_id: "client".into(),
                client_secret: "secret".into(),
                webhook_secret: None,
                auth_base: "https://github.com".into(),
                api_base: "https://api.github.com".into(),
            },
        );
        let url = client.authorize_url("https://noalbs.example/callback", "state", "challenge");
        assert!(url.starts_with("https://github.com/login/oauth/authorize?client_id=client&"));
        assert!(!url.contains("scope"));
        assert_eq!(client.sponsor_url(), "https://github.com/sponsors/noalbs");
    }
}
