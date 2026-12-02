//! Runtime data from the running core through StartedService and ExtendedService: traffic,
//! outbound groups, providers and nodes with URL test delays, the clash mode, connections, log
//! and Tailscale endpoints. Follows helperd's status: every new core process (new invocation ID,
//! port and secret) gets a fresh session, and what the last process showed is cleared whenever
//! another takes its place or none runs.
//!
//! The small, view-sized data that changes with the core's state is one [`Snapshot`]; traffic
//! samples, connections, log lines and Tailscale have their own channels, which views borrow
//! rather than copy. Each names the [`SessionId`] its data is from, and every command and stream
//! names the session whose data it acts on: it runs only while that session is the connected
//! one, and ends as [`ErrorKind::Superseded`] otherwise.
//! Tests, pings and Taildrop transfers run while their [`Live`] is held.

pub mod connections;
mod delays;
pub mod groups;
pub mod logs;
mod providers;
pub mod tailscale;
pub mod tools;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use core_client::proto;
use helper_api::proto::CoreState;
use tokio::runtime::Handle;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio_stream::StreamExt;

use crate::helper::Connection;
use crate::{Error, ErrorKind};
pub use connections::Connections;
use delays::Delays;
pub use logs::Logs;
pub use providers::Provider;
pub use tailscale::Tailscale;

type Clients = (core_client::Client, core_client::ExtendedClient);

/// One connection to one core process, numbered by this program; never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId(u64);

struct Session {
    id: SessionId,
    clients: Clients,
    /// Never sent; dropped with the session, which ends every [`Ended`] taken from it.
    end: watch::Sender<()>,
}

/// Resolves once the session it was taken from is no longer the connected one.
struct Ended(watch::Receiver<()>);

impl Ended {
    /// Runs `task` until it finishes or the session ends, which gives [`ErrorKind::Superseded`].
    async fn guard<T>(mut self, task: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
        tokio::select! {
            biased;
            _ = self.0.changed() => Err(ErrorKind::Superseded.into()),
            result = task => result,
        }
    }
}

const RETRY: Duration = Duration::from_secs(1);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Traffic samples; the core reports bytes per interval, so one second gives bytes per second.
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// Per-connection traffic is sampled at the same pace.
const CONNECTIONS_INTERVAL: Duration = Duration::from_secs(1);
/// Traffic samples kept for the graph: two minutes.
pub const HISTORY: usize = 120;
/// Taildrop's file data per message: one HTTP/2 frame with the gRPC prefix, as the core reads it.
const TAILDROP_CHUNK: usize = 16 * 1024 - 64;
/// The ExtendedService capability that offers force relay.
const FORCE_RELAY: &str = "tailscale_force_relay";

/// How a measured state reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grade {
    Good,
    Fair,
    Bad,
}

impl Grade {
    /// A URL test delay in milliseconds: under 800 good, under 1500 fair, otherwise bad.
    pub fn of_delay(delay: u32) -> Self {
        match delay {
            0..800 => Self::Good,
            800..1500 => Self::Fair,
            _ => Self::Bad,
        }
    }
}

/// The state of a stream from the core, told how the stream ended.
pub trait Ends {
    /// `error` says why, when it failed.
    fn end(&mut self, error: Option<Error>);
}

/// What a stream from the core has shown. The stream runs while this is held.
pub struct Live<T> {
    state: watch::Sender<T>,
    task: AbortHandle,
}

impl<T: Ends> Live<T> {
    pub fn get(&self) -> watch::Ref<'_, T> {
        self.state.borrow()
    }

    pub fn subscribe(&self) -> watch::Receiver<T> {
        self.state.subscribe()
    }

    /// Ends the stream; what it showed stays.
    pub fn stop(&self) {
        self.task.abort();
        self.state.send_modify(|s| s.end(None));
    }
}

impl<T> Drop for Live<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// The session the data is from; `None` while none is connected.
    pub session: Option<SessionId>,
    /// The session's first traffic sample has arrived ([`Metrics`]).
    pub sampled: bool,
    pub groups: Vec<Group>,
    /// The profile's outbound providers, in the core's order.
    pub providers: Vec<Provider>,
    /// Every outbound and endpoint the core runs, with URL test delays.
    pub outbounds: Vec<Item>,
    /// `None` when the profile defines fewer than two modes (no `clash_mode` rules).
    pub modes: Option<Modes>,
    /// Groups and node lists with URL test requests in flight, with the request each waits for.
    pub testing: BTreeMap<String, u64>,
    /// When the core started, in Unix milliseconds.
    pub started_at: Option<i64>,
}

impl Snapshot {
    /// Profile-defined nodes, excluding built-ins, groups and provider members, in core order.
    pub fn static_nodes(&self) -> Vec<&Item> {
        let excluded: BTreeSet<&str> = self.groups.iter().map(|g| g.tag.as_str())
            .chain(self.providers.iter().flat_map(|p| p.items.iter().map(|i| i.tag.as_str())))
            .collect();
        self.outbounds.iter().filter(|i| {
            !groups::builtin_kind(&i.kind) && !excluded.contains(i.tag.as_str())
        }).collect()
    }

    /// Whether group `tag` is being tested, on its own or with every group.
    pub fn is_group_testing(&self, tag: &str) -> bool {
        self.testing.contains_key(tag) || self.testing.contains_key(groups::ALL_GROUPS_TEST)
    }
}

/// The core's traffic samples, one a second.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Metrics {
    /// The session the samples are from; `None` while none is connected.
    pub session: Option<SessionId>,
    /// The latest sample; `None` until the first arrives.
    pub traffic: Option<Traffic>,
    /// Recent samples, oldest first, at most [`HISTORY`].
    pub history: VecDeque<Rate>,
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
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub tag: String,
    pub kind: String,
    /// Last URL test in milliseconds; `None` when untested or failed.
    pub delay: Option<u32>,
}

