use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use hickory_net::proto::op::{Message, Query, ResponseCode};
use hickory_net::proto::rr::{Name, RData, RecordType};
use reqwest::Url;
use tokio::runtime::Handle;
use tokio::time::timeout;

use super::nameserver::{self, Server, exchange_udp, post};
use super::{Failure, MonoBox, Outcome, Row, Source, Uplink, host};
use crate::Error;
use crate::core::{Ends, Grade, Live};
use crate::error::ErrorKind;

pub const LOOKUP_DOMAIN: &str = "www.google.com";
pub const LOOKUP_SERVERS: [(&str, &str); 12] = [
    ("UDP", "223.5.5.5"),
    ("UDP", "119.29.29.29"),
    ("UDP", "8.8.8.8"),
    ("TCP", "tcp://223.5.5.5"),
    ("DoT", "tls://dns.alidns.com"),
    ("DoT", "tls://dot.pub"),
    ("DoH", "https://dns.alidns.com/dns-query"),
    ("DoH", "https://doh.pub/dns-query"),
    ("DoH", "https://dns.google/dns-query"),
    ("DoH", "https://1.1.1.1/dns-query"),
    ("DoQ", "quic://dns.alidns.com"),
    ("DoH3", "h3://dns.alidns.com/dns-query"),
];
const DOH_URL: &str = "https://223.5.5.5/dns-query";
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Records {
    Addresses(Vec<IpAddr>),
    Empty,
    NoSuchDomain,
    Refused,
    Failed,
    Error(Error),
}

