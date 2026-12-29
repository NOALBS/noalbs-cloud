//! OpenIRL: `GET stats_url` (e.g. `…/stats/play_<id>`); the `publisher` object is
//! only there while someone is publishing.

use serde::Deserialize;

use super::{Error, Fetcher, Result, Source, fetch_body, report};
use crate::switcher::{SwitchType, Triggers};

#[derive(Debug)]
pub struct Stat {
    /// kbps
    pub bitrate: u32,
    /// ms
    pub rtt: Option<f64>,
}

#[derive(Deserialize)]
struct Publisher {
    bitrate: u32,
    rtt: Option<f64>,
    #[serde(default)]
    peers: Vec<Peer>,
}

#[derive(Deserialize)]
struct Peer {
    bitrate: Option<u32>,
    throughput: Option<u32>,
    rtt: Option<f64>,
}

impl Publisher {
    fn rtt(&self) -> Option<f64> {
        if self.rtt.is_some() {
            return self.rtt;
        }

        let mut weighted_rtt = 0.0;
        let mut total_weight = 0u64;
        for peer in &self.peers {
            let weight = peer.bitrate.or(peer.throughput).unwrap_or(0);
            if let Some(rtt) = peer.rtt
                && weight > 0
                && rtt.is_finite()
                && rtt >= 0.0
            {
                weighted_rtt += rtt * f64::from(weight);
                total_weight += u64::from(weight);
            }
        }
        if total_weight == 0 {
            return None;
        }
        Some(weighted_rtt / total_weight as f64)
    }
}

pub struct OpenIrl {
    source: Source,
}

impl OpenIrl {
    pub async fn run(source: Source) {
        super::poll(Self { source }).await;
    }

    async fn stats(&self) -> Result<(Stat, serde_json::Value)> {
        let request = self
            .source
            .reqwest_client
            .get(&self.source.server.stats_url);
        parse(&fetch_body(request).await?)
    }
}

fn parse(body: &[u8]) -> Result<(Stat, serde_json::Value)> {
    let data: serde_json::Value = serde_json::from_slice(body).map_err(|_| Error::Deserialize)?;
    // No publisher: the stream is offline.
    let publisher = data.get("publisher").cloned().ok_or(Error::NotReady)?;
    let stats = Publisher::deserialize(&publisher).map_err(|_| Error::Deserialize)?;
    let stat = Stat {
        bitrate: stats.bitrate,
        rtt: stats.rtt(),
    };

    Ok((stat, publisher))
}

pub fn switch_type(stat: &Stat, triggers: &Triggers) -> SwitchType {
    if let Some(offline) = triggers.offline
        && stat.bitrate > 0
        && stat.bitrate <= offline
    {
        return SwitchType::Offline;
    }

    if let Some(rtt_offline) = triggers.rtt_offline
        && stat.rtt.is_some_and(|rtt| rtt >= rtt_offline.into())
    {
        return SwitchType::Offline;
    }

    if stat.bitrate == 0 {
        return SwitchType::Offline;
    }

    if stat.bitrate == 1 {
        return SwitchType::Previous;
    }

    if let Some(low) = triggers.low
        && stat.bitrate <= low
    {
        return SwitchType::Low;
    }

    if let Some(rtt) = triggers.rtt
        && stat.rtt.is_some_and(|observed| observed >= rtt.into())
    {
        return SwitchType::Low;
    }

    SwitchType::Normal
}

impl Fetcher for OpenIrl {
    const KIND: &'static str = "OpenIRL";

    fn source(&self) -> &Source {
        &self.source
    }