impl Item {
    fn from_proto(item: proto::GroupItem, delays: &mut Delays) -> Self {
        Self {
            delay: delays.observe(&item.tag, item.url_test_delay, item.url_test_time),
            tag: item.tag,
            kind: item.r#type,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Modes {
    pub list: Vec<String>,
    pub current: String,
}

/// What the session knows beyond what the core pushes.
#[derive(Default)]
struct Local {
    /// For this core process only.
    delays: Delays,
    /// Taildrop sends still running, by id.
    outgoing_transfer_tasks: HashMap<u64, AbortHandle>,
    last_send: u64,
    last_test: u64,
    /// The connected session.
    session: Option<Session>,
}

impl Local {
    /// The clients of `session` while it is the connected one, and its end.
    fn clients(&self, session: Option<SessionId>) -> Result<(Clients, Ended), Error> {
        match (&self.session, session) {
            (Some(current), Some(id)) if current.id == id => Ok((current.clients.clone(), Ended(current.end.subscribe()))),
            (None, None) => Err(not_running()),
            _ => Err(ErrorKind::Superseded.into()),
        }
    }
}

struct Shared {
    snapshot: watch::Sender<Snapshot>,
    metrics: watch::Sender<Metrics>,
    connections: watch::Sender<Connections>,
    logs: watch::Sender<Logs>,
    tailscale: watch::Sender<Tailscale>,
    local: std::sync::Mutex<Local>,
}

impl Shared {
    /// Sets the snapshot's `field` to `value`; a value equal to the one there is not published.
    fn set<T: PartialEq>(&self, field: impl FnOnce(&mut Snapshot) -> &mut T, value: T) {
        self.snapshot.send_if_modified(|s| {
            let field = field(s);
            if *field == value {
                return false;
            }
            *field = value;
            true
        });
    }

    fn set_groups(&self, groups: Vec<proto::Group>) {
        let mut local = self.local.lock().unwrap();
        let local = &mut *local;
        let groups = groups
            .into_iter()
            .map(|g| Group {
                tag: g.tag,
                kind: g.r#type,
                selectable: g.selectable,
                selected: g.selected,
                items: g.items.into_iter().map(|i| Item::from_proto(i, &mut local.delays)).collect(),
            })
            .collect();
        self.set(|s| &mut s.groups, groups);
    }

    fn set_outbounds(&self, outbounds: Vec<proto::GroupItem>) {
        let mut local = self.local.lock().unwrap();
        let outbounds = outbounds.into_iter().map(|i| Item::from_proto(i, &mut local.delays)).collect();
        self.set(|s| &mut s.outbounds, outbounds);
    }

    fn set_providers(&self, providers: Vec<proto::OutboundProviderStatus>) {
        let mut local = self.local.lock().unwrap();
        let providers = providers.into_iter().map(|p| Provider::from_proto(p, &mut local.delays)).collect();
        self.set(|s| &mut s.providers, providers);
    }

    fn update_send(&self, id: u64, update: impl FnOnce(&mut tailscale::OutgoingTransfer)) {
        self.tailscale.send_if_modified(|t| match t.outgoing_transfers.iter_mut().find(|s| s.id == id) {
            Some(send) => {
                update(send);
                true
            }
            None => false,
        });
    }

    fn clients(&self, session: Option<SessionId>) -> Result<(Clients, Ended), Error> {
        self.local.lock().unwrap().clients(session)
    }

    /// Ends the connected session, forgets everything its core process showed and stops what ran
    /// with it.
    fn reset(&self) {
        let mut local = self.local.lock().unwrap();
        local.session = None;
        for (_, send) in local.outgoing_transfer_tasks.drain() {
            send.abort();
        }
        local.delays = Delays::default();
        self.snapshot.send_replace(Snapshot::default());
        self.metrics.send_replace(Metrics::default());
        self.connections.send_modify(Connections::reset);
        self.logs.send_modify(Logs::reset);
        self.tailscale.send_replace(Tailscale::default());
    }

    /// Makes `session` the connected one; the data that follows is its.
    fn connected(&self, session: Session) {
        let mut local = self.local.lock().unwrap();
        let id = session.id;
        local.session = Some(session);
        self.snapshot.send_modify(|s| s.session = Some(id));
        self.metrics.send_modify(|m| m.session = Some(id));
        self.connections.send_modify(|c| c.session = Some(id));
        self.logs.send_modify(|l| l.session = Some(id));
    }

    /// Starts a URL test of `key` on `session`: forgets the delays of the tags `plan` picks from
    /// what the session shows and marks `key` testing. Returns the clients, the request that ends
    /// the mark, and the rest of the plan.
    fn start_test<R>(
        &self,
        session: Option<SessionId>,
        key: &str,
        plan: impl FnOnce(&Snapshot) -> (BTreeSet<String>, R),
    ) -> Result<((Clients, Ended), u64, R), Error> {
        let mut local = self.local.lock().unwrap();
        let clients = local.clients(session)?;
        let (tags, rest) = plan(&self.snapshot.borrow());
        Ok((clients, self.retest(&mut local, key, &tags), rest))
    }

    /// Marks `key` testing and forgets the delays of `tags`; returns the request that ends it.
    fn retest(&self, local: &mut Local, key: &str, tags: &BTreeSet<String>) -> u64 {
        let now = crate::format::now_ms() / 1000;
        local.delays.retest(tags.iter().cloned(), now);
        local.last_test += 1;
        let request = local.last_test;
        self.snapshot.send_modify(|s| {
            s.testing.insert(key.to_owned(), request);
            for item in s.groups.iter_mut().flat_map(|g| g.items.iter_mut())
                .chain(s.providers.iter_mut().flat_map(|p| p.items.iter_mut()))
                .chain(s.outbounds.iter_mut())
                .filter(|i| tags.contains(&i.tag))
            {
                item.delay = None;
            }
        });
        request
    }

    /// Ends `key`'s testing mark if `request` is the test it waits for.
    fn tested(&self, key: &str, request: u64) {
        self.snapshot.send_if_modified(|s| s.testing.get(key) == Some(&request) && s.testing.remove(key).is_some());
    }
}

pub struct Core {
    shared: Arc<Shared>,
    runtime: Handle,
}

impl Core {
    /// Follows `connection` (helperd's status) and talks to whichever core it reports running.
    pub fn spawn(runtime: &Handle, connection: watch::Receiver<Connection>) -> Self {
        let shared = Arc::new(Shared {
            snapshot: watch::channel(Snapshot::default()).0,
            metrics: watch::channel(Metrics::default()).0,
            connections: watch::channel(Connections::default()).0,
            logs: watch::channel(Logs::default()).0,
            tailscale: watch::channel(Tailscale::default()).0,
            local: Default::default(),
        });
        runtime.spawn(follow(connection, shared.clone()));
        Self { shared, runtime: runtime.clone() }
    }

    pub fn snapshot(&self) -> watch::Receiver<Snapshot> {
        self.shared.snapshot.subscribe()
    }

    /// Changes every second while a core runs.
    pub fn metrics(&self) -> watch::Receiver<Metrics> {
        self.shared.metrics.subscribe()
    }

    /// Borrow, don't clone: it can hold a thousand connections and changes every second.
    pub fn connections(&self) -> watch::Receiver<Connections> {
        self.shared.connections.subscribe()
    }

    /// Borrow, don't clone: up to [`logs::MAX_LINES`] lines.
    pub fn logs(&self) -> watch::Receiver<Logs> {
        self.shared.logs.subscribe()
    }

    pub fn tailscale(&self) -> watch::Receiver<Tailscale> {
        self.shared.tailscale.subscribe()
    }

    pub fn close_connection(&self, session: Option<SessionId>, id: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let call = self.call(session, move |mut c| async move { c.close_connection(proto::CloseConnectionRequest { id }).await });
        async move { call.await.map(drop) }
    }

    pub fn close_all_connections(&self, session: Option<SessionId>) -> impl Future<Output = Result<(), Error>> + 'static {
        let call = self.call(session, |mut c| async move { c.close_all_connections(()).await });
        async move { call.await.map(drop) }
    }

    /// Empties the core's log buffer, then the lines here if they are still `session`'s. The log
    /// stream's reset clears them too; the core drops it when the stream falls behind.
    pub fn clear_logs(&self, session: Option<SessionId>) -> impl Future<Output = Result<(), Error>> + 'static {
        let call = self.call(session, |mut c| async move { c.clear_logs(()).await });
        let shared = self.shared.clone();
        async move {
            call.await?;
            shared.logs.send_if_modified(|l| l.session == session && l.clear());
            Ok(())
        }
    }

