use std::io;
use std::net::IpAddr;
use std::time::Duration;

use super::{Outcome, Uplink};

#[cfg(target_os = "macos")]
pub(super) struct Echo {
    _client: surge_ping::Client,
    pinger: surge_ping::Pinger,
    sequence: u16,
}

#[cfg(target_os = "macos")]
impl Echo {
    pub async fn new(target: IpAddr, via: Option<&Uplink>, limit: Duration) -> io::Result<Self> {
        use surge_ping::{Client, Config, ICMP, PingIdentifier};
        let mut config = Config::builder().kind(if target.is_ipv4() { ICMP::V4 } else { ICMP::V6 });
        if let Some(index) = via.and_then(|uplink| std::num::NonZeroU32::new(uplink.index)) {
            config = config.interface_index(index);
        }
        let mut id = [0; 2];
        getrandom::fill(&mut id).map_err(|error| io::Error::other(error.to_string()))?;
        let client = Client::new(&config.build())?;
        let mut pinger = client.pinger(target, PingIdentifier(u16::from_ne_bytes(id))).await;
        pinger.timeout(limit);
        Ok(Self { _client: client, pinger, sequence: 0 })
    }

    pub async fn send(&mut self) -> Outcome {
        let sequence = surge_ping::PingSequence(self.sequence);
        self.sequence = self.sequence.wrapping_add(1);
        match self.pinger.ping(sequence, &[0; 56]).await {
            Ok((_, delay)) => Outcome::Delay(delay),
            Err(surge_ping::SurgeError::Timeout { .. }) => Outcome::Timeout,
            Err(error) => {
                tracing::info!(%error, "echo request failed");
                Outcome::Failed
            }
        }
    }
}

#[cfg(windows)]
pub(super) struct Echo(ping_async::IcmpEchoRequestor);

#[cfg(windows)]
impl Echo {
    pub async fn new(target: IpAddr, via: Option<&Uplink>, limit: Duration) -> io::Result<Self> {
        let source = via.map(|uplink| uplink.address(target.is_ipv4())).transpose()?;
        ping_async::IcmpEchoRequestor::new(target, source, None, Some(limit)).map(Self)
    }

    pub async fn send(&mut self) -> Outcome {
        use ping_async::IcmpEchoStatus as Status;
        match self.0.send().await {
            Ok(reply) => match reply.status() {
                Status::Success => Outcome::Delay(reply.round_trip_time()),
                Status::TimedOut => Outcome::Timeout,
                Status::Unreachable | Status::Unknown => Outcome::Failed,
            },
            Err(error) => {
                tracing::info!(%error, "echo request failed");
                Outcome::Failed
            }
        }
    }
}
