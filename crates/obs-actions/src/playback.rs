//! What a Media or VLC source plays: a feed's address as each of them needs
//! it, and reading and replacing it whole.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::{Url, form_urlencoded};
use uuid::Uuid;

use crate::{
    ClientTransport, Error, ObsClient,
    error::Result,
    inputs::{EditableKind, playback_match_key},
    types::{GetInputList, GetInputSettings, RequestKind},
};

/// Why a VLC source can't play a feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VlcUnsupported {
    #[error("VLC can't open SRT stream IDs beginning with #!::")]
    StreamId,
    #[error("VLC can't use an SRT passphrase containing whitespace, & or #")]
    Passphrase,
}

/// The URL that plays a feed in a Media Source, or in a VLC source (`vlc`).
pub fn feed_url(
    playback_url: &str,
    srt: bool,
    latency_ms: Option<i32>,
    passphrase: Option<&str>,
    vlc: bool,
) -> std::result::Result<String, VlcUnsupported> {
    let (endpoint, query) = playback_url.split_once('?').unwrap_or((playback_url, ""));
    // VLC strips the literal hash before opening the SRT access module, which
    // does not decode a percent-escaped hash either.
    if vlc
        && srt
        && form_urlencoded::parse(query.as_bytes())
            .any(|(key, value)| key == "streamid" && value.starts_with("#!::"))
    {
        return Err(VlcUnsupported::StreamId);
    }
    if passphrase.is_none() && latency_ms.is_none() {
        return Ok(playback_url.to_owned());
    }
    let mut options: Vec<_> = query
        .split('&')
        .filter(|option| {
            !option.is_empty()
                && (latency_ms.is_none()
                    || !option
                        .split('=')
                        .next()
                        .unwrap_or_default()
                        .eq_ignore_ascii_case("latency"))
        })
        .map(str::to_owned)
        .collect();
    if let Some(latency) = latency_ms {
        let latency = i64::from(latency) * if vlc { 1 } else { 1000 };
        options.push(format!("latency={latency}"));
    }
    if let Some(passphrase) = passphrase {
        if vlc {
            if passphrase.contains(['&', '#']) || passphrase.chars().any(char::is_whitespace) {
                return Err(VlcUnsupported::Passphrase);
            }
            options.push(format!("passphrase={passphrase}"));
        } else {
            let mut option = Url::parse("srt://localhost").expect("constant URL");
            option
                .query_pairs_mut()
                .append_pair("passphrase", passphrase);
            options.push(option.query().expect("passphrase query").to_owned());
        }
    }
    Ok(format!("{endpoint}?{}", options.join("&")))
}

/// Everything that decides what a source plays, enough to put it back.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Playback {
    Media {
        is_local_file: bool,
        input: String,
        input_format: String,
    },
    Vlc {
        /// As OBS stores it: `value` is what to play, the rest is its list's own.
        playlist: Vec<Value>,
    },
}

/// Playback URLs can hold keys, so they never end up in a log.
impl std::fmt::Debug for Playback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Media { .. } => "Playback::Media(..)",
            Self::Vlc { .. } => "Playback::Vlc(..)",
        })
    }
}

impl Playback {
    /// A source that plays only `url`.
    pub fn stream(url: String, vlc: bool) -> Self {
        if vlc {
            Self::Vlc {
                playlist: vec![json!({ "value": url, "hidden": false, "selected": false })],
            }
        } else {
            Self::Media {
                is_local_file: false,
                input: url,
                input_format: String::new(),
            }
        }
    }

    pub fn is_vlc(&self) -> bool {
        matches!(self, Self::Vlc { .. })
    }

    /// The URL, when it's all the source plays.
    pub fn only_url(&self) -> Option<&str> {
        match self {
            Self::Media {
                is_local_file: false,
                input,
                ..
            } => Some(input),
            Self::Media { .. } => None,
            Self::Vlc { playlist } => match playlist.as_slice() {
                [only] => only["value"].as_str(),
                _ => None,
            },
        }
    }

    /// Whether `url` is what it plays, or in its playlist.
    pub fn plays(&self, url: &str) -> bool {
        let same = |other: &str| playback_match_key(other) == playback_match_key(url);
        match self {
            Self::Media {
                is_local_file,
                input,
                ..
            } => !is_local_file && same(input),
            Self::Vlc { playlist } => playlist
                .iter()
                .any(|entry| entry["value"].as_str().is_some_and(same)),
        }
    }