    pub fn select(&self, session: Option<SessionId>, group: String, item: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let request = proto::SelectOutboundRequest { group_tag: group, outbound_tag: item };
        let call = self.call(session, move |mut c| async move { c.select_outbound(request).await });
        async move { call.await.map(drop) }
    }

    /// Tests a group's members (or a single outbound). Returns once the core has started the
    /// test; delays arrive with the group updates.
    pub fn url_test(&self, session: Option<SessionId>, tag: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let started = self.shared.start_test(session, &tag, |s| {
            // A group's test covers its members, and the group's own delay is its pick's.
            let mut tested = BTreeSet::from([tag.clone()]);
            if let Some(group) = s.groups.iter().find(|g| g.tag == tag) {
                tested.extend(group.items.iter().map(|i| i.tag.clone()));
            }
            (tested, ())
        });
        let request = proto::UrlTestRequest { outbound_tag: tag.clone() };
        self.test(started, tag, move |(mut c, _), ()| async move { c.url_test(request).await })
    }

    pub fn update_provider(&self, session: Option<SessionId>, tag: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let call = self.call_extended(session, move |mut c| async move { c.update_outbound_provider(proto::OutboundProviderRequest { tag }).await });
        async move { call.await.map(drop) }
    }

    /// Tests each node; streams supply the delays.
    pub fn test_nodes(&self, session: Option<SessionId>, key: String, tags: Vec<String>) -> impl Future<Output = Result<(), Error>> + 'static {
        let started = self.shared.start_test(session, &key, |_| (tags.iter().cloned().collect(), tags));
        self.test(started, key, |(client, _), tags| url_test_each(client, tags))
    }

    /// Tests every outbound group and its members without testing shared nodes twice.
    pub fn url_test_all(&self, session: Option<SessionId>) -> impl Future<Output = Result<(), Error>> + 'static {
        let started = self.shared.start_test(session, groups::ALL_GROUPS_TEST, |s| {
            let (urltests, leaves, retested) = groups::plan_test_all(&s.groups);
            (retested, urltests.into_iter().chain(leaves).collect::<Vec<_>>())
        });
        self.test(started, groups::ALL_GROUPS_TEST.to_owned(), |(client, _), tags| url_test_each(client, tags))
    }

    /// Runs a URL test [`Shared::start_test`] started, then ends its mark.
    fn test<R, F, Fut>(&self, started: Result<((Clients, Ended), u64, R), Error>, key: String, run: F) -> impl Future<Output = Result<(), Error>> + 'static
    where
        R: Send + 'static,
        F: FnOnce(Clients, R) -> Fut + Send + 'static,
        Fut: Future<Output = Result<tonic::Response<()>, tonic::Status>> + Send,
    {
        let shared = self.shared.clone();
        let task = self.runtime.spawn(async move {
            let ((clients, ended), request, rest) = started?;
            let result = ended.guard(async { run(clients, rest).await.map(drop).map_err(Error::core) }).await;
            shared.tested(&key, request);
            result
        });
        async move { task.await? }
    }

    pub fn set_mode(&self, session: Option<SessionId>, mode: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let request = proto::ClashMode { mode };
        let call = self.call(session, move |mut c| async move { c.set_clash_mode(request).await });
        async move { call.await.map(drop) }
    }

    fn call<T, F, Fut>(&self, session: Option<SessionId>, call: F) -> impl Future<Output = Result<T, Error>> + 'static
    where
        T: Send + 'static,
        F: FnOnce(core_client::Client) -> Fut + Send + 'static,
        Fut: Future<Output = Result<tonic::Response<T>, tonic::Status>> + Send,
    {
        self.call_with(session, |(client, _)| call(client))
    }

    fn call_extended<T, F, Fut>(&self, session: Option<SessionId>, call: F) -> impl Future<Output = Result<T, Error>> + 'static
    where
        T: Send + 'static,
        F: FnOnce(core_client::ExtendedClient) -> Fut + Send + 'static,
        Fut: Future<Output = Result<tonic::Response<T>, tonic::Status>> + Send,
    {
        self.call_with(session, |(_, client)| call(client))
    }

    fn call_with<T, F, Fut>(&self, session: Option<SessionId>, call: F) -> impl Future<Output = Result<T, Error>> + 'static
    where
        T: Send + 'static,
        F: FnOnce(Clients) -> Fut + Send + 'static,
        Fut: Future<Output = Result<tonic::Response<T>, tonic::Status>> + Send,
    {
        let clients = self.shared.clients(session);
        let task = self.runtime.spawn(async move {
            let (clients, ended) = clients?;
            ended.guard(async { call(clients).await.map(tonic::Response::into_inner).map_err(Error::core) }).await
        });
        async move { task.await? }
    }

    /// Runs `run` on `session` while the returned [`Live`] is held, which shows how it ended; a
    /// stream that did not start because the session is gone ends without an error.
    fn live<T, F, Fut>(&self, session: Option<SessionId>, initial: T, run: F) -> Live<T>
    where
        T: Ends + Send + Sync + 'static,
        F: FnOnce(Clients, watch::Sender<T>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), Error>> + Send,
    {
        let clients = self.shared.clients(session);
        let (state, _) = watch::channel(initial);
        let sender = state.clone();
        let task = self.runtime.spawn(async move {
            let result = match clients {
                Ok((clients, ended)) => ended.guard(run(clients, sender.clone())).await,
                Err(error) => Err(error),
            };
            sender.send_modify(|s| s.end(result.err().filter(|e| e.kind() != &ErrorKind::Superseded)));
        });
        Live { state, task: task.abort_handle() }
    }
}

