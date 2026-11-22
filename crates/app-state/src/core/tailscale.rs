//! Tailscale endpoints as the core reports them, pings to their peers, Taildrop's inbox and the
//! files sent from here.

use std::collections::VecDeque;

use core_client::proto;

use super::Grade;
use crate::Error;

/// Replies a ping keeps, oldest first.
pub const PING_HISTORY: usize = 30;
/// Peers whose key expires within this many milliseconds are marked.
const EXPIRY_NOTICE: i64 = 30 * 86_400_000;

/// What the running core's Tailscale endpoints show, and the sends started from here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tailscale {
    /// In the core's order; empty while no core runs or its profile has none.
    pub endpoints: Vec<Endpoint>,
    /// Whether peers are reached through DERP relays only, for every endpoint of the core;
    /// `None` when the core cannot force it.
    pub force_relay: Option<bool>,
    /// File sends, oldest first, until closed.
    pub outgoing_transfers: Vec<OutgoingTransfer>,
}

impl Tailscale {
    pub fn endpoint(&self, tag: &str) -> Option<&Endpoint> {
        self.endpoints.iter().find(|e| e.tag == tag)
    }

    /// Sends through endpoint `tag`.
    pub fn outgoing_transfers_of<'a>(&'a self, tag: &'a str) -> impl Iterator<Item = &'a OutgoingTransfer> {
        self.outgoing_transfers.iter().filter(move |s| s.endpoint == tag)
    }

    /// A send through endpoint `tag` failed and is still listed.
    pub fn send_failed(&self, tag: &str) -> bool {
        self.outgoing_transfers_of(tag).any(|s| s.error.is_some())
    }

    /// Sends that failed in `self` but not in `before`.
    pub fn new_failures<'a>(&'a self, before: &'a Tailscale) -> impl Iterator<Item = &'a OutgoingTransfer> {
        self.outgoing_transfers.iter().filter(|s| {
            s.error.is_some() && !before.outgoing_transfers.iter().any(|b| b.id == s.id && b.error.is_some())
        })
    }
}

/// The state of an endpoint's connection to its tailnet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    NoState,
    InUseOtherUser,
    NeedsLogin,
    NeedsMachineAuth,
    Stopped,
    Starting,
    Running,
    Unknown,
}

impl State {
    fn parse(state: &str) -> Self {
        match state {
            "NoState" => Self::NoState,
            "InUseOtherUser" => Self::InUseOtherUser,
            "NeedsLogin" => Self::NeedsLogin,
            "NeedsMachineAuth" => Self::NeedsMachineAuth,
            "Stopped" => Self::Stopped,
            "Starting" => Self::Starting,
            "Running" => Self::Running,
            _ => Self::Unknown,
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::NoState => "正在初始化",
            Self::InUseOtherUser => "正由其他用户使用",
            Self::NeedsLogin => "需要登录",
            Self::NeedsMachineAuth => "需要批准",
            Self::Stopped => "已停止",
            Self::Starting => "启动中",
            Self::Running => "运行中",
            Self::Unknown => "未知",
        }
    }

