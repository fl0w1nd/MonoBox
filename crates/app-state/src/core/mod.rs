//! Runtime data from the running core, read straight from its API (`daemon.StartedService`):
//! traffic, outbound groups with URL test delays, the clash mode, connections and the log.
//! Follows helperd's status: every new core process (new generation, port and secret) gets a
//! fresh session, and the data is cleared while no core runs.
//!
//! The small, view-sized data is one [`Snapshot`]; connections and log lines have their own
//! channels, which views borrow rather than copy.

pub mod connections;
pub mod logs;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use core_client::proto;
use helper_api::proto::CoreState;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_stream::StreamExt;

use crate::helper::Connection;
pub use connections::Connections;
pub use logs::Logs;

const RETRY: Duration = Duration::from_secs(1);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Traffic samples; the core reports bytes per interval, so one second gives bytes per second.
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// Per-connection traffic is sampled at the same pace.
const CONNECTIONS_INTERVAL: Duration = Duration::from_secs(1);
/// Traffic samples kept for the graph: two minutes.
pub const HISTORY: usize = 120;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// `None` until the first sample arrives.
    pub traffic: Option<Traffic>,
    /// Recent samples, oldest first, at most [`HISTORY`].
    pub history: VecDeque<Rate>,
    pub groups: Vec<Group>,
    /// `None` when the profile defines fewer than two modes (no `clash_mode` rules).
    pub modes: Option<Modes>,
    /// Groups with a URL test request in flight.
    pub testing: BTreeSet<String>,
    /// When the core started, in Unix milliseconds.
    pub started_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    /// Bytes per second.
    pub up: u64,
    pub down: u64,
    pub up_total: u64,
    pub down_total: u64,
    pub connections: u32,
    pub memory: u64,
}

/// Bytes per second.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rate {
    pub up: u64,
    pub down: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub tag: String,
    pub kind: String,
    /// A selector; the others (urltest) pick on their own.
    pub selectable: bool,
    pub selected: String,
    pub expanded: bool,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub tag: String,
    pub kind: String,
    /// Last URL test in milliseconds; `None` when untested or failed.
    pub delay: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Modes {
    pub list: Vec<String>,
    pub current: String,
}

/// Where traffic sent to a group leaves: its selection, followed through the groups it selects
/// down to a real outbound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outlet {
    /// The groups passed through, starting with the one asked about.
    pub groups: Vec<String>,
    pub node: String,
    /// The node's outbound type (`direct`, `shadowsocks`…).
    pub kind: String,
    /// The node's delay as measured in the last group.
    pub delay: Option<u32>,
}

impl Snapshot {
    /// Where traffic sent to `group` leaves.
    pub fn outlet(&self, group: &str) -> Option<Outlet> {
        let first = self.groups.iter().find(|g| g.tag == group)?;
        let mut groups = vec![first.tag.clone()];
        let mut group = first;
        // Profiles can nest groups but not in cycles; the bound only guards a malformed push.
        for _ in 0..16 {
            let item = group.items.iter().find(|i| i.tag == group.selected);
            match self.groups.iter().find(|g| g.tag == group.selected) {
                Some(next) if !groups.contains(&next.tag) => {
                    groups.push(next.tag.clone());
                    group = next;
                }
                _ => {
                    return Some(Outlet {
                        groups,
                        node: group.selected.clone(),
                        kind: item.map(|i| i.kind.clone()).unwrap_or_default(),
                        delay: item.and_then(|i| i.delay),
                    });
                }
            }
        }
        None
    }
}

/// What the session knows beyond what the core pushes.
#[derive(Default)]
struct Local {
    /// Expansion the user chose. The core keeps it only when the profile enables cache_file;
    /// without one every push would collapse the groups again.
    expanded: BTreeMap<String, bool>,
}

struct Shared {
    snapshot: watch::Sender<Snapshot>,
    connections: watch::Sender<Connections>,
    logs: watch::Sender<Logs>,
    local: std::sync::Mutex<Local>,
}

