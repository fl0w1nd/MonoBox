use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::sync::Arc;
use std::time::Duration;

use hickory_net::h3::H3ClientStream;
use hickory_net::proto::op::{DnsRequest, DnsRequestOptions, Message};
use hickory_net::quic::QuicClientStream;
use hickory_net::runtime::{RuntimeProvider, Spawn, TokioRuntimeProvider};
use hickory_net::tcp::TcpClientStream;
use hickory_net::tls::{client_config, tls_client_connect};
use hickory_net::xfer::{DnsExchange, DnsRequestSender, FirstAnswer};
use hickory_net::{DnsHandle, DnsMultiplexer, NetError};
use reqwest::Url;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::{UdpSocket, lookup_host};
use tokio::time::timeout;

use super::Uplink;
use super::host::{self, Host};
use crate::Error;
use crate::error::ErrorKind;

const DATAGRAM_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_PATH: &str = "/dns-query";

#[derive(Debug, Clone)]
pub(super) struct Server {
    pub(super) name: String,
    transport: Transport,
}

#[derive(Debug, Clone)]
enum Transport {
    Udp(SocketAddr),
    Tcp(SocketAddr),
    Tls(SocketAddr, String),
    Quic(SocketAddr, Arc<str>),
    Https(reqwest::Client, Url),
    H3(SocketAddr, Arc<str>, Arc<str>),
}

pub(super) fn parse(text: &str) -> Option<Url> {
    let text = text.trim();
    let url = match text.parse::<Ipv6Addr>() {
        Ok(ip) => format!("udp://[{ip}]"),
        Err(_) if text.contains("://") => text.to_owned(),
        Err(_) => format!("udp://{text}"),
    };
    let mut url = Url::parse(&url).ok()?;
    host::parse(url.host_str()?)?;
    let pathless = matches!(url.path(), "" | "/");
    match url.scheme() {
        "https" | "h3" if pathless => url.set_path(HTTP_PATH),
        "https" | "h3" => {}
        "udp" | "tcp" | "tls" | "quic" if pathless => {}
        _ => return None,
    }
    Some(url)
}

impl Server {
    pub(super) fn system(ip: IpAddr, scope: u32) -> Self {
        Self { name: ip.to_string(), transport: Transport::Udp(scoped(SocketAddr::new(ip, 53), scope)) }
    }

    pub(super) async fn chosen(url: Url, scope: u32) -> Result<Vec<Self>, Error> {
        let name = url.as_str().trim_start_matches("udp://").to_owned();
        if url.scheme() == "https" {
            let client = reqwest::Client::builder().no_proxy().build().map_err(|error| Error::other(lifecycle::error::chain(&error)))?;
            return Ok(vec![Self { name, transport: Transport::Https(client, url) }]);
        }
        let host = url.host_str().and_then(host::parse).ok_or(ErrorKind::InvalidServer)?;
        let port = url.port().unwrap_or(match url.scheme() {
            "tls" | "quic" => 853,
            "h3" => 443,
            _ => 53,
        });
        let identity = match &host {
            Host::Address(ip) => ip.to_string(),
            Host::Domain(domain) => domain.clone(),
        };
        let path = url.query().map_or_else(|| url.path().to_owned(), |query| format!("{}?{query}", url.path()));
        let transport = |address| match url.scheme() {
            "tcp" => Transport::Tcp(address),
            "tls" => Transport::Tls(address, identity.clone()),
            "quic" => Transport::Quic(address, identity.as_str().into()),
            "h3" => Transport::H3(address, identity.as_str().into(), path.as_str().into()),
            _ => Transport::Udp(address),
        };
        let addresses = addresses(host, port).await?.into_iter().map(|address| scoped(address, scope));
        Ok(addresses.map(|address| Self { name: name.clone(), transport: transport(address) }).collect())
    }

    pub(super) fn loses_packets(&self) -> bool {
        matches!(self.transport, Transport::Udp(_))
    }

    pub(super) async fn ask(&self, query: &Message) -> Result<Message, Error> {
        let limit = if self.loses_packets() { DATAGRAM_TIMEOUT } else { CONNECTION_TIMEOUT };
        timeout(limit, self.exchange(query)).await.map_err(|_| Error::from(ErrorKind::Timeout))?
    }

