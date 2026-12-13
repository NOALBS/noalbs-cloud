use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ClientTransport, Error, ObsClient, RequestKind, Result, types::VendorEvent};

pub const VENDOR: &str = "aitum-multistream";
pub const OUTPUT_PREFIX: &str = "aitum_multi_output_";
const VERTICAL_OUTPUT: &str = "vertical_canvas_stream";
const SUITE_VENDOR: &str = "aitum-stream-suite";
const SUITE_OUTPUT_PREFIX: &str = "Aitum Stream Suite Output ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plugin {
    Multistream,
    Suite,
}

impl Plugin {
    fn vendor(self) -> &'static str {
        match self {
            Self::Multistream => VENDOR,
            Self::Suite => SUITE_VENDOR,
        }
    }
}

pub struct OutputEvent<'a> {
    pub name: &'a str,
    pub active: bool,
    pub confirmed: bool,
    plugin: Plugin,
}

impl OutputEvent<'_> {
    pub fn output_name(&self) -> String {
        let prefix = match self.plugin {
            Plugin::Multistream => OUTPUT_PREFIX,
            Plugin::Suite => SUITE_OUTPUT_PREFIX,
        };
        format!("{prefix}{}", self.name)
    }
}

pub fn output_event(event: &VendorEvent) -> Option<OutputEvent<'_>> {
    let (name, active, plugin) = match (event.vendor_name.as_str(), event.event_type.as_str()) {
        (VENDOR, kind @ ("output_started" | "output_stopped")) => (
            event
                .event_data
                .get("name")?
                .as_str()?
                .strip_prefix(OUTPUT_PREFIX)?,
            kind == "output_started",
            Plugin::Multistream,
        ),
        (SUITE_VENDOR, kind @ ("start_output" | "stop_output")) => (
            event
                .event_data
                .get("output")?
                .as_str()
                .filter(|name| !name.is_empty())?,
            kind == "start_output",
            Plugin::Suite,
        ),
        _ => return None,
    };
    Some(OutputEvent {
        name,
        active,
        confirmed: plugin == Plugin::Multistream,
        plugin,
    })
}

pub fn is_suite_output(name: &str) -> bool {
    name.starts_with(SUITE_OUTPUT_PREFIX)
}

#[derive(Debug, Clone)]
pub struct Destination {
    pub name: String,
    pub vertical: bool,
    plugin: Plugin,
}