impl Shared {
    fn set_groups(&self, groups: Vec<proto::Group>) {
        let local = self.local.lock().unwrap();
        let groups = groups
            .into_iter()
            .map(|g| Group {
                expanded: local.expanded.get(&g.tag).copied().unwrap_or(g.is_expand),
                tag: g.tag,
                kind: g.r#type,
                selectable: g.selectable,
                selected: g.selected,
                items: g
                    .items
                    .into_iter()
                    .map(|i| Item {
                        tag: i.tag,
                        kind: i.r#type,
                        delay: (i.url_test_delay > 0).then_some(i.url_test_delay as u32),
                    })
                    .collect(),
            })
            .collect();
        self.snapshot.send_modify(|s| s.groups = groups);
    }
}

pub struct Core {
    shared: Arc<Shared>,
    client: watch::Receiver<Option<core_client::Client>>,
    runtime: Handle,
}

impl Core {
    /// Follows `connection` (helperd's status) and talks to whichever core it reports running.
    pub fn spawn(runtime: &Handle, connection: watch::Receiver<Connection>) -> Self {
        let shared = Arc::new(Shared {
            snapshot: watch::channel(Snapshot::default()).0,
            connections: watch::channel(Connections::default()).0,
            logs: watch::channel(Logs::default()).0,
            local: Default::default(),
        });
        let (client_tx, client) = watch::channel(None);
        runtime.spawn(follow(connection, shared.clone(), client_tx));
        Self { shared, client, runtime: runtime.clone() }
    }

    pub fn snapshot(&self) -> watch::Receiver<Snapshot> {
        self.shared.snapshot.subscribe()
    }

    /// Borrow, don't clone: it can hold a thousand connections and changes every second.
    pub fn connections(&self) -> watch::Receiver<Connections> {
        self.shared.connections.subscribe()
    }

    /// Borrow, don't clone: up to [`logs::MAX_LINES`] lines.
    pub fn logs(&self) -> watch::Receiver<Logs> {
        self.shared.logs.subscribe()
    }

    pub fn close_connection(&self, id: String) -> impl Future<Output = Result<(), String>> + 'static {
        let call = self.call(move |mut c| async move { c.close_connection(proto::CloseConnectionRequest { id }).await });
        async move { call.await.map(drop) }
    }

    pub fn close_all_connections(&self) -> impl Future<Output = Result<(), String>> + 'static {
        let call = self.call(|mut c| async move { c.close_all_connections(()).await });
        async move { call.await.map(drop) }
    }

    /// Empties the core's log buffer too, so it stays empty after a reconnect.
    pub fn clear_logs(&self) -> impl Future<Output = Result<(), String>> + 'static {
        let call = self.call(|mut c| async move { c.clear_logs(()).await });
        async move { call.await.map(drop) }
    }

    pub fn select(&self, group: String, item: String) -> impl Future<Output = Result<(), String>> + 'static {
        let shared = self.shared.clone();
        let request = proto::SelectOutboundRequest { group_tag: group.clone(), outbound_tag: item.clone() };
        let call = self.call(move |mut c| async move { c.select_outbound(request).await });
        async move {
            call.await?;
            // The core pushes the change too; this only saves a frame of the old selection.
            shared.snapshot.send_modify(|s| {
                if let Some(g) = s.groups.iter_mut().find(|g| g.tag == group) {
                    g.selected = item;
                }
            });
            Ok(())
        }
    }

    /// Tests a group's members (or a single outbound). Returns once the core has started the
    /// test; delays arrive with the group updates.
    pub fn url_test(&self, tag: String) -> impl Future<Output = Result<(), String>> + 'static {
        let shared = self.shared.clone();
        shared.snapshot.send_modify(|s| {
            s.testing.insert(tag.clone());
        });
        let request = proto::UrlTestRequest { outbound_tag: tag.clone() };
        let call = self.call(move |mut c| async move { c.url_test(request).await });
        async move {
            let result = call.await;
            shared.snapshot.send_modify(|s| {
                s.testing.remove(&tag);
            });
            result.map(drop)
        }
    }

    pub fn set_expanded(&self, group: String, expanded: bool) -> impl Future<Output = Result<(), String>> + 'static {
        self.shared.local.lock().unwrap().expanded.insert(group.clone(), expanded);
        self.shared.snapshot.send_modify(|s| {
            if let Some(g) = s.groups.iter_mut().find(|g| g.tag == group) {
                g.expanded = expanded;
            }
        });
        let request = proto::SetGroupExpandRequest { group_tag: group, is_expand: expanded };
        let call = self.call(move |mut c| async move { c.set_group_expand(request).await });
        async move { call.await.map(drop) }
    }

    pub fn set_mode(&self, mode: String) -> impl Future<Output = Result<(), String>> + 'static {
        let request = proto::ClashMode { mode };
        let call = self.call(move |mut c| async move { c.set_clash_mode(request).await });
        async move { call.await.map(drop) }
    }

    fn call<T, F, Fut>(&self, call: F) -> impl Future<Output = Result<T, String>> + 'static
    where
        T: Send + 'static,
        F: FnOnce(core_client::Client) -> Fut + Send + 'static,
        Fut: Future<Output = Result<tonic::Response<T>, tonic::Status>> + Send,
    {
        let client = self.client.borrow().clone();
        let task = self.runtime.spawn(async move {
            let client = client.ok_or_else(|| "核心没有运行".to_owned())?;
            call(client).await.map(tonic::Response::into_inner).map_err(|status| status.message().to_owned())
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }
}

/// The API of the core helperd reports as started.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    generation: u64,
    port: u16,
    secret: String,
}