    /// Whether both play the same, however OBS wrote it down.
    pub fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Media {
                    is_local_file: true,
                    ..
                },
                Self::Media {
                    is_local_file: true,
                    ..
                },
            ) => true,
            (
                Self::Media {
                    is_local_file: false,
                    input: a,
                    input_format: a_format,
                },
                Self::Media {
                    is_local_file: false,
                    input: b,
                    input_format: b_format,
                },
            ) => playback_match_key(a) == playback_match_key(b) && a_format == b_format,
            (Self::Vlc { playlist: a }, Self::Vlc { playlist: b }) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a["value"] == b["value"])
            }
            _ => false,
        }
    }

    fn from_obs(kind: EditableKind, settings: &Value) -> Option<Self> {
        let text = |key: &str| settings[key].as_str().unwrap_or_default().to_owned();
        match kind {
            EditableKind::Media => Some(Self::Media {
                // OBS leaves out what was never set, and its default is a file.
                is_local_file: settings["is_local_file"].as_bool().unwrap_or(true),
                input: text("input"),
                input_format: text("input_format"),
            }),
            EditableKind::Vlc => Some(Self::Vlc {
                playlist: settings["playlist"].as_array().cloned().unwrap_or_default(),
            }),
            EditableKind::Browser | EditableKind::Text => None,
        }
    }

    fn to_obs(&self) -> Value {
        match self {
            Self::Media {
                is_local_file,
                input,
                input_format,
            } => json!({
                "is_local_file": is_local_file,
                "input": input,
                "input_format": input_format,
            }),
            Self::Vlc { playlist } => json!({ "playlist": playlist }),
        }
    }
}

pub struct PlaybackSource {
    pub name: String,
    /// `None` if it isn't a Media or VLC source.
    pub playback: Option<Playback>,
}

impl<CT: ClientTransport> ObsClient<CT> {
    /// Every Media and VLC source by its UUID, which OBS sends from version 30.
    pub async fn playback_sources(&self) -> Result<Vec<(Uuid, String, Playback)>> {
        Ok(self
            .playback_settings(&HashSet::new())
            .await?
            .into_iter()
            .filter_map(|(input, current)| {
                let kind = EditableKind::from_input_kind(&current.input_kind)?;
                let playback = Playback::from_obs(kind, &current.input_settings)?;
                Some((input.input_uuid?, input.input_name, playback))
            })
            .collect())
    }

    /// The source OBS knows as `uuid`, whatever it's called now. `None` if this
    /// scene collection doesn't have it.
    pub async fn playback_source(&self, uuid: Uuid) -> Result<Option<PlaybackSource>> {
        let list: GetInputList = self.send_request(RequestKind::GetInputList).await?;
        let Some(input) = list
            .inputs
            .into_iter()
            .find(|input| input.input_uuid == Some(uuid))
        else {
            return Ok(None);
        };
        let current: GetInputSettings = match self
            .send_request(RequestKind::GetInputSettings {
                input_name: &input.input_name,
            })
            .await
        {
            Ok(settings) => settings,
            // Deleted or renamed since listing it.
            Err(Error::ObsResponseError { code: 600, .. }) => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Some(PlaybackSource {
            playback: EditableKind::from_input_kind(&current.input_kind)
                .and_then(|kind| Playback::from_obs(kind, &current.input_settings)),
            name: input.input_name,
        }))
    }

    /// Makes a source play something else; its other settings stay.
    pub async fn set_playback(&self, name: &str, playback: &Playback) -> Result<()> {
        self.command(RequestKind::SetInputSettings {
            input_name: name,
            input_settings: playback.to_obs(),
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::client;

    #[test]
    fn compares_what_is_played_not_how_obs_wrote_it() {
        let media = |url: &str| Playback::stream(url.into(), false);
        assert!(
            media("srt://a:1?latency=5&streamid=x")
                .same_as(&media("srt://a:1?streamid=x&latency=5"))
        );
        assert!(!media("srt://a:1").same_as(&media("srt://b:1")));
        assert!(!media("srt://a:1").same_as(&Playback::stream("srt://a:1".into(), true)));
        let selected = Playback::Vlc {
            playlist: vec![json!({ "value": "srt://a:1", "selected": true })],
        };
        assert!(selected.same_as(&Playback::stream("srt://a:1".into(), true)));
        assert!(!format!("{:?}", media("srt://secret:1")).contains("secret"));
    }

    #[tokio::test]
    async fn finds_a_source_by_uuid_and_restores_it_whole() {
        let obs = client(|kind, data| match kind {
            "GetInputList" => json!({"inputs": [
                {"inputName": "Old OBS", "inputKind": "ffmpeg_source"},
                {"inputName": "Camera", "inputKind": "ffmpeg_source",
                 "inputUuid": "00000000-0000-0000-0000-000000000007"},
            ]}),
            "GetInputSettings" => {
                assert!(data["inputName"].is_string());
                json!({"inputKind": "ffmpeg_source", "inputSettings": {"local_file": "/a.mp4"}})
            }
            "SetInputSettings" => Value::Null,
            _ => panic!("unexpected OBS request: {kind}"),
        });
        assert!(obs.playback_source(Uuid::nil()).await.unwrap().is_none());
        // Without a UUID it can't be followed when it's renamed.
        let sources = obs.playback_sources().await.unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].1, "Camera");
        let source = obs
            .playback_source(Uuid::from_u128(7))
            .await
            .unwrap()
            .unwrap();
        obs.set_playback(&source.name, &source.playback.unwrap())
            .await
            .unwrap();
        assert_eq!(
            obs.asked(&["SetInputSettings"])[0].1,
            json!({"inputName": "Camera", "inputSettings": {
                "is_local_file": true, "input": "", "input_format": "",
            }})
        );
    }
}
