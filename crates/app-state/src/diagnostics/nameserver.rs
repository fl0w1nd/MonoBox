use std::io;
use std::net::{IpAddr, SocketAddr, SocketAddrV6};

use hickory_net::proto::op::Message;
use reqwest::Url;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;

use super::Uplink;

pub(super) fn scoped(address: SocketAddr, scope: u32) -> SocketAddr {
    match address.ip() {
        IpAddr::V6(ip) if ip.is_unicast_link_local() => SocketAddrV6::new(ip, address.port(), 0, scope).into(),
        _ => address,
    }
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