/// Tests each of `tags` with at most eight requests in flight; the first error, after all ran.
async fn url_test_each(client: core_client::Client, tags: impl IntoIterator<Item = String>) -> Result<tonic::Response<()>, tonic::Status> {
    let mut tags = tags.into_iter();
    let mut tasks = tokio::task::JoinSet::new();
    let mut error = None;
    loop {
        while tasks.len() < 8 {
            let Some(tag) = tags.next() else { break };
            let mut client = client.clone();
            tasks.spawn(async move { client.url_test(proto::UrlTestRequest { outbound_tag: tag }).await });
        }
        let Some(result) = tasks.join_next().await else { break };
        if let Err(status) = result.map_err(|e| tonic::Status::internal(e.to_string())).and_then(|r| r) {
            error.get_or_insert(status);
        }
    }
    match error {
        Some(error) => Err(error),
        None => Ok(tonic::Response::new(())),
    }
}

fn not_running() -> Error {
    ErrorKind::CoreNotRunning.into()
}

/// Network tests through the core.
impl Core {
    /// `outbound`: empty for the core's default outbound.
    pub fn network_quality(&self, session: Option<SessionId>, config_url: String, outbound: String, max_runtime: u32, serial: bool, http3: bool) -> Live<tools::NetworkQuality> {
        let request = proto::NetworkQualityTestRequest { config_url, outbound_tag: outbound, serial, max_runtime_seconds: max_runtime as i32, http3 };
        self.live(session, tools::NetworkQuality::started(), move |(mut client, _), state| async move {
            let mut stream = client.start_network_quality_test(request).await.map_err(Error::core)?.into_inner();
            while let Some(progress) = stream.next().await {
                let progress = progress.map_err(Error::core)?;
                state.send_modify(|s| s.apply(progress));
            }
            Ok(())
        })
    }

    /// `outbound`: empty for the core's default outbound.
    pub fn stun(&self, session: Option<SessionId>, server: String, outbound: String) -> Live<tools::Stun> {
        let request = proto::StunTestRequest { server, outbound_tag: outbound };
        self.live(session, tools::Stun::started(), move |(mut client, _), state| async move {
            let mut stream = client.start_stun_test(request).await.map_err(Error::core)?.into_inner();
            while let Some(progress) = stream.next().await {
                let progress = progress.map_err(Error::core)?;
                state.send_modify(|s| s.apply(progress));
            }
            Ok(())
        })
    }
}

/// Tailscale endpoints and Taildrop.
impl Core {
    /// `stable_id`: empty for none.
    pub fn set_exit_node(&self, session: Option<SessionId>, endpoint: String, stable_id: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let request = proto::SetTailscaleExitNodeRequest { endpoint_tag: endpoint, stable_id };
        let call = self.call(session, move |mut c| async move { c.set_tailscale_exit_node(request).await });
        async move { call.await.map(drop) }
    }

    pub fn tailscale_logout(&self, session: Option<SessionId>, endpoint: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let request = proto::TailscaleLogoutRequest { endpoint_tag: endpoint };
        let call = self.call(session, move |mut c| async move { c.tailscale_logout(request).await });
        async move { call.await.map(drop) }
    }