    async fn exchange(&self, query: &Message) -> Result<Message, Error> {
        let request = DnsRequest::new(query.clone(), DnsRequestOptions::default());
        let unreachable = |error: NetError| reason(error).map_or(ErrorKind::Timeout.into(), |reason| self.unreachable(reason));
        // Dropping it aborts the connections it drives.
        let runtime = TokioRuntimeProvider::new();
        let answer = match &self.transport {
            Transport::Udp(address) => {
                let answer = exchange_udp(*address, None, query).await.map_err(|error| self.unreachable(error))?;
                if !answer.metadata.truncation {
                    return Ok(answer);
                }
                let connection = TcpClientStream::exchange(*address, None, DATAGRAM_TIMEOUT, None, runtime.clone()).await.map_err(unreachable)?;
                connection.send(request).first_answer().await
            }
            Transport::Tcp(address) => {
                let connection = TcpClientStream::exchange(*address, None, CONNECTION_TIMEOUT, None, runtime.clone()).await.map_err(unreachable)?;
                connection.send(request).first_answer().await
            }
            Transport::Tls(address, identity) => {
                let connection = connect_tls(*address, identity, &runtime).await.map_err(unreachable)?;
                connection.send(request).first_answer().await
            }
            Transport::Quic(address, identity) => {
                let config = client_config().map_err(|error| unreachable(error.into()))?;
                let mut connection = QuicClientStream::builder().crypto_config(config).build(*address, identity.clone()).await.map_err(unreachable)?;
                connection.send_message(request).first_answer().await
            }
            Transport::H3(address, identity, path) => {
                let config = client_config().map_err(|error| unreachable(error.into()))?;
                let connection = H3ClientStream::builder().crypto_config(config).build(*address, identity.clone(), path.clone());
                connection.await.map_err(unreachable)?.send_message(request).first_answer().await
            }
            Transport::Https(client, url) => return post(client, url.clone(), query).await.map_err(|error| self.rejected(error)),
        };
        match answer {
            Ok(answer) => Ok(answer.into_message()),
            Err(NetError::Http { status, .. }) => Err(ErrorKind::ServerStatus(status.as_u16()).into()),
            Err(error) => Err(reason(error).map_or(ErrorKind::Timeout.into(), Error::other)),
        }
    }

    fn unreachable(&self, error: impl ToString) -> Error {
        Error::new(ErrorKind::CannotConnect { host: self.name.clone() }, error.to_string())
    }

    fn rejected(&self, error: PostError) -> Error {
        match error {
            PostError::Http(error) if error.is_connect() => self.unreachable(lifecycle::error::chain(&error.without_url())),
            PostError::Http(error) => match error.status() {
                Some(status) => ErrorKind::ServerStatus(status.as_u16()).into(),
                None => Error::other(lifecycle::error::chain(&error.without_url())),
            },
            error => Error::other(lifecycle::error::chain(&error)),
        }
    }
}

fn reason(error: NetError) -> Option<String> {
    match error {
        NetError::Timeout => None,
        NetError::Io(error) if error.kind() == io::ErrorKind::TimedOut => None,
        NetError::Io(error) => Some(error.to_string()),
        error => Some(error.to_string()),
    }
}

async fn addresses(host: Host, port: u16) -> Result<Vec<SocketAddr>, Error> {
    let domain = match host {
        Host::Address(ip) => return Ok(vec![SocketAddr::new(ip, port)]),
        Host::Domain(domain) => domain,
    };
    let unresolved = |detail: String| Error::new(ErrorKind::Unresolved, detail);
    let found = timeout(CONNECTION_TIMEOUT, lookup_host((&*domain, port))).await.map_err(|_| unresolved(domain.clone()))?;
    let mut addresses: Vec<SocketAddr> = found.map_err(|error| unresolved(format!("{domain}: {error}")))?.collect();
    let mut families = Vec::new();
    addresses.retain(|address| {
        let new = !families.contains(&address.is_ipv4());
        families.push(address.is_ipv4());
        new
    });
    if addresses.is_empty() { Err(unresolved(domain)) } else { Ok(addresses) }
}