fn target(connection: &Connection) -> Option<Target> {
    let Connection::Connected { status, .. } = connection else { return None };
    let api = status.api.as_ref().filter(|_| status.state() == CoreState::Started)?;
    Some(Target { generation: status.generation, port: api.port as u16, secret: api.secret.clone() })
}

async fn follow(
    mut connection: watch::Receiver<Connection>,
    shared: Arc<Shared>,
    client: watch::Sender<Option<core_client::Client>>,
) {
    let client = Arc::new(client);
    let mut current: Option<Target> = None;
    let mut session: Option<JoinHandle<()>> = None;
    loop {
        let next = target(&connection.borrow_and_update());
        if next != current {
            if let Some(session) = session.take() {
                session.abort();
            }
            client.send_replace(None);
            shared.snapshot.send_replace(Snapshot::default());
            shared.connections.send_modify(Connections::clear);
            shared.logs.send_modify(Logs::clear);
            if let Some(target) = &next {
                session = Some(tokio::spawn(run_session(target.clone(), shared.clone(), client.clone())));
            }
            current = next;
        }
        if connection.changed().await.is_err() {
            if let Some(session) = session {
                session.abort();
            }
            return;
        }
    }
}

/// Connects and keeps the three subscriptions alive until aborted (the core went away).
async fn run_session(target: Target, shared: Arc<Shared>, client_tx: Arc<watch::Sender<Option<core_client::Client>>>) {
    let client = loop {
        match core_client::connect(target.port, &target.secret, CONNECT_TIMEOUT).await {
            Ok(client) => break client,
            Err(error) => {
                tracing::warn!(%error, port = target.port, "core API");
                tokio::time::sleep(RETRY).await;
            }
        }
    };
    tracing::info!(generation = target.generation, port = target.port, "connected to core API");
    client_tx.send_replace(Some(client.clone()));
    tokio::join!(
        started_at(client.clone(), &shared),
        resubscribe("status", || traffic(client.clone(), &shared)),
        resubscribe("groups", || groups(client.clone(), &shared)),
        resubscribe("clash mode", || modes(client.clone(), &shared)),
        resubscribe("connections", || connections(client.clone(), &shared)),
        resubscribe("log", || log(client.clone(), &shared)),
    );
}