    pub fn set_force_relay(&self, session: Option<SessionId>, enabled: bool) -> impl Future<Output = Result<(), Error>> + 'static {
        let request = proto::SetTailscaleForceRelayRequest { enabled };
        let call = self.call_extended(session, move |mut c| async move { c.set_tailscale_force_relay(request).await });
        async move { call.await.map(drop) }
    }

    /// Pings `address` through endpoint `endpoint` once a second.
    pub fn ping(&self, session: Option<SessionId>, endpoint: String, address: String) -> Live<tailscale::Ping> {
        let request = proto::TailscalePingRequest { endpoint_tag: endpoint, peer_ip: address };
        self.live(session, tailscale::Ping::started(), move |(mut client, _), state| async move {
            let mut stream = client.start_tailscale_ping(request).await.map_err(Error::core)?.into_inner();
            while let Some(reply) = stream.next().await {
                let reply = reply.map_err(Error::core)?;
                state.send_modify(|s| s.apply(reply));
            }
            Ok(())
        })
    }

    pub fn taildrop_inbox(&self, session: Option<SessionId>, endpoint: String) -> Live<tailscale::Inbox> {
        let request = proto::SubscribeTaildropInboxRequest { endpoint_tag: endpoint };
        self.live(session, tailscale::Inbox::default(), move |(mut client, _), state| async move {
            let mut stream = client.subscribe_taildrop_inbox(request).await.map_err(Error::core)?.into_inner();
            while let Some(inbox) = stream.next().await {
                let inbox = inbox.map_err(Error::core)?;
                state.send_modify(|s| s.apply(inbox));
            }
            Ok(())
        })
    }

    /// The received files have been seen.
    pub fn mark_taildrop_read(&self, session: Option<SessionId>, endpoint: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let request = proto::MarkTaildropInboxReadRequest { endpoint_tag: endpoint };
        let call = self.call(session, move |mut c| async move { c.mark_taildrop_inbox_read(request).await });
        async move { call.await.map(drop) }
    }

    pub fn delete_taildrop_file(&self, session: Option<SessionId>, endpoint: String, name: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let request = proto::DeleteTaildropFileRequest { endpoint_tag: endpoint, name };
        let call = self.call(session, move |mut c| async move { c.delete_taildrop_file(request).await });
        async move { call.await.map(drop) }
    }

    pub fn cancel_taildrop_receiving(&self, session: Option<SessionId>, endpoint: String, sender_id: String, name: String) -> impl Future<Output = Result<(), Error>> + 'static {
        let request = proto::CancelTaildropReceivingRequest { endpoint_tag: endpoint, sender_id, name };
        let call = self.call(session, move |mut c| async move { c.cancel_taildrop_receiving(request).await });
        async move { call.await.map(drop) }
    }

    /// Copies received file `name` to `path`, through a new file beside it that takes its place
    /// once complete and is removed otherwise, also when the download is dropped.
    pub fn download_taildrop_file(&self, session: Option<SessionId>, endpoint: String, name: String, path: PathBuf) -> Live<tailscale::Download> {
        let request = proto::DownloadTaildropFileRequest { endpoint_tag: endpoint, name };
        self.live(session, tailscale::Download::started(), move |(mut client, _), state| async move {
            download(&mut client, request, &path, &state).await?;
            state.send_modify(|s| s.done = true);
            Ok(())
        })
    }

    /// Sends the regular files among `paths` to peer `peer_id` of endpoint `endpoint` on
    /// `session`, listed in [`Tailscale::outgoing_transfers`] as sent to `peer`. Fails as
    /// [`ErrorKind::NothingToSend`] when there is none.
    pub fn send_files(&self, session: Option<SessionId>, endpoint: String, peer_id: String, peer: String, paths: Vec<PathBuf>) -> Result<(), Error> {
        let files: Vec<(PathBuf, String, u64)> = paths
            .into_iter()
            .filter_map(|path| {
                let size = std::fs::metadata(&path).ok().filter(|m| m.is_file())?.len();
                let name = path.file_name()?.to_string_lossy().into_owned();
                Some((path, name, size))
            })
            .collect();
        if files.is_empty() {
            return Err(ErrorKind::NothingToSend.into());
        }
        let shared = self.shared.clone();
        let mut local = shared.local.lock().unwrap();
        let ((client, _), _) = local.clients(session)?;
        local.last_send += 1;
        let id = local.last_send;
        let transfer = tailscale::OutgoingTransfer {
            id,
            endpoint: endpoint.clone(),
            peer,
            files: files.iter().map(|(_, name, size)| tailscale::OutgoingFileProgress { name: name.clone(), size: *size, sent: 0, done: false }).collect(),
            finished: false,
            error: None,
        };
        shared.tailscale.send_modify(|t| t.outgoing_transfers.push(transfer));
        let start = proto::TaildropSendStart {
            endpoint_tag: endpoint,
            peer_stable_id: peer_id,
            files: files.iter().map(|(_, name, size)| proto::TaildropOutgoingFile { name: name.clone(), size: *size as i64 }).collect(),
        };
        let task = {
            let shared = shared.clone();
            self.runtime.spawn(async move {
                let result = send(client, start, files, &shared, id).await;
                shared.local.lock().unwrap().outgoing_transfer_tasks.remove(&id);
                shared.update_send(id, |s| s.end(result.err()));
            })
        };
        local.outgoing_transfer_tasks.insert(id, task.abort_handle());
        Ok(())
    }

    /// Stops send `id` if it runs, and takes it off the list.
    pub fn remove_transfer(&self, id: u64) {
        if let Some(task) = self.shared.local.lock().unwrap().outgoing_transfer_tasks.remove(&id) {
            task.abort();
        }
        self.shared.tailscale.send_if_modified(|t| {
            let before = t.outgoing_transfers.len();
            t.outgoing_transfers.retain(|s| s.id != id);
            t.outgoing_transfers.len() != before
        });
    }
}

async fn download(
    client: &mut core_client::Client,
    request: proto::DownloadTaildropFileRequest,
    path: &Path,
    state: &watch::Sender<tailscale::Download>,
) -> Result<(), Error> {
    let mut stream = client.download_taildrop_file(request).await.map_err(Error::core)?.into_inner();
    let (partial, mut file) = Partial::create(path).await.map_err(|e| Error::io(path, &e))?;
    let (mut size, mut received) = (None, 0u64);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(Error::core)?;
        if size.is_none() {
            size = Some(chunk.size.max(0) as u64);
            state.send_modify(|s| s.size = size);
        }
        if chunk.data.is_empty() {
            continue;
        }
        file.write_all(&chunk.data).await.map_err(|e| Error::io(path, &e))?;
        received += chunk.data.len() as u64;
        state.send_modify(|s| s.received = received);
    }
    file.flush().await.map_err(|e| Error::io(path, &e))?;
    drop(file);
    let size = size.unwrap_or(0);
    if received != size {
        return Err(Error::new(ErrorKind::Incomplete, format!("received {received} of {size} bytes")));
    }
    partial.finish(path).await.map_err(|e| Error::io(path, &e))
}

/// A file this process created beside a destination, removed when dropped unless it took the
/// destination's place.
struct Partial(Option<PathBuf>);

