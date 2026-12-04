use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ClientTransport, Error, ObsClient, RequestKind, Result, types::VendorEvent};

pub const VENDOR: &str = "aitum-multistream";
pub const OUTPUT_PREFIX: &str = "aitum_multi_output_";
const VERTICAL_OUTPUT: &str = "vertical_canvas_stream";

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

impl Destination {
    pub fn output_name(&self) -> String {
        if !self.vertical {
            format!("{OUTPUT_PREFIX}{}", self.name)
        } else if self.name.is_empty() {
            VERTICAL_OUTPUT.into()
        } else {
            format!("{VERTICAL_OUTPUT}_{}", self.name)
        }
    }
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

#[derive(Deserialize)]
struct OutputList {
    outputs: Vec<Output>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Output {
    output_name: String,
    output_active: bool,
}

fn is_aitum_output(name: &str) -> bool {
    name.starts_with(OUTPUT_PREFIX)
        || name == VERTICAL_OUTPUT
        || name
            .strip_prefix(VERTICAL_OUTPUT)
            .is_some_and(|suffix| suffix.starts_with('_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{client, failure};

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

    #[tokio::test]
    async fn stops_named_outputs_without_clicking_the_dock() {
        let obs = client(|_, _| failure(501));
        for vertical in [false, true] {
            obs.aitum_stream(
                &Destination {
                    name: "My Channel".into(),
                    vertical,
                },
                false,
            )
            .await
            .unwrap();
        }
        assert_eq!(
            obs.asked(&["StopOutput", "CallVendorRequest"]),
            [
                (
                    "StopOutput".into(),
                    json!({"outputName": "aitum_multi_output_My Channel"})
                ),
                (
                    "StopOutput".into(),
                    json!({"outputName": "vertical_canvas_stream_My Channel"})
                ),
            ]
        );
    }

    #[tokio::test]
    async fn lists_active_aitum_outputs_regardless_of_selection() {
        let obs = client(|kind, _| {
            assert_eq!(kind, "GetOutputList");
            json!({"outputs": [
                {"outputName": "aitum_multi_output_Selected", "outputActive": true},
                {"outputName": "aitum_multi_output_Started in OBS", "outputActive": true},
                {"outputName": "aitum_multi_output_Inactive", "outputActive": false},
                {"outputName": "vertical_canvas_stream", "outputActive": true},
                {"outputName": "vertical_canvas_stream_Aitum", "outputActive": true},
                {"outputName": "vertical_canvas_streaming", "outputActive": true},
                {"outputName": "simple_stream", "outputActive": true},
                {"outputName": "vertical_canvas_record", "outputActive": true}
            ]})
        });
        assert_eq!(
            obs.active_aitum_outputs().await.unwrap(),
            [
                "aitum_multi_output_Selected",
                "aitum_multi_output_Started in OBS",
                "vertical_canvas_stream",
                "vertical_canvas_stream_Aitum",
            ]
        );
    }

    #[tokio::test]
    async fn starts_through_aitum_and_falls_back_for_older_vertical_canvas() {
        let obs = client(|kind, _| match kind {
            "StopOutput" => failure(600),
            _ => json!({"responseData": {"success": true}}),
        });
        let mut destination = Destination {
            name: "My Channel".into(),
            vertical: false,
        };
        obs.aitum_stream(&destination, true).await.unwrap();
        obs.aitum_stream(&destination, false).await.unwrap();
        destination.vertical = true;
        obs.aitum_stream(&destination, false).await.unwrap();
        assert_eq!(
            obs.asked(&["CallVendorRequest"]),
            [
                (
                    "CallVendorRequest".into(),
                    json!({"vendorName": VENDOR, "requestType": "start_output", "requestData": {"name": "My Channel"}})
                ),
                (
                    "CallVendorRequest".into(),
                    json!({"vendorName": VENDOR, "requestType": "stop_output", "requestData": {"name": "My Channel"}})
                ),
            ]
        );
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

    pub async fn aitum_stream(&self, destination: &Destination, active: bool) -> Result<()> {
        let name = &destination.name;
        if !active {
            match self.stop_output(&destination.output_name()).await {
                // Older Vertical Canvas versions don't include the destination
                // name in the OBS output name. Keep their per-destination fallback.
                Err(Error::ObsResponseError { code: 600, .. }) if destination.vertical => {}
                Err(Error::ObsResponseError { code: 600, .. }) => return Ok(()),
                result => return result,
            }
        }
        let request = if active {
            "start_output"
        } else {
            "stop_output"
        };
        self.aitum(request, Some(json!({ "name": name }))).await?;
        Ok(())
    }

    pub async fn active_aitum_outputs(&self) -> Result<Vec<String>> {
        let outputs: OutputList = self.send_request(RequestKind::GetOutputList).await?;
        Ok(outputs
            .outputs
            .into_iter()
            .filter(|output| output.output_active && is_aitum_output(&output.output_name))
            .map(|output| output.output_name)
            .collect())
    }

    pub async fn stop_output(&self, output_name: &str) -> Result<()> {
        // Aitum's vendor stop clicks its dock button, which can open OBS's
        // confirmation dialog instead of stopping the output.
        match self.command(RequestKind::StopOutput { output_name }).await {
            Err(Error::ObsResponseError { code: 501, .. }) => Ok(()),
            result => result,
        }
    }

    pub async fn aitum_output_stats(
        &self,
        destination: &Destination,
    ) -> Result<Option<OutputStats>> {
        let output_name = destination.output_name();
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