pub(super) fn scoped(address: SocketAddr, scope: u32) -> SocketAddr {
    match address.ip() {
        IpAddr::V6(ip) if ip.is_unicast_link_local() => SocketAddrV6::new(ip, address.port(), 0, scope).into(),
        _ => address,
    }
}

// hickory's own DoT exchange withholds SNI, by which some services tell their users apart.
async fn connect_tls(address: SocketAddr, identity: &str, runtime: &TokioRuntimeProvider) -> Result<DnsExchange<TokioRuntimeProvider>, NetError> {
    let identity = identity.to_owned().try_into().map_err(|_| NetError::Message("invalid server name"))?;
    let (stream, sender) = tls_client_connect(address, identity, Arc::new(client_config()?), runtime.clone());
    let (exchange, background) = DnsExchange::from_stream(DnsMultiplexer::new(stream.await?, sender));
    runtime.create_handle().spawn_bg(background);
    Ok(exchange)
}

#[derive(Debug, thiserror::Error)]
pub(super) enum PostError {
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error("malformed DNS message: {0}")]
    Malformed(String),
}

pub(super) async fn post(client: &reqwest::Client, url: Url, query: &Message) -> Result<Message, PostError> {
    let malformed = |error: &dyn std::error::Error| PostError::Malformed(error.to_string());
    let mut query = query.clone();
    query.metadata.id = 0;
    let request = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/dns-message")
        .header(reqwest::header::ACCEPT, "application/dns-message")
        .body(query.to_vec().map_err(|error| malformed(&error))?);
    let answer = request.send().await?.error_for_status()?.bytes().await?;
    Message::from_vec(&answer).map_err(|error| malformed(&error))
}