    async fn fetch(&mut self) -> Result<()> {
        let (stat, raw) = self.stats().await?;
        let switch_type = switch_type(&stat, &self.source.triggers().await);
        report(&self.source, stat.bitrate, stat.rtt, switch_type, raw);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{parse, switch_type};
    use crate::{
        stream_servers::{Error, test_triggers as triggers},
        switcher::SwitchType,
    };

    #[test]
    fn reads_the_publisher_when_live() {
        let body = br#"{"publisher":{"bitrate":5800,"buffer":1000,"dropped_pkts":0,"latency":2000,"rtt":35.1,"uptime":60}}"#;
        let (stat, _) = parse(body).unwrap();
        assert_eq!(stat.bitrate, 5800);
        assert_eq!(stat.rtt, Some(35.1));
        assert_eq!(switch_type(&stat, &triggers()), SwitchType::Normal);

        assert!(matches!(parse(br#"{"status":"ok"}"#), Err(Error::NotReady)));

        let (zero, _) = parse(br#"{"publisher":{"bitrate":0,"rtt":0}}"#).unwrap();
        assert_eq!(switch_type(&zero, &triggers()), SwitchType::Offline);
    }

    #[test]
    fn keeps_the_reported_bonded_stream_live() {
        let body = br#"{"publisher":{"bitrate":2609,"buffer":979,"delivered":100.0,"dropped_pkts":0,"latency":1000,"peers":[{"bitrate":1366,"connection_id":"d949cc08","jitter":0.058,"rtt":0.267,"throughput":1374,"uptime":37},{"bitrate":1246,"connection_id":"4d25b1cb","jitter":0.05,"rtt":0.317,"throughput":1246,"uptime":37}],"quality":100.0,"throughput":2620,"uptime":5},"status":"ok"}"#;
        let (stat, raw) = parse(body).unwrap();
        let expected = (1366.0 * 0.267 + 1246.0 * 0.317) / (1366.0 + 1246.0);
        assert!((stat.rtt.unwrap() - expected).abs() < 1e-9);
        assert_eq!(stat.bitrate, 2609);
        assert_eq!(raw["peers"].as_array().unwrap().len(), 2);
        assert_eq!(switch_type(&stat, &triggers()), SwitchType::Normal);
    }

    #[test]
    fn prefers_publisher_rtt_even_if_peers_omit_rtt() {
        let (stat, _) = parse(
            br#"{"publisher":{"bitrate":3000,"rtt":30.0,"peers":[{"bitrate":2000},{"bitrate":1000,"rtt":100.0}]}}"#,
        )
        .unwrap();
        assert_eq!(stat.rtt, Some(30.0));
    }

    #[test]
    fn uses_valid_active_peer_rtt_for_switching() {
        let (stat, _) = parse(
            br#"{"publisher":{"bitrate":3000,"peers":[{"throughput":1000,"rtt":60.0},{"bitrate":0,"throughput":2000,"rtt":1000.0},{"throughput":3000},{"bitrate":1000,"rtt":-1.0}]}}"#,
        )
        .unwrap();
        assert_eq!(stat.rtt, Some(60.0));

        let mut triggers = triggers();
        triggers.rtt = Some(60);
        triggers.rtt_offline = Some(61);
        assert_eq!(switch_type(&stat, &triggers), SwitchType::Low);
        triggers.rtt_offline = Some(60);
        assert_eq!(switch_type(&stat, &triggers), SwitchType::Offline);
    }

    #[test]
    fn ignores_rtt_triggers_when_no_rtt_is_available() {
        let mut triggers = triggers();
        triggers.rtt_offline = Some(0);
        for body in [
            br#"{"publisher":{"bitrate":3000}}"#.as_slice(),
            br#"{"publisher":{"bitrate":3000,"peers":[{"bitrate":1000},{"bitrate":0,"rtt":60.0}]}}"#,
        ] {
            let (stat, _) = parse(body).unwrap();
            assert_eq!(stat.rtt, None);
            assert_eq!(switch_type(&stat, &triggers), SwitchType::Normal);
        }
    }

    #[test]
    fn rejects_malformed_publisher_stats() {
        assert!(matches!(
            parse(br#"{"publisher":{"rtt":20}}"#),
            Err(Error::Deserialize)
        ));
    }
}