/// Runs a subscription again whenever it ends with an error, until it ends cleanly or the core
/// says it does not offer it.
async fn resubscribe<F, Fut>(name: &str, subscribe: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<(), tonic::Status>>,
{
    while let Err(status) = subscribe().await {
        if status.code() == tonic::Code::Unimplemented {
            tracing::info!(message = status.message(), "{name} not available");
            return;
        }
        tracing::warn!(code = ?status.code(), message = status.message(), "{name} subscription");
        tokio::time::sleep(RETRY).await;
    }
}

async fn started_at(mut client: core_client::Client, shared: &Shared) {
    match client.get_started_at(()).await {
        // Zero time (not started) comes out far below zero.
        Ok(at) => {
            let at = at.into_inner().started_at;
            shared.snapshot.send_modify(|s| s.started_at = (at > 0).then_some(at));
        }
        Err(status) => tracing::warn!(code = ?status.code(), message = status.message(), "started at"),
    }
}

async fn traffic(mut client: core_client::Client, shared: &Shared) -> Result<(), tonic::Status> {
    let request = proto::SubscribeStatusRequest { interval: STATUS_INTERVAL.as_nanos() as i64 };
    let mut stream = client.subscribe_status(request).await?.into_inner();
    while let Some(status) = stream.next().await {
        let status = status?;
        let traffic = Traffic {
            up: status.uplink.max(0) as u64,
            down: status.downlink.max(0) as u64,
            up_total: status.uplink_total.max(0) as u64,
            down_total: status.downlink_total.max(0) as u64,
            connections: status.connections_in.max(0) as u32,
            memory: status.memory,
        };
        shared.snapshot.send_modify(|s| {
            s.traffic = Some(traffic);
            if s.history.len() == HISTORY {
                s.history.pop_front();
            }
            s.history.push_back(Rate { up: traffic.up, down: traffic.down });
        });
    }
    Ok(())
}

async fn groups(mut client: core_client::Client, shared: &Shared) -> Result<(), tonic::Status> {
    let mut stream = client.subscribe_groups(()).await?.into_inner();
    while let Some(groups) = stream.next().await {
        shared.set_groups(groups?.group);
    }
    Ok(())
}

async fn modes(mut client: core_client::Client, shared: &Shared) -> Result<(), tonic::Status> {
    let status = match client.get_clash_mode_status(()).await {
        Ok(status) => status.into_inner(),
        Err(status) if status.code() == tonic::Code::NotFound => return Ok(()),
        Err(status) => return Err(status),
    };
    if status.mode_list.len() < 2 {
        return Ok(());
    }
    let list = status.mode_list;
    shared.snapshot.send_modify(|s| s.modes = Some(Modes { list: list.clone(), current: status.current_mode }));
    let mut stream = client.subscribe_clash_mode(()).await?.into_inner();
    while let Some(mode) = stream.next().await {
        let mode = mode?.mode;
        // An empty mode is sent while the core is not started.
        if !mode.is_empty() {
            shared.snapshot.send_modify(|s| s.modes = Some(Modes { list: list.clone(), current: mode }));
        }
    }
    Ok(())
}

async fn connections(mut client: core_client::Client, shared: &Shared) -> Result<(), tonic::Status> {
    let request = proto::SubscribeConnectionsRequest { interval: CONNECTIONS_INTERVAL.as_nanos() as i64 };
    let mut stream = client.subscribe_connections(request).await?.into_inner();
    while let Some(events) = stream.next().await {
        let events = events?;
        shared.connections.send_modify(|c| c.apply(events));
    }
    Ok(())
}

async fn log(mut client: core_client::Client, shared: &Shared) -> Result<(), tonic::Status> {
    let mut stream = client.subscribe_log(()).await?.into_inner();
    while let Some(log) = stream.next().await {
        let log = log?;
        shared.logs.send_modify(|l| l.apply(log));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(tag: &str, selectable: bool, selected: &str, items: &[(&str, &str, Option<u32>)]) -> Group {
        Group {
            tag: tag.into(),
            kind: if selectable { "selector" } else { "urltest" }.into(),
            selectable,
            selected: selected.into(),
            expanded: false,
            items: items.iter().map(|(t, k, d)| Item { tag: (*t).into(), kind: (*k).into(), delay: *d }).collect(),
        }
    }

    #[test]
    fn outlet_follows_nested_groups() {
        let mut s = Snapshot {
            groups: vec![
                group("auto", false, "a", &[("a", "direct", Some(92)), ("b", "direct", Some(90))]),
                group("proxy", true, "auto", &[("auto", "urltest", Some(92)), ("c", "socks", None)]),
            ],
            ..Default::default()
        };
        let outlet = s.outlet("proxy").unwrap();
        assert_eq!(outlet.groups, ["proxy", "auto"]);
        assert_eq!((outlet.node.as_str(), outlet.kind.as_str(), outlet.delay), ("a", "direct", Some(92)));

        s.groups[1].selected = "c".into();
        let outlet = s.outlet("proxy").unwrap();
        assert_eq!((outlet.groups.len(), outlet.node.as_str(), outlet.delay), (1, "c", None));

        // A cycle stops where it would repeat.
        s.groups[1].selected = "auto".into();
        s.groups[0].selected = "proxy".into();
        assert_eq!(s.outlet("proxy").unwrap().node, "proxy");

        assert_eq!(Snapshot::default().outlet("proxy"), None);
    }
}