    pub fn grade(self) -> Option<Grade> {
        match self {
            Self::Running => Some(Grade::Good),
            Self::Starting => Some(Grade::Fair),
            Self::NeedsLogin | Self::NeedsMachineAuth => Some(Grade::Bad),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    pub tag: String,
    pub state: State,
    /// Where to log in or have this device approved; empty when not needed.
    pub auth_url: String,
    /// The tailnet's name.
    pub tailnet_name: String,
    /// This device.
    pub self_peer: Option<Peer>,
    /// Peers by their owner, in the core's order; owners without peers left out.
    pub users: Vec<User>,
    /// The exit node in use.
    pub exit_node: Option<Peer>,
    /// Logged in with an auth key, which cannot log out.
    pub key_auth: bool,
    /// This device may send files with Taildrop.
    pub can_share_files: bool,
    /// Files in the inbox, files being received, and files not yet seen.
    pub waiting_files: u32,
    pub receiving_files: u32,
    pub unread_files: u32,
}

impl Endpoint {
    fn from_proto(e: proto::TailscaleEndpointStatus) -> Self {
        Self {
            tag: e.endpoint_tag,
            state: State::parse(&e.backend_state),
            auth_url: e.auth_url,
            tailnet_name: e.network_name,
            self_peer: e.self_.map(Peer::from_proto),
            users: e
                .user_groups
                .into_iter()
                .filter(|g| !g.peers.is_empty())
                .map(|g| User {
                    id: g.user_id,
                    name: if g.display_name.is_empty() { g.login_name.clone() } else { g.display_name },
                    login: g.login_name,
                    peers: g.peers.into_iter().map(Peer::from_proto).collect(),
                })
                .collect(),
            exit_node: e.exit_node.map(Peer::from_proto),
            key_auth: e.key_auth,
            can_share_files: e.can_share_files,
            waiting_files: e.waiting_file_count.max(0) as u32,
            receiving_files: e.receiving_file_count.max(0) as u32,
            unread_files: e.unread_file_count.max(0) as u32,
        }
    }

    pub fn running(&self) -> bool {
        self.state == State::Running
    }

    pub fn peers(&self) -> impl Iterator<Item = &Peer> {
        self.users.iter().flat_map(|u| &u.peers)
    }

    /// A peer or this device.
    pub fn peer(&self, stable_id: &str) -> Option<&Peer> {
        self.self_peer.iter().chain(self.peers()).find(|p| p.stable_id == stable_id)
    }

    /// Peers that offer to be the exit node.
    pub fn exit_nodes(&self) -> impl Iterator<Item = &Peer> {
        self.peers().filter(|p| p.advertises_exit_node)
    }

    /// Taildrop can send files to `peer` now.
    pub fn can_send_to(&self, peer: &Peer) -> bool {
        self.can_share_files && peer.online && peer.can_receive_files
    }

    /// Taildrop is in use: it can send, or files are in the inbox or arriving.
    pub fn has_taildrop(&self) -> bool {
        self.can_share_files || self.waiting_files > 0 || self.receiving_files > 0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: i64,
    /// The display name, else the login name.
    pub name: String,
    pub login: String,
    pub peers: Vec<Peer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub stable_id: String,
    pub host_name: String,
    /// The MagicDNS name without its final dot; empty without MagicDNS.
    pub dns_name: String,
    pub os: String,
    /// Its Tailscale addresses, IPv4 first.
    pub tailscale_ips: Vec<String>,
    pub online: bool,
    /// The exit node in use.
    pub exit_node: bool,
    /// Offers to be an exit node.
    pub advertises_exit_node: bool,
    /// Unix ms; `None` when its key does not expire.
    pub key_expiry: Option<i64>,
    pub expired: bool,
    /// Runs Tailscale SSH.
    pub ssh: bool,
    /// Shared into this tailnet from another.
    pub shared: bool,
    /// Unix ms; `None` when unknown.
    pub last_seen: Option<i64>,
    pub can_receive_files: bool,
}

impl Peer {
    fn from_proto(p: proto::TailscalePeer) -> Self {
        let ms = |seconds: i64| (seconds > 0).then(|| seconds.saturating_mul(1000));
        Self {
            dns_name: p.dns_name.strip_suffix('.').unwrap_or(&p.dns_name).to_owned(),
            stable_id: p.stable_id,
            host_name: p.host_name,
            os: p.os,
            tailscale_ips: p.tailscale_i_ps,
            online: p.online,
            exit_node: p.exit_node,
            advertises_exit_node: p.exit_node_option,
            key_expiry: ms(p.key_expiry),
            expired: p.expired,
            ssh: !p.ssh_host_keys.is_empty(),
            shared: p.sharee_node,
            last_seen: ms(p.last_seen),
            can_receive_files: p.can_receive_files,
        }
    }

    /// The first label of the MagicDNS name, else the host name.
    pub fn name(&self) -> &str {
        match self.dns_name.split('.').next() {
            Some(label) if !label.is_empty() => label,
            _ => &self.host_name,
        }
    }

    pub fn ipv4(&self) -> Option<&str> {
        self.tailscale_ips.iter().find(|a| !a.contains(':')).map(String::as_str)
    }

    pub fn ipv6(&self) -> Option<&str> {
        self.tailscale_ips.iter().find(|a| a.contains(':')).map(String::as_str)
    }

    /// The address pings go to.
    pub fn address(&self) -> Option<&str> {
        self.tailscale_ips.first().map(String::as_str)
    }

    /// When its key expires, if that is within 30 days and has not happened.
    pub fn expires_soon(&self, now_ms: i64) -> Option<i64> {
        self.key_expiry.filter(|&at| !self.expired && at - now_ms < EXPIRY_NOTICE)
    }
}

pub(super) fn endpoints(update: proto::TailscaleStatusUpdate) -> Vec<Endpoint> {
    update.endpoints.into_iter().map(Endpoint::from_proto).collect()
}

/// The folder where Tailscale endpoint `tag` of `profile` keeps received files, when the profile
/// names it by absolute path. The core puts any other inside its working directory, and expands
/// `$` variables in its own environment. An endpoint without a tag is tagged by its index.
pub fn taildrop_folder(profile: &str, tag: &str) -> Option<std::path::PathBuf> {
    use serde_json::Value;
    let config = singbox_config::Config::parse(profile).ok()?;
    let (_, endpoint) = config.rest.get("endpoints")?.as_array()?.iter().enumerate().find(|(index, e)| {
        let own = e.get("tag").and_then(Value::as_str).filter(|t| !t.is_empty());
        e.get("type").and_then(Value::as_str) == Some("tailscale") && own.map_or_else(|| index.to_string() == tag, |own| own == tag)
    })?;
    let folder = endpoint.get("taildrop_directory")?.as_str()?;
    (!folder.contains('$') && std::path::Path::new(folder).is_absolute()).then(|| folder.into())
}

/// How a ping reached the peer.
#[derive(Debug, Clone, PartialEq)]
pub enum Path {
    /// Peer to peer, at the peer's `endpoint`.
    Direct { endpoint: String },
    /// Through a peer relay.
    PeerRelay { relay: String },
    /// Through a DERP server of `region`.
    Derp { region: String },
}

impl Path {
    pub fn text(&self) -> &'static str {
        match self {
            Self::Direct { .. } => "直接连接",
            Self::PeerRelay { .. } => "对等中继连接",
            Self::Derp { .. } => "DERP 中继连接",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub latency_ms: f64,
    pub path: Path,
}

/// A ping to a peer, once a second while running.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ping {
    pub running: bool,
    /// The last [`PING_HISTORY`] replies, oldest first.
    pub replies: VecDeque<Reply>,
    /// The last ping's failure; cleared by a reply.
    pub error: Option<Error>,
}

impl Ping {
    pub(super) fn started() -> Self {
        Self { running: true, ..Self::default() }
    }

    pub fn latest(&self) -> Option<&Reply> {
        self.replies.back()
    }

    pub(super) fn apply(&mut self, r: proto::TailscalePingResponse) {
        if !r.error.is_empty() {
            self.error = Some(Error::other(r.error));
            return;
        }
        self.error = None;
        let path = if r.is_direct {
            Path::Direct { endpoint: r.endpoint }
        } else if !r.peer_relay.is_empty() {
            Path::PeerRelay { relay: r.peer_relay }
        } else {
            Path::Derp { region: r.derp_region_code }
        };
        if self.replies.len() == PING_HISTORY {
            self.replies.pop_front();
        }
        self.replies.push_back(Reply { latency_ms: r.latency_ms, path });
    }
}

impl super::Ends for Ping {
    fn end(&mut self, error: Option<Error>) {
        self.running = false;
        if error.is_some() {
            self.error = error;
        }
    }
}

/// Endpoint's Taildrop inbox, while followed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inbox {
    /// The core has reported it.
    pub loaded: bool,
    /// Received files, newest first.
    pub files: Vec<InboxFile>,
    /// Files arriving, in the order they started.
    pub receiving: Vec<Incoming>,
    /// Why it cannot be followed.
    pub error: Option<Error>,
}

impl Inbox {
    pub(super) fn apply(&mut self, inbox: proto::TaildropInbox) {
        self.loaded = true;
        self.error = None;
        self.files = inbox
            .files
            .into_iter()
            .map(|f| InboxFile {
                name: f.name,
                size: f.size.max(0) as u64,
                sender: f.sender_name,
                modified_at: (f.modified_at > 0).then(|| f.modified_at.saturating_mul(1000)),
            })
            .collect();
        self.receiving = inbox
            .receiving
            .into_iter()
            .map(|f| Incoming {
                name: f.name,
                size: (f.size >= 0).then_some(f.size as u64),
                received: f.received_bytes.max(0) as u64,
                sender_id: f.sender_id,
                sender: f.sender_name,
            })
            .collect();
    }
}

impl super::Ends for Inbox {
    fn end(&mut self, error: Option<Error>) {
        if error.is_some() {
            self.error = error;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InboxFile {
    pub name: String,
    pub size: u64,
    /// Empty when unknown.
    pub sender: String,
    /// Unix ms.
    pub modified_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Incoming {
    pub name: String,
    /// `None` when the sender did not say.
    pub size: Option<u64>,
    pub received: u64,
    pub sender_id: String,
    /// Empty when unknown.
    pub sender: String,
}

/// Files sent to one peer in one go.
#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingTransfer {
    pub id: u64,
    pub endpoint: String,
    /// The peer's name.
    pub peer: String,
    pub files: Vec<OutgoingFileProgress>,
    /// Ended, sent or failed.
    pub finished: bool,
    pub error: Option<Error>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingFileProgress {
    pub name: String,
    pub size: u64,
    pub sent: u64,
    pub done: bool,
}

impl OutgoingTransfer {
    pub(super) fn apply(&mut self, progress: proto::TaildropSendProgress) {
        let Some(file) = usize::try_from(progress.file_index).ok().and_then(|i| self.files.get_mut(i)) else { return };
        if progress.file_completed {
            file.done = true;
            file.sent = file.size;
        } else {
            file.sent = (progress.sent_bytes.max(0) as u64).min(file.size);
        }
    }

    pub(super) fn end(&mut self, error: Option<Error>) {
        self.finished = true;
        if error.is_some() {
            self.error = error;
        }
    }
}

/// A received file copied out of the inbox.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Download {
    pub running: bool,
    pub received: u64,
    /// Known from the first chunk.
    pub size: Option<u64>,
    /// Every byte arrived and was written.
    pub done: bool,
    pub error: Option<Error>,
}

impl Download {
    pub(super) fn started() -> Self {
        Self { running: true, ..Self::default() }
    }

    /// The share received, once the size is known.
    pub fn fraction(&self) -> Option<f32> {
        self.size.filter(|&s| s > 0).map(|s| (self.received as f64 / s as f64).min(1.) as f32)
    }
}

impl super::Ends for Download {
    fn end(&mut self, error: Option<Error>) {
        self.running = false;
        if error.is_some() {
            self.error = error;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(name: &str) -> proto::TailscalePeer {
        proto::TailscalePeer {
            host_name: format!("{name}-host"),
            dns_name: format!("{name}.tail1234.ts.net."),
            stable_id: format!("id-{name}"),
            tailscale_i_ps: vec!["fd7a:115c:a1e0::1".into(), "100.64.0.1".into()],
            online: true,
            ..Default::default()
        }
    }

    #[test]
    fn endpoints_drop_empty_owners_and_name_them_by_display_then_login() {
        let update = proto::TailscaleStatusUpdate {
            endpoints: vec![proto::TailscaleEndpointStatus {
                endpoint_tag: "ts".into(),
                backend_state: "Running".into(),
                user_groups: vec![
                    proto::TailscaleUserGroup { user_id: 1, login_name: "a@example.com".into(), peers: vec![peer("a")], ..Default::default() },
                    proto::TailscaleUserGroup { user_id: 2, display_name: "Nobody".into(), ..Default::default() },
                    proto::TailscaleUserGroup {
                        user_id: 3,
                        login_name: "b@example.com".into(),
                        display_name: "B".into(),
                        peers: vec![peer("b")],
                        ..Default::default()
                    },
                ],
                waiting_file_count: -1,
                ..Default::default()
            }],
        };
        let endpoints = endpoints(update);
        let names: Vec<_> = endpoints[0].users.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, ["a@example.com", "B"]);
        assert!(endpoints[0].running());
        assert_eq!(endpoints[0].waiting_files, 0);
        assert_eq!(endpoints[0].peer("id-b").map(Peer::name), Some("b"));
    }

    #[test]
    fn peers_are_named_by_their_magic_dns_label_else_host_name() {
        let named = Peer::from_proto(peer("laptop"));
        assert_eq!(named.name(), "laptop");
        assert_eq!(named.dns_name, "laptop.tail1234.ts.net");
        assert_eq!(named.ipv4(), Some("100.64.0.1"));
        assert_eq!(named.ipv6(), Some("fd7a:115c:a1e0::1"));
        let bare = Peer::from_proto(proto::TailscalePeer { dns_name: String::new(), ..peer("x") });
        assert_eq!(bare.name(), "x-host");
    }

    #[test]
    fn keys_expiring_within_thirty_days_are_marked_until_expired() {
        let day = 86_400_000;
        let now = 1_000 * day;
        let at = |days: i64| Peer::from_proto(proto::TailscalePeer { key_expiry: (now + days * day) / 1000, ..peer("p") });
        assert_eq!(at(29).expires_soon(now), Some(now + 29 * day));
        assert_eq!(at(31).expires_soon(now), None);
        let expired = Peer { expired: true, ..at(-1) };
        assert_eq!(expired.expires_soon(now), None);
        let never = Peer::from_proto(peer("p"));
        assert_eq!(never.key_expiry, None);
        assert_eq!(never.expires_soon(now), None);
    }

    #[test]
    fn sending_needs_sharing_an_online_peer_and_its_consent() {
        let endpoint = Endpoint::from_proto(proto::TailscaleEndpointStatus { can_share_files: true, ..Default::default() });
        let receiver = Peer { can_receive_files: true, ..Peer::from_proto(peer("r")) };
        assert!(endpoint.can_send_to(&receiver));
        assert!(!endpoint.can_send_to(&Peer { online: false, ..receiver.clone() }));
        assert!(!endpoint.can_send_to(&Peer::from_proto(peer("n"))));
        let unshared = Endpoint { can_share_files: false, ..endpoint };
        assert!(!unshared.can_send_to(&receiver));
    }

    #[test]
    fn pings_keep_the_last_replies_and_tell_the_path() {
        let mut ping = Ping::started();
        for i in 0..(PING_HISTORY + 2) {
            ping.apply(proto::TailscalePingResponse { latency_ms: i as f64, is_direct: true, endpoint: "1.2.3.4:41641".into(), ..Default::default() });
        }
        assert_eq!(ping.replies.len(), PING_HISTORY);
        assert_eq!(ping.replies.front().map(|r| r.latency_ms), Some(2.));
        ping.apply(proto::TailscalePingResponse { error: "timeout".into(), ..Default::default() });
        assert_eq!(ping.error.as_ref().and_then(Error::detail), Some("timeout"));
        assert_eq!(ping.replies.len(), PING_HISTORY);
        ping.apply(proto::TailscalePingResponse { peer_relay: "relay:1".into(), derp_region_code: "sfo".into(), ..Default::default() });
        assert_eq!(ping.error, None);
        assert_eq!(ping.latest().map(|r| &r.path), Some(&Path::PeerRelay { relay: "relay:1".into() }));
        ping.apply(proto::TailscalePingResponse { derp_region_code: "sfo".into(), ..Default::default() });
        assert_eq!(ping.latest().map(|r| &r.path), Some(&Path::Derp { region: "sfo".into() }));
        super::super::Ends::end(&mut ping, None);
        assert!(!ping.running);
        assert_eq!(ping.error, None);
    }

    #[test]
    fn sends_follow_progress_and_report_each_failure_once() {
        let file = |name: &str, size| OutgoingFileProgress { name: name.into(), size, sent: 0, done: false };
        let mut send = OutgoingTransfer { id: 1, endpoint: "ts".into(), peer: "p".into(), files: vec![file("a", 10), file("b", 20)], finished: false, error: None };
        send.apply(proto::TaildropSendProgress { file_index: 1, sent_bytes: 50, file_completed: false });
        assert_eq!(send.files[1].sent, 20);
        send.apply(proto::TaildropSendProgress { file_index: 0, sent_bytes: 3, file_completed: true });
        assert!(send.files[0].done);
        assert_eq!(send.files[0].sent, 10);
        send.apply(proto::TaildropSendProgress { file_index: 7, sent_bytes: 3, file_completed: true });

        let before = Tailscale { outgoing_transfers: vec![send.clone()], ..Default::default() };
        send.end(Some(Error::other("peer went away")));
        let after = Tailscale { outgoing_transfers: vec![send], ..Default::default() };
        assert!(after.send_failed("ts"));
        assert!(!after.send_failed("other"));
        assert_eq!(after.new_failures(&before).count(), 1);
        assert_eq!(after.new_failures(&after).count(), 0);
    }

    #[test]
    fn inbox_keeps_sizes_and_times_it_knows() {
        let mut inbox = Inbox::default();
        inbox.apply(proto::TaildropInbox {
            endpoint_tag: "ts".into(),
            files: vec![proto::TaildropFile { name: "a.txt".into(), size: 5, sender_name: "p".into(), modified_at: 2 }],
            receiving: vec![proto::TaildropReceivingFile { name: "b".into(), size: -1, received_bytes: 9, sender_id: "s".into(), sender_name: String::new() }],
        });
        assert!(inbox.loaded);
        assert_eq!(inbox.files[0].modified_at, Some(2000));
        assert_eq!(inbox.receiving[0].size, None);
        assert_eq!(inbox.receiving[0].received, 9);
    }

    #[test]
    fn the_taildrop_folder_is_known_only_when_named_by_absolute_path() {
        let absolute = if cfg!(windows) { r"D:\Taildrop" } else { "/srv/Taildrop" };
        let profile = format!(
            "// comment\n{}",
            serde_json::json!({ "endpoints": [
                { "type": "wireguard", "tag": "ts", "taildrop_directory": "/elsewhere" },
                { "type": "tailscale", "tag": "ts", "taildrop_directory": absolute },
                { "type": "tailscale", "taildrop_directory": absolute },
                { "type": "tailscale", "tag": "relative", "taildrop_directory": "Taildrop" },
                { "type": "tailscale", "tag": "variable", "taildrop_directory": format!("{absolute}$USER") },
                { "type": "tailscale", "tag": "unset" },
            ]})
        );
        assert_eq!(taildrop_folder(&profile, "ts"), Some(absolute.into()));
        assert_eq!(taildrop_folder(&profile, "2"), Some(absolute.into()));
        for tag in ["relative", "variable", "unset", "missing"] {
            assert_eq!(taildrop_folder(&profile, tag), None, "{tag}");
        }
        assert_eq!(taildrop_folder("{", "ts"), None);
    }
}
