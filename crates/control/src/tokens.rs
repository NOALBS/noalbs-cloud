use std::future::Future;

use chrono::{Duration, Utc};
use common::crypto::DataKey;
use db::chat::{ChatPlatform, StoredTokens, TokenOwner};

pub struct Renewed {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
}

#[derive(Debug)]
pub enum Error<E> {
    Db(db::Error),
    Missing,
    Invalid,
    Refresh(E),
}

pub async fn access_token<E, F: Future<Output = Result<Renewed, E>>>(
    pool: &db::DbPool,
    key: &DataKey,
    owner: TokenOwner,
    margin: Duration,
    rejected_access_token: Option<&str>,
    renew: impl FnOnce(ChatPlatform, String) -> F,
    grant_refused: impl FnOnce(ChatPlatform, &E) -> bool,
) -> Result<String, Error<E>> {
    let mut tx = pool
        .begin()
        .await
        .map_err(db::Error::from)
        .map_err(Error::Db)?;
    let stored = db::chat::lock_tokens(&mut *tx, owner)
        .await
        .map_err(Error::Db)?
        .ok_or(Error::Missing)?;
    let decrypt = |bytes: &[u8]| {
        String::from_utf8(key.decrypt(bytes).map_err(|_| Error::Invalid)?)
            .map_err(|_| Error::Invalid)
    };
    let access = decrypt(stored.access_token.as_deref().ok_or(Error::Missing)?)?;
    if stored
        .expires_at
        .is_none_or(|expires_at| expires_at - Utc::now() > margin)
        && rejected_access_token != Some(access.as_str())
    {
        return Ok(access);
    }
    let refresh = decrypt(stored.refresh_token.as_deref().ok_or(Error::Missing)?)?;
    let renewed = match renew(stored.platform, refresh.clone()).await {
        Ok(renewed) => renewed,
        Err(error) => {
            if grant_refused(stored.platform, &error) {
                db::chat::revoke_on(&mut *tx, owner)
                    .await
                    .map_err(Error::Db)?;
                tx.commit()
                    .await
                    .map_err(db::Error::from)
                    .map_err(Error::Db)?;
            }
            return Err(Error::Refresh(error));
        }
    };
    let tokens = StoredTokens {
        platform: stored.platform,
        access_token: Some(key.encrypt(renewed.access_token.as_bytes())),
        refresh_token: Some(
            key.encrypt(
                renewed
                    .refresh_token
                    .as_deref()
                    .unwrap_or(&refresh)
                    .as_bytes(),
            ),
        ),
        expires_at: renewed.expires_in.and_then(|seconds| {
            Duration::try_seconds(seconds)
                .and_then(|duration| Utc::now().checked_add_signed(duration))
        }),
    };
    db::chat::store_tokens(&mut *tx, owner, &tokens)
        .await
        .map_err(Error::Db)?;
    tx.commit()
        .await
        .map_err(db::Error::from)
        .map_err(Error::Db)?;
    Ok(renewed.access_token)
}