pub(super) async fn exchange_udp(server: SocketAddr, uplink: Option<&Uplink>, query: &Message) -> io::Result<Message> {
    let socket = Socket::new(Domain::for_address(server), Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_nonblocking(true)?;
    if let Some(uplink) = uplink.filter(|_| !server.ip().is_loopback()) {
        bind(&socket, uplink, server)?;
    }
    socket.connect(&server.into())?;
    let socket = UdpSocket::from_std(socket.into())?;
    socket.send(&query.to_vec().map_err(io::Error::other)?).await?;
    let mut answer = vec![0; 4096];
    loop {
        let length = socket.recv(&mut answer).await?;
        if answer[..length].starts_with(&query.metadata.id.to_be_bytes()) {
            return Message::from_vec(&answer[..length]).map_err(io::Error::other);
        }
    }
}

#[cfg(target_os = "macos")]
fn bind(socket: &Socket, uplink: &Uplink, target: SocketAddr) -> io::Result<()> {
    let index = std::num::NonZeroU32::new(uplink.index);
    if target.is_ipv4() { socket.bind_device_by_index_v4(index) } else { socket.bind_device_by_index_v6(index) }
}

#[cfg(not(target_os = "macos"))]
fn bind(socket: &Socket, uplink: &Uplink, target: SocketAddr) -> io::Result<()> {
    if matches!(target.ip(), IpAddr::V6(ip) if ip.is_unicast_link_local()) {
        return Ok(());
    }
    socket.bind(&SocketAddr::new(uplink.address(target.is_ipv4())?, 0).into())
}

#[cfg(test)]
mod tests {
    use hickory_net::proto::op::{OpCode, Query};
    use hickory_net::proto::rr::{Name, RecordType};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn query() -> Message {
        let mut message = Message::query();
        message.metadata.id = 7;
        message.add_query(Query::query(Name::from_ascii("www.example.com").unwrap(), RecordType::A));
        message
    }

    #[test]
    fn a_server_is_read_with_its_protocol() {
        let read = |text: &str| parse(text).map(|url| url.to_string());
        for (text, url) in [
            ("8.8.8.8", "udp://8.8.8.8"),
            (" 8.8.8.8:5353 ", "udp://8.8.8.8:5353"),
            ("2001:db8::1", "udp://[2001:db8::1]"),
            ("[2001:db8::1]:5353", "udp://[2001:db8::1]:5353"),
            ("dns.example.com", "udp://dns.example.com"),
            ("tcp://8.8.8.8", "tcp://8.8.8.8"),
            ("tls://dns.example.com:8853", "tls://dns.example.com:8853"),
            ("quic://dns.example.com/", "quic://dns.example.com/"),
            ("https://dns.example.com", "https://dns.example.com/dns-query"),
            ("HTTPS://dns.example.com:8443/id/q?key=1", "https://dns.example.com:8443/id/q?key=1"),
            ("h3://dns.example.com", "h3://dns.example.com/dns-query"),
        ] {
            assert_eq!(read(text).as_deref(), Some(url), "{text}");
        }
        for text in ["http://dns.example.com", "sdns://AgcA", "8.8.8.8/dns-query", "tls://dns.example.com/dns-query", "8.8.8.8:99999", "8.8.8.8 1.1.1.1", "tls://", "https://", "://"] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[tokio::test]
    async fn a_port_of_its_own_replaces_the_default_of_each_protocol() {
        for (text, name, port) in [
            ("127.0.0.1", "127.0.0.1", 53),
            ("tcp://127.0.0.1", "tcp://127.0.0.1", 53),
            ("tls://127.0.0.1", "tls://127.0.0.1", 853),
            ("quic://127.0.0.1", "quic://127.0.0.1", 853),
            ("h3://127.0.0.1", "h3://127.0.0.1/dns-query", 443),
            ("h3://127.0.0.1:8443", "h3://127.0.0.1:8443/dns-query", 8443),
        ] {
            let servers = Server::chosen(parse(text).unwrap(), 0).await.unwrap();
            let [Server { name: shown, transport: Transport::Udp(address) | Transport::Tcp(address) | Transport::Tls(address, _) | Transport::Quic(address, _) | Transport::H3(address, ..) }] = &servers[..] else { panic!("{text}") };
            assert_eq!((shown.as_str(), address.port()), (name, port), "{text}");
        }
        let link_local = Server::chosen(parse("fe80::1").unwrap(), 9).await.unwrap();
        assert!(matches!(link_local[0].transport, Transport::Udp(SocketAddr::V6(address)) if address.scope_id() == 9));
    }

    #[tokio::test]
    async fn dns_over_tls_tells_the_server_its_name() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Server { name: "test".into(), transport: Transport::Tls(listener.local_addr().unwrap(), "abc123.dns.example.com".into()) };
        let hello = async {
            let (stream, _) = listener.accept().await.unwrap();
            let hello = tokio_rustls::LazyConfigAcceptor::new(Default::default(), stream).await.unwrap();
            hello.client_hello().server_name().map(str::to_owned)
        };
        let (name, answer) = tokio::join!(hello, async { server.ask(&query()).await });
        assert_eq!(name.as_deref(), Some("abc123.dns.example.com"));
        assert!(matches!(answer.unwrap_err().kind(), ErrorKind::CannotConnect { .. }));
    }

    async fn https(status: &'static str, body: Vec<u8>) -> (String, Result<Message, Error>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/id/dns-query?key=1", listener.local_addr().unwrap())).unwrap();
        let server = Server { name: "test".into(), transport: Transport::Https(reqwest::Client::builder().no_proxy().build().unwrap(), url) };
        let serve = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut expected = query();
            expected.metadata.id = 0;
            let expected = expected.to_vec().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(&expected) {
                assert_ne!(stream.read_buf(&mut request).await.unwrap(), 0);
            }
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            stream.write_all(&[head.as_bytes(), &body].concat()).await.unwrap();
            String::from_utf8_lossy(&request).lines().next().unwrap().to_owned()
        };
        let query = query();
        tokio::join!(serve, server.ask(&query))
    }

    #[tokio::test]
    async fn dns_over_https_posts_to_the_given_path() {
        let reply = Message::response(0, OpCode::Query);
        let (line, answer) = https("200 OK", reply.to_vec().unwrap()).await;
        assert_eq!(line, "POST /id/dns-query?key=1 HTTP/1.1");
        assert_eq!(answer.unwrap(), reply);
        assert_eq!(https("404 Not Found", Vec::new()).await.1.unwrap_err().kind(), &ErrorKind::ServerStatus(404));
        assert_eq!(https("200 OK", b"<html>".to_vec()).await.1.unwrap_err().kind(), &ErrorKind::Other);
    }
}