impl Partial {
    /// Creates `<path>.<pid>-<n>.download`, a name no other download of this process uses; never
    /// opens a file that exists.
    async fn create(path: &Path) -> std::io::Result<(Self, tokio::fs::File)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let mut name = path.as_os_str().to_owned();
            name.push(format!(".{}-{}.download", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            let partial = PathBuf::from(name);
            match tokio::fs::OpenOptions::new().write(true).create_new(true).open(&partial).await {
                Ok(file) => return Ok((Self(Some(partial)), file)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    async fn finish(mut self, path: &Path) -> std::io::Result<()> {
        let partial = self.0.take().expect("finished once");
        let renamed = tokio::fs::rename(&partial, path).await;
        if renamed.is_err() {
            self.0 = Some(partial);
        }
        renamed
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(partial) = self.0.take() {
            let _ = std::fs::remove_file(partial);
        }
    }
}

/// Streams `files` after `start`, each up to its size as listed; the core reports progress per
/// file. HTTP/2 flow control holds the reading back to the core's pace.
async fn send(mut client: core_client::Client, start: proto::TaildropSendStart, files: Vec<(PathBuf, String, u64)>, shared: &Shared, id: u64) -> Result<(), Error> {
    use proto::taildrop_send_client_message::Message;
    let wrap = |m: Message| proto::TaildropSendClientMessage { message: Some(m) };
    let (tx, rx) = mpsc::channel(8);
    let _ = tx.send(wrap(Message::Start(start))).await;
    let feed = async move {
        for (path, _, size) in files {
            let file = tokio::fs::File::open(&path).await.map_err(|e| Error::io(&path, &e))?;
            let mut file = file.take(size);
            let mut buffer = vec![0; TAILDROP_CHUNK];
            loop {
                let n = file.read(&mut buffer).await.map_err(|e| Error::io(&path, &e))?;
                if n == 0 {
                    break;
                }
                // The call has ended; its own result says why.
                if tx.send(wrap(Message::Chunk(proto::TaildropFileChunk { data: buffer[..n].to_vec() }))).await.is_err() {
                    return Ok(());
                }
            }
            if tx.send(wrap(Message::FileDone(proto::TaildropFileDone {}))).await.is_err() {
                return Ok(());
            }
        }
        Ok(())
    };
    let receive = async {
        let mut stream = client.send_taildrop_files(tokio_stream::wrappers::ReceiverStream::new(rx)).await.map_err(Error::core)?.into_inner();
        while let Some(reply) = stream.next().await {
            if let Some(proto::taildrop_send_server_message::Message::Progress(progress)) = reply.map_err(Error::core)?.message {
                shared.update_send(id, |s| s.apply(progress));
            }
        }
        Ok(())
    };
    match tokio::join!(feed, receive) {
        (Err(error), _) => Err(error),
        (Ok(()), result) => result,
    }
}

/// The API of the core helperd reports as up: started, or still running while a new profile is
/// being checked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    invocation_id: u64,
    /// Tells apart processes of separate helperd runs, whose invocation IDs both start at 1.
    pid: u32,
    port: u16,
    secret: String,
}

/// The core to connect to, from helperd's status alone; `None` when there is none.
fn target(connection: &Connection) -> Option<Target> {
    let Connection::Connected { status, .. } = connection else { return None };
    match (status.state(), &status.api) {
        (CoreState::Running | CoreState::CheckingConfig, Some(api)) => {
            Some(Target { invocation_id: status.invocation_id, pid: status.pid, port: api.port as u16, secret: api.secret.clone() })
        }
        _ => None,
    }
}

async fn follow(mut connection: watch::Receiver<Connection>, shared: Arc<Shared>) {
    let mut current = None;
    let mut session: Option<JoinHandle<()>> = None;
    let mut sessions = 0;
    loop {
        let next = target(&connection.borrow_and_update());
        if next != current {
            if let Some(session) = session.take() {
                session.abort();
                let _ = session.await;
            }
            shared.reset();
            if let Some(target) = &next {
                sessions += 1;
                session = Some(tokio::spawn(run_session(target.clone(), SessionId(sessions), shared.clone())));
            }
            current = next;
        }
        if connection.changed().await.is_err() {
            if let Some(session) = session {
                session.abort();
                let _ = session.await;
            }
            return;
        }
    }
}

/// Connects and keeps the subscriptions alive until aborted (the core went away).
async fn run_session(target: Target, id: SessionId, shared: Arc<Shared>) {
    let client = loop {
        match core_client::connect_services(target.port, &target.secret, CONNECT_TIMEOUT).await {
            Ok(client) => break client,
            Err(error) => {
                tracing::warn!(%error, port = target.port, "core API");
                tokio::time::sleep(RETRY).await;
            }
        }
    };
    tracing::info!(invocation_id = target.invocation_id, port = target.port, "connected to core API");
    shared.connected(Session { id, clients: client.clone(), end: watch::channel(()).0 });
    let (client, extended) = client;
    tokio::join!(
        started_at(client.clone(), &shared),
        default_log_level(client.clone(), &shared),
        resubscribe("status", || traffic(client.clone(), &shared)),
        resubscribe("groups", || groups(client.clone(), &shared)),
        resubscribe("outbounds", || outbounds(client.clone(), &shared)),
        resubscribe("providers", || providers(extended.clone(), &shared)),
        resubscribe("clash mode", || modes(client.clone(), &shared)),
        resubscribe("connections", || connections(client.clone(), &shared)),
        resubscribe("log", || log(client.clone(), &shared)),
        resubscribe("tailscale", || tailscale_status(client.clone(), &shared, id)),
        force_relay(extended.clone(), &shared),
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
            shared.set(|s| &mut s.started_at, (at > 0).then_some(at));
        }
        Err(status) => {
            tracing::warn!(code = ?status.code(), message = status.message(), "started at");
            shared.snapshot.send_if_modified(|s| s.started_at.take().is_some());
        }
    }
}

/// The profile's `log.level`, which the log view filters by unless told otherwise.
async fn default_log_level(mut client: core_client::Client, shared: &Shared) {
    match client.get_default_log_level(()).await {
        Ok(level) => shared.logs.send_modify(|l| l.set_configured_level(logs::Level::from_proto(level.into_inner().level()))),
        Err(status) => tracing::warn!(code = ?status.code(), message = status.message(), "default log level"),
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
        shared.metrics.send_modify(|m| {
            m.traffic = Some(traffic);
            if m.history.len() == HISTORY {
                m.history.pop_front();
            }
            m.history.push_back(Rate { up: traffic.up, down: traffic.down });
        });
        shared.snapshot.send_if_modified(|s| !std::mem::replace(&mut s.sampled, true));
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

async fn outbounds(mut client: core_client::Client, shared: &Shared) -> Result<(), tonic::Status> {
    let mut stream = client.subscribe_outbounds(()).await?.into_inner();
    while let Some(outbounds) = stream.next().await {
        shared.set_outbounds(outbounds?.outbounds);
    }
    Ok(())
}

async fn providers(mut client: core_client::ExtendedClient, shared: &Shared) -> Result<(), tonic::Status> {
    let mut stream = client.subscribe_outbound_providers(()).await?.into_inner();
    while let Some(providers) = stream.next().await {
        shared.set_providers(providers?.providers);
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
    shared.set(|s| &mut s.modes, Some(Modes { list: list.clone(), current: status.current_mode }));
    let mut stream = client.subscribe_clash_mode(()).await?.into_inner();
    while let Some(mode) = stream.next().await {
        let mode = mode?.mode;
        // An empty mode is sent while the core is not started.
        if !mode.is_empty() {
            shared.set(|s| &mut s.modes, Some(Modes { list: list.clone(), current: mode }));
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

/// The status names session `id` from its first update on.
async fn tailscale_status(mut client: core_client::Client, shared: &Shared, id: SessionId) -> Result<(), tonic::Status> {
    let mut stream = client.subscribe_tailscale_status(()).await?.into_inner();
    while let Some(update) = stream.next().await {
        let endpoints = tailscale::endpoints(update?);
        shared.tailscale.send_if_modified(|t| {
            let changed = t.session != Some(id) || t.endpoints != endpoints;
            if changed {
                t.session = Some(id);
                t.endpoints = endpoints;
            }
            changed
        });
    }
    Ok(())
}

/// Follows force relay when the core offers it.
async fn force_relay(mut client: core_client::ExtendedClient, shared: &Shared) {
    let offered = match client.get_capabilities(()).await {
        Ok(capabilities) => capabilities.into_inner().capabilities.iter().any(|c| c.name == FORCE_RELAY),
        Err(status) => {
            tracing::warn!(code = ?status.code(), message = status.message(), "capabilities");
            false
        }
    };
    if !offered {
        return;
    }
    resubscribe("force relay", || {
        let mut client = client.clone();
        async move {
            let mut stream = client.subscribe_tailscale_force_relay_status(()).await?.into_inner();
            while let Some(status) = stream.next().await {
                let enabled = Some(status?.enabled);
                shared.tailscale.send_if_modified(|t| std::mem::replace(&mut t.force_relay, enabled) != enabled);
            }
            Ok(())
        }
    })
    .await;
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
    use helper_api::proto as helper_proto;

    #[tokio::test]
    async fn a_partial_download_takes_a_new_name_and_goes_unless_finished() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pdf");
        let names = || std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect::<BTreeSet<_>>();
        let theirs = format!("report.pdf.{}-0.download", std::process::id());
        std::fs::write(dir.path().join(&theirs), "theirs").unwrap();

        let (first, _) = Partial::create(&path).await.unwrap();
        let (second, mut file) = Partial::create(&path).await.unwrap();
        assert_eq!(names().len(), 3);
        drop(first);
        file.write_all(b"done").await.unwrap();
        drop(file);
        second.finish(&path).await.unwrap();
        assert_eq!(names(), BTreeSet::from([theirs.clone(), "report.pdf".to_owned()]));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "done");
        assert_eq!(std::fs::read_to_string(dir.path().join(&theirs)).unwrap(), "theirs");
    }

    #[test]
    fn delays_are_graded_at_800_and_1500_ms() {
        assert_eq!([120, 800, 1499, 1500].map(Grade::of_delay), [Grade::Good, Grade::Fair, Grade::Fair, Grade::Bad]);
    }

    fn item(tag: &str, kind: &str) -> Item {
        Item { tag: tag.into(), kind: kind.into(), delay: Some(42) }
    }

    #[test]
    fn static_nodes_exclude_builtins_groups_and_provider_members_in_core_order() {
        let snapshot = Snapshot {
            outbounds: vec![
                item("direct", "direct"), item("reject", "block"), item("dns", "dns"),
                item("select", "selector"), item("auto", "urltest"), item("custom", "other"),
                item("remote", "shadowsocks"), item("second", "trojan"), item("endpoint", "wireguard"),
                item("first", "shadowsocks"),
            ],
            groups: vec![Group {
                tag: "custom".into(), kind: "other".into(), selectable: false,
                selected: "first".into(), items: vec![item("first", "shadowsocks")],
            }],
            providers: vec![Provider {
                tag: "provider".into(), kind: "remote".into(), updated_at: None, updating: false,
                error: None, subscription: None, items: vec![item("remote", "shadowsocks")],
            }],
            ..Default::default()
        };
        assert_eq!(snapshot.static_nodes().iter().map(|i| i.tag.as_str()).collect::<Vec<_>>(), ["second", "endpoint", "first"]);
        assert!(Snapshot::default().static_nodes().is_empty());
    }

    fn shared() -> Shared {
        Shared {
            snapshot: watch::channel(Snapshot::default()).0,
            metrics: watch::channel(Metrics::default()).0,
            connections: watch::channel(Connections::default()).0,
            logs: watch::channel(Logs::default()).0,
            tailscale: watch::channel(Tailscale::default()).0,
            local: Default::default(),
        }
    }

    #[test]
    fn retesting_clears_all_views_and_streams_share_the_last_delay() {
        let shared = shared();
        let node = proto::GroupItem { tag: "node".into(), r#type: "trojan".into(), url_test_delay: 42, url_test_time: 1 };
        shared.set_groups(vec![proto::Group { items: vec![node.clone()], ..Default::default() }]);
        shared.set_providers(vec![proto::OutboundProviderStatus {
            items: vec![proto::OutboundProviderItem { tag: "node".into(), r#type: "trojan".into(), ..Default::default() }],
            ..Default::default()
        }]);
        shared.set_outbounds(vec![proto::GroupItem { url_test_delay: 0, ..node.clone() }]);
        {
            let snapshot = shared.snapshot.borrow();
            assert_eq!(snapshot.providers[0].items[0].delay, Some(42));
            assert_eq!(snapshot.outbounds[0].delay, Some(42));
        }
        retest(&shared, "nodes", &["node"]);
        shared.set_outbounds(vec![node]);
        let snapshot = shared.snapshot.borrow();
        assert!(snapshot.testing.contains_key("nodes"));
        assert_eq!(snapshot.groups[0].items[0].delay, None);
        assert_eq!(snapshot.providers[0].items[0].delay, None);
        assert_eq!(snapshot.outbounds[0].delay, None);
    }

    fn retest(shared: &Shared, key: &str, tags: &[&str]) -> u64 {
        let mut local = shared.local.lock().unwrap();
        shared.retest(&mut local, key, &tags.iter().map(|t| t.to_string()).collect())
    }

    #[test]
    fn a_value_equal_to_the_shown_one_is_not_published() {
        let shared = shared();
        let mut snapshot = shared.snapshot.subscribe();
        let node = proto::GroupItem { tag: "node".into(), r#type: "trojan".into(), url_test_delay: 42, url_test_time: 1 };
        let groups = || vec![proto::Group { tag: "proxy".into(), items: vec![node.clone()], ..Default::default() }];
        let providers = || vec![proto::OutboundProviderStatus { tag: "provider".into(), items: vec![proto::OutboundProviderItem { tag: "node".into(), ..Default::default() }], ..Default::default() }];
        shared.set_groups(groups());
        shared.set_outbounds(vec![node.clone()]);
        shared.set_providers(providers());
        shared.set(|s| &mut s.modes, Some(Modes { list: vec!["Rule".into(), "Global".into()], current: "Rule".into() }));
        assert!(snapshot.has_changed().unwrap());
        snapshot.borrow_and_update();

        shared.set_groups(groups());
        shared.set_outbounds(vec![node.clone()]);
        shared.set_providers(providers());
        shared.set(|s| &mut s.modes, Some(Modes { list: vec!["Rule".into(), "Global".into()], current: "Rule".into() }));
        assert!(!snapshot.has_changed().unwrap());

        // A change is.
        shared.set(|s| &mut s.modes, Some(Modes { list: vec!["Rule".into(), "Global".into()], current: "Global".into() }));
        assert!(snapshot.has_changed().unwrap());
        snapshot.borrow_and_update();
        shared.set_outbounds(vec![proto::GroupItem { url_test_delay: 50, url_test_time: 2, ..node }]);
        assert!(snapshot.has_changed().unwrap());
        assert_eq!(snapshot.borrow().outbounds[0].delay, Some(50));
    }

    #[test]
    fn a_test_ends_only_its_own_mark() {
        let shared = shared();
        let first = retest(&shared, "nodes", &[]);
        let second = retest(&shared, "nodes", &[]);
        shared.tested("nodes", first);
        assert!(shared.snapshot.borrow().testing.contains_key("nodes"));
        shared.tested("nodes", second);
        assert!(shared.snapshot.borrow().testing.is_empty());
    }

    #[test]
    fn a_new_core_process_starts_from_nothing() {
        let shared = shared();
        let node = proto::GroupItem { tag: "node".into(), r#type: "trojan".into(), url_test_delay: 42, url_test_time: 1 };
        shared.set_groups(vec![proto::Group { items: vec![node.clone()], ..Default::default() }]);
        let test = retest(&shared, "nodes", &[]);
        shared.snapshot.send_modify(|s| s.started_at = Some(1));
        shared.logs.send_modify(|l| l.set_configured_level(logs::Level::Info));
        shared.reset();
        assert_eq!(*shared.snapshot.borrow(), Snapshot::default());
        assert_eq!(shared.logs.borrow().configured_level, None);
        // The old process's test ends no mark of the new one.
        let again = retest(&shared, "nodes", &[]);
        shared.tested("nodes", test);
        assert!(shared.snapshot.borrow().testing.contains_key("nodes"));
        shared.tested("nodes", again);
        // The delay the old process measured is not carried over.
        shared.set_groups(vec![proto::Group { items: vec![proto::GroupItem { url_test_delay: 0, url_test_time: 0, ..node }], ..Default::default() }]);
        assert_eq!(shared.snapshot.borrow().groups[0].items[0].delay, None);
    }

    #[tokio::test]
    async fn a_command_runs_only_on_the_session_it_names() {
        let (_connection_tx, connection) = watch::channel(Connection::Connecting);
        let core = Core::spawn(&tokio::runtime::Handle::current(), connection);
        let kind = |result: Result<(), Error>| result.unwrap_err().kind().clone();
        assert_eq!(kind(core.clear_logs(None).await), ErrorKind::CoreNotRunning);
        assert_eq!(kind(core.clear_logs(Some(SessionId(1))).await), ErrorKind::Superseded);
        assert_eq!(kind(core.url_test(Some(SessionId(1)), "a".into()).await), ErrorKind::Superseded);
        assert!(core.snapshot().borrow().testing.is_empty());
        // A stream on a session that is gone ends without an error.
        let live = core.ping(Some(SessionId(1)), "ts".into(), "100.64.0.1".into());
        let ping = live.subscribe().wait_for(|p| !p.running).await.unwrap().clone();
        assert_eq!(ping.error, None);
    }

    #[tokio::test]
    async fn work_on_a_session_stops_when_the_session_ends() {
        let (end, _) = watch::channel(());
        assert_eq!(Ended(end.subscribe()).guard(async { Ok(1) }).await.unwrap(), 1);
        let pending = tokio::spawn(Ended(end.subscribe()).guard(std::future::pending::<Result<(), Error>>()));
        let ready = Ended(end.subscribe());
        drop(end);
        assert_eq!(pending.await.unwrap().unwrap_err().kind(), &ErrorKind::Superseded);
        assert_eq!(ready.guard(async { Ok(1) }).await.unwrap_err().kind(), &ErrorKind::Superseded);
    }

    fn connected(state: CoreState, api: Option<helper_proto::ApiEndpoint>) -> Connection {
        Connection::Connected {
            version: "1".into(),
            status: Box::new(helper_proto::Status {
                state: state.into(),
                invocation_id: 7,
                pid: 70,
                api,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn the_target_follows_core_state_and_api_availability() {
        let api = helper_proto::ApiEndpoint {
            port: 9090,
            secret: "secret".into(),
        };
        for state in [
            CoreState::Running,
            CoreState::CheckingConfig,
            CoreState::Replacing,
            CoreState::Starting,
            CoreState::Stopped,
            CoreState::Stopping,
            CoreState::Failed,
        ] {
            for endpoint in [Some(api.clone()), None] {
                let expected = match (state, endpoint.is_some()) {
                    (CoreState::Running | CoreState::CheckingConfig, true) => Some(Target {
                        invocation_id: 7,
                        pid: 70,
                        port: 9090,
                        secret: "secret".into(),
                    }),
                    _ => None,
                };
                assert_eq!(target(&connected(state, endpoint)), expected);
            }
        }
        for connection in [
            Connection::Connecting,
            Connection::EndpointMissing,
            Connection::Unreachable("disconnected".into()),
        ] {
            assert_eq!(target(&connection), None);
        }
    }

    #[test]
    fn the_target_changes_with_invocation_id_pid_port_or_secret() {
        let original = connected(
            CoreState::Running,
            Some(helper_proto::ApiEndpoint {
                port: 9090,
                secret: "secret".into(),
            }),
        );
        for field in 0..4 {
            let mut next = original.clone();
            let Connection::Connected { status, .. } = &mut next else {
                unreachable!()
            };
            match field {
                0 => status.invocation_id += 1,
                1 => status.pid += 1,
                2 => status.api.as_mut().unwrap().port += 1,
                _ => status.api.as_mut().unwrap().secret.push('2'),
            }
            assert_ne!(target(&original), target(&next));
        }
    }
}