impl Destination {
    pub fn output_name(&self) -> String {
        if self.plugin == Plugin::Suite {
            format!("{SUITE_OUTPUT_PREFIX}{}", self.name)
        } else if !self.vertical {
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
    fn maps_suite_output_events_without_claiming_a_confirmed_state() {
        let mut event = VendorEvent {
            vendor_name: SUITE_VENDOR.into(),
            event_type: "start_output".into(),
            event_data: json!({"output": "My Channel"}),
        };
        let started = output_event(&event).unwrap();
        assert!(started.active);
        assert!(!started.confirmed);
        assert_eq!(started.name, "My Channel");
        assert_eq!(
            started.output_name(),
            "Aitum Stream Suite Output My Channel"
        );
        event.event_type = "stop_output".into();
        assert!(!output_event(&event).unwrap().active);
        event.event_data = json!({"output": ""});
        assert!(output_event(&event).is_none());
    }

    #[test]
    fn matches_the_full_destination_name_and_rejects_ambiguous_names() {
        let mut destinations = vec![Destination {
            name: "My Channel".into(),
            vertical: false,
            plugin: Plugin::Multistream,
        }];
        assert_eq!(
            find_destination(&destinations, "my CHANNEL").unwrap().name,
            "My Channel"
        );
        assert!(find_destination(&destinations, "My").is_none());
        destinations.push(Destination {
            name: "My Channel".into(),
            vertical: true,
            plugin: Plugin::Multistream,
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
                    plugin: Plugin::Multistream,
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
            plugin: Plugin::Multistream,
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

    #[tokio::test]
    async fn discovers_and_controls_stream_suite_destinations() {
        let obs = client(|kind, data| match kind {
            "CallVendorRequest" => {
                match (data["vendorName"].as_str(), data["requestType"].as_str()) {
                    (Some("aitum-multistream"), Some("version" | "get_outputs")) => failure(600),
                    (Some("aitum-stream-suite"), Some("version")) => {
                        json!({"responseData": {"success": true, "version": "1.2.6"}})
                    }
                    (Some("aitum-stream-suite"), Some("get_outputs")) => json!({"responseData": {
                        "success": true,
                        "outputs": [
                            {"name": "My Channel", "type": "stream", "active": true, "total_bytes": 42},
                            {"name": "Local recording", "type": "record", "active": true},
                            {"name": "Custom FFmpeg", "type": "ffmpeg", "active": true},
                        ]
                    }}),
                    (Some("aitum-stream-suite"), Some("start_output")) => {
                        assert_eq!(data["requestData"], json!({"output": "My Channel"}));
                        json!({"responseData": {"success": true}})
                    }
                    _ => panic!("Unexpected vendor request: {data}"),
                }
            }
            "GetOutputStatus" => {
                assert_eq!(data["outputName"], "Aitum Stream Suite Output My Channel");
                json!({"outputActive": true, "outputReconnecting": false, "outputBytes": 42, "outputDuration": 100})
            }
            "StopOutput" => {
                assert_eq!(data["outputName"], "Aitum Stream Suite Output My Channel");
                json!({})
            }
            "GetOutputList" => json!({"outputs": [
                {"outputName": "Aitum Stream Suite Output My Channel", "outputActive": true},
                {"outputName": "Aitum Stream Suite Output Local recording", "outputActive": true},
                {"outputName": "Aitum Stream Suite Output Custom FFmpeg", "outputActive": true},
                {"outputName": "simple_stream", "outputActive": true},
            ]}),
            _ => panic!("Unexpected request: {kind}"),
        });

        assert_eq!(obs.aitum_version().await.unwrap(), "1.2.6");
        let destinations = obs.aitum_destinations().await.unwrap();
        assert_eq!(destinations.len(), 1);
        let channel = find_destination(&destinations, "my CHANNEL").unwrap();
        obs.aitum_stream(channel, true).await.unwrap();
        assert!(
            obs.aitum_output_stats(channel)
                .await
                .unwrap()
                .unwrap()
                .output_active
        );
        assert_eq!(
            obs.active_aitum_outputs().await.unwrap(),
            ["Aitum Stream Suite Output My Channel"]
        );
        obs.aitum_stream(channel, false).await.unwrap();
    }

    #[tokio::test]
    async fn uses_the_standalone_vendor_when_available() {
        let obs = client(|kind, data| {
            assert_eq!(kind, "CallVendorRequest");
            assert_eq!(data["vendorName"], VENDOR);
            match data["requestType"].as_str() {
                Some("version") => json!({"responseData": {"success": true, "version": "1.0.9"}}),
                Some("get_outputs") => json!({"responseData": {
                    "success": true, "outputs": [{"name": "Vertical", "vertical": true}]
                }}),
                _ => panic!("Unexpected request: {data}"),
            }
        });
        assert_eq!(obs.aitum_version().await.unwrap(), "1.0.9");
        let destinations = obs.aitum_destinations().await.unwrap();
        assert_eq!(
            destinations[0].output_name(),
            "vertical_canvas_stream_Vertical"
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
    outputs: Option<Vec<VendorOutput>>,
}

#[derive(Deserialize)]
struct VendorOutput {
    name: String,
    vertical: Option<bool>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

impl AitumResponse {
    fn destinations(self, plugin: Plugin) -> Result<Vec<Destination>> {
        self.outputs
            .ok_or_else(|| Error::ObsRequestError("Aitum did not return destinations".into()))?
            .into_iter()
            .filter(|output| plugin != Plugin::Suite || output.kind.as_deref() == Some("stream"))
            .map(|output| {
                let vertical = match plugin {
                    Plugin::Multistream => output.vertical.ok_or_else(|| {
                        Error::ObsRequestError(
                            "Aitum did not return the destination orientation".into(),
                        )
                    })?,
                    Plugin::Suite => false,
                };
                Ok(Destination {
                    name: output.name,
                    vertical,
                    plugin,
                })
            })
            .collect()
    }
}

impl<CT: ClientTransport> ObsClient<CT> {
    async fn aitum_request(
        &self,
        plugin: Plugin,
        request_type: &str,
        request_data: Option<Value>,
    ) -> Result<AitumResponse> {
        let response: VendorResponse = self
            .send_request(RequestKind::CallVendorRequest {
                vendor_name: plugin.vendor(),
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

    async fn aitum_read(&self, request_type: &str) -> Result<(Plugin, AitumResponse)> {
        let plugin = Plugin::Multistream;
        match self.aitum_request(plugin, request_type, None).await {
            Err(Error::ObsResponseError { code: 600, .. }) => {
                let plugin = Plugin::Suite;
                Ok((
                    plugin,
                    self.aitum_request(plugin, request_type, None).await?,
                ))
            }
            result => Ok((plugin, result?)),
        }
    }

    pub async fn aitum_version(&self) -> Result<String> {
        self.aitum_read("version")
            .await?
            .1
            .version
            .ok_or_else(|| Error::ObsRequestError("Aitum did not return a version".into()))
    }

    pub async fn aitum_destinations(&self) -> Result<Vec<Destination>> {
        let (plugin, response) = self.aitum_read("get_outputs").await?;
        response.destinations(plugin)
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
        let data = match destination.plugin {
            Plugin::Multistream => json!({ "name": name }),
            Plugin::Suite => json!({ "output": name }),
        };
        self.aitum_request(destination.plugin, request, Some(data))
            .await?;
        Ok(())
    }

    pub async fn active_aitum_outputs(&self) -> Result<Vec<String>> {
        let outputs: OutputList = self.send_request(RequestKind::GetOutputList).await?;
        let suite = if outputs
            .outputs
            .iter()
            .any(|output| output.output_active && is_suite_output(&output.output_name))
        {
            self.aitum_request(Plugin::Suite, "get_outputs", None)
                .await?
                .destinations(Plugin::Suite)?
                .into_iter()
                .map(|output| output.output_name())
                .collect::<HashSet<_>>()
        } else {
            HashSet::new()
        };
        Ok(outputs
            .outputs
            .into_iter()
            .filter(|output| {
                output.output_active
                    && (is_aitum_output(&output.output_name) || suite.contains(&output.output_name))
            })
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
