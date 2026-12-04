use std::time::Duration;

use obs_actions::aitum::find_destination;
use uuid::Uuid;

use crate::{Control, Error};

#[derive(Debug, thiserror::Error)]
pub enum AitumError {
    #[error("Aitum Multistream is not enabled for this switcher")]
    NotEnabled,
    #[error("No unique Aitum Multistream destination matches that name")]
    NotFound,
    #[error("Enable this Aitum Multistream destination before starting it")]
    DestinationDisabled,
    #[error("Aitum refused the request: {0}")]
    Refused(String),
    #[error(transparent)]
    Control(#[from] Error),
}

impl From<obs_actions::Error> for AitumError {
    fn from(error: obs_actions::Error) -> Self {
        match error {
            obs_actions::Error::AitumRefused(reason) => Self::Refused(reason),
            error => Self::Control(error.into()),
        }
    }
}

pub enum AitumStream {
    Requested(String),
    StartUnconfirmed,
}

impl Control {
    pub async fn aitum_stream(
        &self,
        switcher_id: Uuid,
        name: &str,
        active: bool,
    ) -> Result<AitumStream, AitumError> {
        let obs = self.controllable_obs(switcher_id).await?;
        let claim = self.action_claim(switcher_id, "stream").await?;
        let result = async {
            let settings = db::switchers::get(&self.db, switcher_id)
                .await
                .map_err(Error::from)?
                .filter(|settings| settings.aitum_enabled)
                .ok_or(AitumError::NotEnabled)?;
            let destinations = obs.aitum_destinations().await?;
            let destination = find_destination(&destinations, name).ok_or(AitumError::NotFound)?;
            if active {
                if !settings.aitum_destinations.contains(&destination.name) {
                    return Err(AitumError::DestinationDisabled);
                }
                if !obs.stream_status().await?.output_active {
                    return Err(Error::NotStreaming.into());
                }
            }
            obs.aitum_stream(destination, active).await?;
            if active
                && tokio::time::timeout(Duration::from_secs(4), async {
                    loop {
                        if obs
                            .aitum_output_stats(destination)
                            .await
                            .is_ok_and(|stats| stats.is_some_and(|stats| stats.output_active))
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                })
                .await
                .is_err()
            {
                return Ok(AitumStream::StartUnconfirmed);
            }
            Ok(AitumStream::Requested(destination.name.clone()))
        }
        .await;
        claim.release().await;
        result
    }
}