impl Records {
    fn rows(&self, label: &'static str) -> Vec<Row> {
        let (text, grade) = match self {
            Self::Addresses(addresses) => return addresses.iter().map(|ip| Row::new(label, ip.to_string(), None)).collect(),
            Self::Empty => ("无记录", None),
            Self::NoSuchDomain => ("域名不存在", Some(Grade::Bad)),
            Self::Refused => ("服务器拒绝查询", Some(Grade::Bad)),
            Self::Failed => ("服务器查询失败", Some(Grade::Bad)),
            Self::Error(error) => {
                let reason = error.detail().map_or_else(|| error.text(), str::to_owned);
                return vec![Row::new(label, reason, Some(Grade::Bad))];
            }
        };
        vec![Row::new(label, text, grade)]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Reply {
    aliases: Vec<String>,
    records: Records,
}

impl From<&Message> for Reply {
    fn from(message: &Message) -> Self {
        let aliases = message.answers.iter().filter_map(|record| match &record.data {
            RData::CNAME(name) => Some(name.0.to_ascii().trim_end_matches('.').to_owned()),
            _ => None,
        });
        let addresses: Vec<IpAddr> = message
            .answers
            .iter()
            .filter_map(|record| match &record.data {
                RData::A(a) => Some(a.0.into()),
                RData::AAAA(aaaa) => Some(aaaa.0.into()),
                _ => None,
            })
            .collect();
        let records = match message.metadata.response_code {
            ResponseCode::NoError if addresses.is_empty() => Records::Empty,
            ResponseCode::NoError => Records::Addresses(addresses),
            ResponseCode::NXDomain => Records::NoSuchDomain,
            ResponseCode::Refused => Records::Refused,
            _ => Records::Failed,
        };
        Self { aliases: aliases.collect(), records }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    server: String,
    elapsed: Duration,
    aliases: Vec<String>,
    ipv4: Records,
    ipv6: Records,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lookup {
    pub running: bool,
    pub error: Option<Error>,
    found: Option<Found>,
}

impl Ends for Lookup {
    fn end(&mut self, error: Option<Error>) {
        self.running = false;
        self.error = error;
    }
}

pub fn queried_domain(text: &str) -> Result<String, Error> {
    match host::parse(text) {
        Some(host::Host::Domain(domain)) => Ok(domain),
        _ => Err(ErrorKind::InvalidDomain.into()),
    }
}

impl Lookup {
    pub fn run(runtime: &Handle, domain: String, server: String, monobox: MonoBox, source: Source) -> Live<Self> {
        Live::spawn(runtime, Self { running: true, ..Self::default() }, |state| async move {
            let domain = queried_domain(&domain)?;
            let chosen = match server.trim() {
                "" => None,
                server => Some(nameserver::parse(server).ok_or(ErrorKind::InvalidServer)?),
            };
            let queries = [query(&domain, RecordType::A)?, query(&domain, RecordType::AAAA)?];
            let system = tokio::task::spawn_blocking(move || (source.system)(&monobox)).await?;
            let scope = system.uplink.map_or(0, |uplink| uplink.index);
            let servers = match chosen {
                Some(url) => Server::chosen(url, scope).await?,
                None => system.dns.into_iter().map(|ip| Server::system(ip, scope)).collect(),
            };
            let found = look_up(&servers, &queries).await?;
            state.send_modify(|s| s.found = Some(found));
            Ok(())
        })
    }

    pub fn rows(&self) -> Option<Vec<Row>> {
        let found = self.found.as_ref()?;
        let mut rows = vec![Row::new("服务器", found.server.clone(), None), Row::new("用时", Outcome::Delay(found.elapsed).text(), None)];
        rows.extend(found.aliases.iter().map(|name| Row::new("CNAME", name.clone(), None)));
        match (&found.ipv4, &found.ipv6) {
            (Records::NoSuchDomain, Records::Empty) | (Records::Empty, Records::NoSuchDomain) => rows.extend(Records::NoSuchDomain.rows("结果")),
            (a @ (Records::Addresses(_) | Records::Empty | Records::NoSuchDomain), aaaa) if a == aaaa => rows.extend(a.rows("结果")),
            (a, aaaa) => {
                rows.extend(a.rows("A"));
                rows.extend(aaaa.rows("AAAA"));
            }
        }
        Some(rows)
    }
}

async fn look_up(servers: &[Server], queries: &[Message; 2]) -> Result<Found, Error> {
    let mut failure = None;
    for server in servers.iter().chain(servers.iter().filter(|server| server.loses_packets())) {
        let found = ask_both(server, queries).await;
        let (Records::Error(a), Records::Error(aaaa)) = (&found.ipv4, &found.ipv6) else {
            return Ok(found);
        };
        if failure.is_none() || *a.kind() != ErrorKind::Timeout || *aaaa.kind() != ErrorKind::Timeout {
            failure = Some(found);
        }
    }
    failure.ok_or_else(|| ErrorKind::NoNetwork.into())
}

async fn ask_both(server: &Server, [ipv4, ipv6]: &[Message; 2]) -> Found {
    let started = Instant::now();
    let (ipv4, ipv6) = tokio::join!(server.ask(ipv4), server.ask(ipv6));
    let elapsed = started.elapsed();
    let [ipv4, ipv6] = [ipv4, ipv6].map(|reply| match reply {
        Ok(message) => Reply::from(&message),
        Err(error) => Reply { aliases: Vec::new(), records: Records::Error(error) },
    });
    let mut aliases = ipv4.aliases;
    for name in ipv6.aliases {
        if !aliases.contains(&name) {
            aliases.push(name);
        }
    }
    Found { server: server.name.clone(), elapsed, aliases, ipv4: ipv4.records, ipv6: ipv6.records }
}

pub(super) async fn resolve(uplink: &Uplink, host: &str) -> Result<IpAddr, Failure> {
    let query = query(host, if uplink.ipv4.is_some() { RecordType::A } else { RecordType::AAAA })?;
    for server in &uplink.dns {
        let server = nameserver::scoped(SocketAddr::new(*server, 53), uplink.index);
        let answer = timeout(RESOLVE_TIMEOUT, exchange_udp(server, Some(uplink), &query)).await;
        let Ok(Ok(answer)) = answer else { continue };
        match Reply::from(&answer).records {
            records @ (Records::Addresses(_) | Records::Empty | Records::NoSuchDomain) => return first(records, host),
            Records::Refused | Records::Failed | Records::Error(_) => {}
        }
    }
    // Windows strict_route blocks port 53 for every process but the core.
    let answer = post(&bound_client(uplink)?.build()?, Url::parse(DOH_URL)?, &query).await?;
    first(Reply::from(&answer).records, host)
}

fn first(records: Records, host: &str) -> Result<IpAddr, Failure> {
    match records {
        Records::Addresses(addresses) => Ok(addresses[0]),
        _ => Err(format!("no address for {host}").into()),
    }
}

fn query(domain: &str, record: RecordType) -> Result<Message, Error> {
    let mut message = Message::query();
    message.metadata.recursion_desired = true;
    message.add_query(Query::query(Name::from_ascii(domain).map_err(|_| ErrorKind::InvalidDomain)?, record));
    Ok(message)
}

pub(super) fn bound_client(uplink: &Uplink) -> Result<reqwest::ClientBuilder, Failure> {
    let builder = reqwest::Client::builder().no_proxy();
    #[cfg(target_os = "macos")]
    return Ok(builder.interface(&uplink.name));
    #[cfg(not(target_os = "macos"))]
    return Ok(builder.local_address(uplink.address(uplink.ipv4.is_some())?));
}

#[cfg(test)]
mod tests {
    use hickory_net::proto::op::OpCode;
    use hickory_net::proto::rr::Record;
    use hickory_net::proto::rr::rdata::{A, CNAME};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, UdpSocket};

    use super::*;

    const DOMAIN: &str = "www.example.com";

    fn answer(query: &[u8], change: impl FnOnce(&mut Message)) -> Vec<u8> {
        let query = Message::from_vec(query).unwrap();
        let mut message = Message::response(query.metadata.id, OpCode::Query);
        message.queries = query.queries;
        change(&mut message);
        message.to_vec().unwrap()
    }

    fn record(message: &mut Message, rdata: RData) {
        message.answers.push(Record::from_rdata(Name::from_ascii(DOMAIN).unwrap(), 60, rdata));
    }

    fn address(message: &mut Message, last: u8) {
        record(message, RData::A(A::new(17, 253, 1, last)));
    }

    fn queries() -> [Message; 2] {
        [query(DOMAIN, RecordType::A).unwrap(), query(DOMAIN, RecordType::AAAA).unwrap()]
    }

    fn asks_for_ipv4(query: &[u8]) -> bool {
        Message::from_vec(query).unwrap().queries[0].query_type() == RecordType::A
    }

    fn malformed_answer(query: &[u8]) -> Vec<u8> {
        query[..2].to_vec()
    }

    async fn serve(reply: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + 'static) -> SocketAddr {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buffer = [0; 512];
            loop {
                let (length, from) = socket.recv_from(&mut buffer).await.unwrap();
                if let Some(answer) = reply(&buffer[..length]) {
                    socket.send_to(&answer, from).await.unwrap();
                }
            }
        });
        address
    }

    async fn ask(address: SocketAddr) -> Result<Found, Error> {
        let servers = Server::chosen(nameserver::parse(&address.to_string()).unwrap(), 0).await.unwrap();
        look_up(&servers, &queries()).await
    }

    fn texts(found: Result<Found, Error>) -> Vec<(String, String)> {
        let lookup = Lookup { found: Some(found.unwrap()), ..Lookup::default() };
        lookup.rows().unwrap().into_iter().skip(2).map(|row| (row.label, row.value)).collect()
    }

    fn row(label: &str, value: &str) -> (String, String) {
        (label.into(), value.into())
    }

    #[tokio::test]
    async fn aliases_and_addresses_of_both_families_are_listed() {
        let server = serve(|query| {
            let ipv4 = asks_for_ipv4(query);
            Some(answer(query, |message| {
                record(message, RData::CNAME(CNAME(Name::from_ascii("edge.example.net.").unwrap())));
                if ipv4 {
                    address(message, 2);
                    address(message, 3);
                }
            }))
        })
        .await;
        assert_eq!(texts(ask(server).await), [row("CNAME", "edge.example.net"), row("A", "17.253.1.2"), row("A", "17.253.1.3"), row("AAAA", "无记录")]);
    }

    #[tokio::test]
    async fn a_missing_domain_is_told_once() {
        let server = serve(|query| Some(answer(query, |message| message.metadata.response_code = ResponseCode::NXDomain))).await;
        assert_eq!(texts(ask(server).await), [row("结果", "域名不存在")]);
        let half = serve(|query| {
            let ipv4 = asks_for_ipv4(query);
            Some(answer(query, |message| if ipv4 { message.metadata.response_code = ResponseCode::NXDomain }))
        })
        .await;
        assert_eq!(texts(ask(half).await), [row("结果", "域名不存在")]);
    }

    #[tokio::test]
    async fn one_silent_family_does_not_hide_the_other() {
        let server = serve(|query| asks_for_ipv4(query).then(|| answer(query, |message| address(message, 2)))).await;
        assert_eq!(texts(ask(server).await), [row("A", "17.253.1.2"), row("AAAA", "请求超时")]);
    }

    #[tokio::test(start_paused = true)]
    async fn both_timeouts_are_shown_for_the_silent_server() {
        let silent = serve(|_| None).await;
        let found = ask(silent).await.unwrap();
        assert_eq!(found.server, silent.to_string());
        assert_eq!(texts(Ok(found)), [row("A", "请求超时"), row("AAAA", "请求超时")]);
    }

    #[tokio::test]
    async fn a_failure_with_a_reason_is_told_over_a_silence() {
        let broken = serve(|query| Some(malformed_answer(query))).await;
        let silent = serve(|_| None).await;
        let mut servers = Vec::new();
        for address in [broken, silent] {
            servers.extend(Server::chosen(nameserver::parse(&address.to_string()).unwrap(), 0).await.unwrap());
        }
        assert_eq!(look_up(&servers, &queries()).await.unwrap().server, broken.to_string());
    }

    #[tokio::test]
    async fn a_silent_a_query_does_not_hide_an_aaaa_failure() {
        let server = serve(|query| (!asks_for_ipv4(query)).then(|| malformed_answer(query))).await;
        let reason = Message::from_vec(&[0, 0]).unwrap_err().to_string();
        assert_eq!(texts(ask(server).await), [row("A", "请求超时"), row("AAAA", &reason)]);
    }

    #[tokio::test]
    async fn a_valid_answer_keeps_the_other_familys_error() {
        let server = serve(|query| Some(if asks_for_ipv4(query) { answer(query, |message| address(message, 2)) } else { malformed_answer(query) })).await;
        let reason = Message::from_vec(&[0, 0]).unwrap_err().to_string();
        assert_eq!(texts(ask(server).await), [row("A", "17.253.1.2"), row("AAAA", &reason)]);
    }

    #[tokio::test]
    async fn a_truncated_answer_is_asked_again_over_tcp() {
        let server = serve(|query| Some(answer(query, |message| message.metadata.truncation = true))).await;
        let listener = TcpListener::bind(server).await.unwrap();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut query = vec![0; stream.read_u16().await.unwrap().into()];
                stream.read_exact(&mut query).await.unwrap();
                let answer = answer(&query, |message| address(message, 9));
                stream.write_u16(answer.len() as u16).await.unwrap();
                stream.write_all(&answer).await.unwrap();
            }
        });
        assert_eq!(texts(ask(server).await), [row("结果", "17.253.1.9")]);
    }

    #[test]
    fn every_preset_server_is_read_with_the_protocol_it_is_listed_under() {
        for (protocol, server) in LOOKUP_SERVERS {
            let scheme = match protocol {
                "DoT" => "tls",
                "DoH" => "https",
                "DoQ" => "quic",
                "DoH3" => "h3",
                plain => &plain.to_lowercase(),
            };
            assert_eq!(nameserver::parse(server).unwrap().scheme(), scheme);
        }
    }

    #[test]
    fn a_name_no_server_would_accept_is_an_invalid_domain() {
        assert_eq!(query(&"a".repeat(64), RecordType::A).unwrap_err().kind(), &ErrorKind::InvalidDomain);
    }
}
