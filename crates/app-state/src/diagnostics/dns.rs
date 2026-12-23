use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use hickory_net::proto::op::{Message, Query, ResponseCode};
use hickory_net::proto::rr::{Name, RData, RecordType};
use reqwest::Url;
use tokio::time::timeout;

use super::nameserver::{self, exchange_udp, post};
use super::{Failure, Uplink};

const DOH_URL: &str = "https://223.5.5.5/dns-query";
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(1);

enum Records {
    Addresses(Vec<IpAddr>),
    Empty,
    NoSuchDomain,
    Failed,
}

impl From<&Message> for Records {
    fn from(message: &Message) -> Self {
        let addresses: Vec<IpAddr> = message
            .answers
            .iter()
            .filter_map(|record| match &record.data {
                RData::A(a) => Some(a.0.into()),
                RData::AAAA(aaaa) => Some(aaaa.0.into()),
                _ => None,
            })
            .collect();
        match message.metadata.response_code {
            ResponseCode::NoError if addresses.is_empty() => Self::Empty,
            ResponseCode::NoError => Self::Addresses(addresses),
            ResponseCode::NXDomain => Self::NoSuchDomain,
            _ => Self::Failed,
        }
    }
}

pub(super) async fn resolve(uplink: &Uplink, host: &str) -> Result<IpAddr, Failure> {
    let query = query(host, if uplink.ipv4.is_some() { RecordType::A } else { RecordType::AAAA })?;
    for server in &uplink.dns {
        let server = nameserver::scoped(SocketAddr::new(*server, 53), uplink.index);
        let answer = timeout(RESOLVE_TIMEOUT, exchange_udp(server, Some(uplink), &query)).await;
        let Ok(Ok(answer)) = answer else { continue };
        match Records::from(&answer) {
            records @ (Records::Addresses(_) | Records::Empty | Records::NoSuchDomain) => return first(records, host),
            Records::Failed => {}
        }
    }
    // Windows strict_route blocks port 53 for every process but the core.
    let answer = post(&bound_client(uplink)?.build()?, Url::parse(DOH_URL)?, &query).await?;
    first(Records::from(&answer), host)
}

fn first(records: Records, host: &str) -> Result<IpAddr, Failure> {
    match records {
        Records::Addresses(addresses) => Ok(addresses[0]),
        _ => Err(format!("no address for {host}").into()),
    }
}

fn query(domain: &str, record: RecordType) -> Result<Message, Failure> {
    let mut message = Message::query();
    message.metadata.recursion_desired = true;
    message.add_query(Query::query(Name::from_ascii(domain)?, record));
    Ok(message)
}

pub(super) fn bound_client(uplink: &Uplink) -> Result<reqwest::ClientBuilder, Failure> {
    let builder = reqwest::Client::builder().no_proxy();
    #[cfg(target_os = "macos")]
    return Ok(builder.interface(&uplink.name));
    #[cfg(not(target_os = "macos"))]
    return Ok(builder.local_address(uplink.address(uplink.ipv4.is_some())?));
}
