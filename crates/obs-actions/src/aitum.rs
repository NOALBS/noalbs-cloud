use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ClientTransport, Error, ObsClient, RequestKind, Result, types::VendorEvent};

pub const VENDOR: &str = "aitum-multistream";
pub const OUTPUT_PREFIX: &str = "aitum_multi_output_";

pub fn output_event(event: &VendorEvent) -> Option<(&str, bool)> {
    if event.vendor_name != VENDOR {
        return None;
    }
    let active = match event.event_type.as_str() {
        "output_started" => true,
        "output_stopped" => false,
        _ => return None,
    };
    let name = event
        .event_data
        .get("name")?
        .as_str()?
        .strip_prefix(OUTPUT_PREFIX)?;
    Some((name, active))
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Destination {
    pub name: String,
    pub vertical: bool,
}

pub fn find_destination<'a>(
    destinations: &'a [Destination],
    name: &str,
) -> Option<&'a Destination> {
    let name = name.to_lowercase();
    let mut matches = destinations
        .iter()
        .filter(|entry| entry.name.to_lowercase() == name);
    let destination = matches.next()?;
    matches.next().is_none().then_some(destination)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct OutputStats {
    pub output_active: bool,
    pub output_reconnecting: bool,
    pub output_bytes: u64,
    pub output_duration: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_full_destination_name_and_rejects_ambiguous_names() {
        let mut destinations = vec![Destination {
            name: "My Channel".into(),
            vertical: false,
        }];
        assert_eq!(
            find_destination(&destinations, "my CHANNEL").unwrap().name,
            "My Channel"
        );
        assert!(find_destination(&destinations, "My").is_none());
        destinations.push(Destination {
            name: "My Channel".into(),
            vertical: true,
        });
        assert!(find_destination(&destinations, "My Channel").is_none());
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VendorResponse {
    response_data: AitumResponse,
}

#[derive(Deserialize)]
struct AitumResponse {
    success: bool,
    error: Option<String>,
    version: Option<String>,
    outputs: Option<Vec<Destination>>,
}

impl<CT: ClientTransport> ObsClient<CT> {
    async fn aitum(
        &self,
        request_type: &str,
        request_data: Option<Value>,
    ) -> Result<AitumResponse> {
        let response: VendorResponse = self
            .send_request(RequestKind::CallVendorRequest {
                vendor_name: VENDOR,
                request_type,
                request_data,
            })
            .await?;
        let response = response.response_data;
        if !response.success {
            return Err(Error::AitumRefused(
                response
                    .error
                    .unwrap_or_else(|| "Aitum rejected the request".into()),
            ));
        }
        Ok(response)
    }

    pub async fn aitum_version(&self) -> Result<String> {
        self.aitum("version", None)
            .await?
            .version
            .ok_or_else(|| Error::ObsRequestError("Aitum did not return a version".into()))
    }

    pub async fn aitum_destinations(&self) -> Result<Vec<Destination>> {
        self.aitum("get_outputs", None)
            .await?
            .outputs
            .ok_or_else(|| Error::ObsRequestError("Aitum did not return destinations".into()))
    }

    pub async fn aitum_stream(&self, name: &str, active: bool) -> Result<()> {
        let request = if active {
            "start_output"
        } else {
            "stop_output"
        };
        self.aitum(request, Some(json!({ "name": name }))).await?;
        Ok(())
    }

    pub async fn aitum_output_stats(&self, name: &str) -> Result<Option<OutputStats>> {
        let output_name = format!("{OUTPUT_PREFIX}{name}");
        match self
            .send_request(RequestKind::GetOutputStatus {
                output_name: &output_name,
            })
            .await
        {
            Ok(stats) => Ok(Some(stats)),
            Err(Error::ObsResponseError { code: 600, .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }
}
