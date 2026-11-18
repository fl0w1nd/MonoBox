//! Runtime data from the running core through StartedService and ExtendedService: traffic,
//! outbound groups, providers and nodes with URL test delays, the clash mode, connections and log.
//! Follows helperd's status: every new core process (new generation, port and secret) gets a
//! fresh session, and the data is cleared while no core runs.
//!
//! The small, view-sized data is one [`Snapshot`]; connections and log lines have their own
//! channels, which views borrow rather than copy. Tests run while their [`Live`] is held.

pub mod connections;
mod delays;
pub mod groups;
pub mod logs;
mod providers;
pub mod tools;

use std::collections::{BTreeSet, VecDeque};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use core_client::proto;
use helper_api::proto::CoreState;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::{AbortHandle, JoinHandle};
use tokio_stream::StreamExt;

use crate::helper::Connection;
pub use connections::Connections;
use delays::Delays;
pub use logs::Logs;
pub use providers::{Provider, Standing, Subscription};

type Clients = (core_client::Client, core_client::ExtendedClient);

const NOT_RUNNING: &str = "核心未运行";
const RETRY: Duration = Duration::from_secs(1);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Traffic samples; the core reports bytes per interval, so one second gives bytes per second.
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// Per-connection traffic is sampled at the same pace.
const CONNECTIONS_INTERVAL: Duration = Duration::from_secs(1);
/// Traffic samples kept for the graph: two minutes.
pub const HISTORY: usize = 120;

/// How a measured state reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grade {
    Good,
    Fair,
    Bad,
}

/// The state of a stream from the core, told how the stream ended.
pub trait Ends {
    /// `error` says why, when it failed.
    fn end(&mut self, error: Option<String>);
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
    /// `None` until the first sample arrives.
    pub traffic: Option<Traffic>,
    /// Recent samples, oldest first, at most [`HISTORY`].
    pub history: VecDeque<Rate>,
    pub groups: Vec<Group>,
    /// The profile's outbound providers, in the core's order.
    pub providers: Vec<Provider>,
    /// Every outbound and endpoint the core runs, with URL test delays.
    pub outbounds: Vec<Item>,
    /// `None` when the profile defines fewer than two modes (no `clash_mode` rules).
    pub modes: Option<Modes>,
    /// Groups and node lists with URL test requests in flight.
    pub testing: BTreeSet<String>,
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
            !matches!(i.kind.as_str(), "direct" | "block" | "dns" | "selector" | "urltest")
                && !excluded.contains(i.tag.as_str())
        }).collect()
    }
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
}

struct Shared {
    snapshot: watch::Sender<Snapshot>,
    connections: watch::Sender<Connections>,
    logs: watch::Sender<Logs>,
    local: std::sync::Mutex<Local>,
}

impl Shared {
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
        self.snapshot.send_modify(|s| s.groups = groups);
    }

    fn set_outbounds(&self, outbounds: Vec<proto::GroupItem>) {
        let mut local = self.local.lock().unwrap();
        let outbounds = outbounds.into_iter().map(|i| Item::from_proto(i, &mut local.delays)).collect();
        self.snapshot.send_modify(|s| s.outbounds = outbounds);
    }

    fn set_providers(&self, providers: Vec<proto::OutboundProviderStatus>) {
        let mut local = self.local.lock().unwrap();
        let providers = providers.into_iter().map(|p| Provider::from_proto(p, &mut local.delays)).collect();
        self.snapshot.send_modify(|s| s.providers = providers);
    }

    fn retest(&self, key: &str, tags: &BTreeSet<String>) {
        let now = crate::format::now_ms() / 1000;
        let mut local = self.local.lock().unwrap();
        local.delays.retest(tags.iter().cloned(), now);
        self.snapshot.send_modify(|s| {
            s.testing.insert(key.to_owned());
            for item in s.groups.iter_mut().flat_map(|g| g.items.iter_mut())
                .chain(s.providers.iter_mut().flat_map(|p| p.items.iter_mut()))
                .chain(s.outbounds.iter_mut())
                .filter(|i| tags.contains(&i.tag))
            {
                item.delay = None;
            }
        });
    }
}

pub struct Core {
    shared: Arc<Shared>,
    client: watch::Receiver<Option<Clients>>,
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

    /// Empties the core's log buffer too, so it stays empty after a reconnect. The lines go at
    /// once, without waiting for the core's reset.
    pub fn clear_logs(&self) -> impl Future<Output = Result<(), String>> + 'static {
        self.shared.logs.send_modify(Logs::clear);
        let call = self.call(|mut c| async move { c.clear_logs(()).await });
        async move { call.await.map(drop) }
    }

    pub fn select(&self, group: String, item: String) -> impl Future<Output = Result<(), String>> + 'static {
        let request = proto::SelectOutboundRequest { group_tag: group, outbound_tag: item };
        let call = self.call(move |mut c| async move { c.select_outbound(request).await });
        async move { call.await.map(drop) }
    }

    /// Tests a group's members (or a single outbound). Returns once the core has started the
    /// test; delays arrive with the group updates.
    pub fn url_test(&self, tag: String) -> impl Future<Output = Result<(), String>> + 'static {
        let shared = self.shared.clone();
        // A group's test covers its members, and the group's own delay is its pick's.
        let mut tested = BTreeSet::from([tag.clone()]);
        if let Some(group) = shared.snapshot.borrow().groups.iter().find(|g| g.tag == tag) {
            tested.extend(group.items.iter().map(|i| i.tag.clone()));
        }
        shared.retest(&tag, &tested);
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

    pub fn update_provider(&self, tag: String) -> impl Future<Output = Result<(), String>> + 'static {
        let client = self.client.borrow().clone();
        let task = self.runtime.spawn(async move {
            let (_, mut client) = client.ok_or_else(|| "核心未运行".to_owned())?;
            client.update_outbound_provider(proto::OutboundProviderRequest { tag }).await
                .map(drop).map_err(|status| status.message().to_owned())
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }

    /// Tests each node with at most eight requests in flight; streams supply the delays.
    pub fn test_nodes(&self, key: String, tags: Vec<String>) -> impl Future<Output = Result<(), String>> + 'static {
        let shared = self.shared.clone();
        shared.retest(&key, &tags.iter().cloned().collect());
        let call = self.call(move |client| async move {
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
        });
        async move {
            let result = call.await;
            shared.snapshot.send_modify(|s| { s.testing.remove(&key); });
            result
        }
    }

    /// Tests every outbound group and its members without testing shared nodes twice.
    pub fn url_test_all(&self) -> impl Future<Output = Result<(), String>> + 'static {
        let shared = self.shared.clone();
        let (urltests, leaves, retested) = groups::plan_test_all(&shared.snapshot.borrow().groups);
        shared.retest(groups::ALL_GROUPS_TEST, &retested);
        let call = self.call(move |client| async move {
            let mut tags = urltests.into_iter().chain(leaves);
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
        });
        async move {
            let result = call.await;
            shared.snapshot.send_modify(|s| {
                s.testing.remove(groups::ALL_GROUPS_TEST);
            });
            result
        }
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
            let (client, _) = client.ok_or_else(|| "核心未运行".to_owned())?;
            call(client).await.map(tonic::Response::into_inner).map_err(|status| status.message().to_owned())
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }

    /// Runs `run` with this core while the returned [`Live`] is held, which shows how it ended.
    fn live<T, F, Fut>(&self, initial: T, run: F) -> Live<T>
    where
        T: Ends + Send + Sync + 'static,
        F: FnOnce(Clients, watch::Sender<T>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), String>> + Send,
    {
        let client = self.client.borrow().clone();
        self.spawn_live(initial, |state| async move {
            match client {
                Some(client) => run(client, state).await,
                None => Err(NOT_RUNNING.to_owned()),
            }
        })
    }

    fn spawn_live<T, F, Fut>(&self, initial: T, run: F) -> Live<T>
    where
        T: Ends + Send + Sync + 'static,
        F: FnOnce(watch::Sender<T>) -> Fut,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        let (state, _) = watch::channel(initial);
        let sender = state.clone();
        let run = run(state.clone());
        let task = self.runtime.spawn(async move {
            let result = run.await;
            sender.send_modify(|s| s.end(result.err()));
        });
        Live { state, task: task.abort_handle() }
    }
}

/// A failed call's message, else its code's description.
fn message(status: tonic::Status) -> String {
    if status.message().is_empty() { status.code().description().to_owned() } else { status.message().to_owned() }
}

/// Network tests through the core.
impl Core {
    /// `outbound`: empty for the core's default outbound.
    pub fn network_quality(&self, config_url: String, outbound: String, max_runtime: u32, serial: bool, http3: bool) -> Live<tools::NetworkQuality> {
        let request = proto::NetworkQualityTestRequest { config_url, outbound_tag: outbound, serial, max_runtime_seconds: max_runtime as i32, http3 };
        self.live(tools::NetworkQuality::started(), move |(mut client, _), state| async move {
            let mut stream = client.start_network_quality_test(request).await.map_err(message)?.into_inner();
            while let Some(progress) = stream.next().await {
                let progress = progress.map_err(message)?;
                state.send_modify(|s| s.apply(progress));
            }
            Ok(())
        })
    }

    /// `outbound`: empty for the core's default outbound.
    pub fn stun(&self, server: String, outbound: String) -> Live<tools::Stun> {
        let request = proto::StunTestRequest { server, outbound_tag: outbound };
        self.live(tools::Stun::started(), move |(mut client, _), state| async move {
            let mut stream = client.start_stun_test(request).await.map_err(message)?.into_inner();
            while let Some(progress) = stream.next().await {
                let progress = progress.map_err(message)?;
                state.send_modify(|s| s.apply(progress));
            }
            Ok(())
        })
    }
}

/// The API of the core helperd reports as up: started, or still running while a new profile is
/// being checked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    generation: u64,
    port: u16,
    secret: String,
}

/// What the pages follow, from helperd's status alone.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// A core to connect to.
    Live(Target),
    /// helperd is bringing a core up (replacing one, rolling back): what the last core showed
    /// stays until the new one reports.
    Keep,
    /// No core: nothing to show.
    Empty,
}

fn phase(connection: &Connection) -> Phase {
    let Connection::Connected { status, .. } = connection else { return Phase::Empty };
    match (status.state(), &status.api) {
        (CoreState::Started | CoreState::Checking, Some(api)) => {
            Phase::Live(Target { generation: status.generation, port: api.port as u16, secret: api.secret.clone() })
        }
        (CoreState::Replacing | CoreState::Starting, _) => Phase::Keep,
        _ => Phase::Empty,
    }
}

async fn follow(
    mut connection: watch::Receiver<Connection>,
    shared: Arc<Shared>,
    client: watch::Sender<Option<Clients>>,
) {
    let client = Arc::new(client);
    let mut current = Phase::Empty;
    let mut session: Option<JoinHandle<()>> = None;
    loop {
        let next = phase(&connection.borrow_and_update());
        if next != current {
            if let Some(session) = session.take() {
                session.abort();
                let _ = session.await;
            }
            client.send_replace(None);
            // The connections were the old process's.
            shared.connections.send_modify(Connections::clear);
            match &next {
                Phase::Empty => {
                    shared.snapshot.send_replace(Snapshot::default());
                    shared.logs.send_modify(Logs::reset);
                    shared.local.lock().unwrap().delays = Delays::default();
                }
                Phase::Keep => shared.snapshot.send_modify(|s| s.testing.clear()),
                Phase::Live(target) => {
                    shared.snapshot.send_modify(|s| s.testing.clear());
                    session = Some(tokio::spawn(run_session(target.clone(), shared.clone(), client.clone())));
                }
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
async fn run_session(target: Target, shared: Arc<Shared>, client_tx: Arc<watch::Sender<Option<Clients>>>) {
    let client = loop {
        match core_client::connect_services(target.port, &target.secret, CONNECT_TIMEOUT).await {
            Ok(client) => break client,
            Err(error) => {
                tracing::warn!(%error, port = target.port, "core API");
                tokio::time::sleep(RETRY).await;
            }
        }
    };
    tracing::info!(generation = target.generation, port = target.port, "connected to core API");
    client_tx.send_replace(Some(client.clone()));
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
        Err(status) => {
            tracing::warn!(code = ?status.code(), message = status.message(), "started at");
            shared.snapshot.send_if_modified(|s| s.started_at.take().is_some());
        }
    }
}

/// The profile's `log.level`, which the log view filters by unless told otherwise.
async fn default_log_level(mut client: core_client::Client, shared: &Shared) {
    match client.get_default_log_level(()).await {
        Ok(level) => shared.logs.send_modify(|l| l.set_default_level(logs::Level::from_proto(level.into_inner().level()))),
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
        Err(status) if status.code() == tonic::Code::NotFound => {
            shared.snapshot.send_if_modified(|s| s.modes.take().is_some());
            return Ok(());
        }
        Err(status) => return Err(status),
    };
    if status.mode_list.len() < 2 {
        // The previous core's modes may still be shown.
        shared.snapshot.send_if_modified(|s| s.modes.take().is_some());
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
    use helper_api::proto as helper_proto;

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

    #[test]
    fn retesting_clears_all_views_and_streams_share_the_last_delay() {
        let shared = Arc::new(Shared {
            snapshot: watch::channel(Snapshot::default()).0,
            connections: watch::channel(Connections::default()).0,
            logs: watch::channel(Logs::default()).0,
            local: Default::default(),
        });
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
        shared.retest("nodes", &BTreeSet::from(["node".into()]));
        shared.set_outbounds(vec![node]);
        let snapshot = shared.snapshot.borrow();
        assert!(snapshot.testing.contains("nodes"));
        assert_eq!(snapshot.groups[0].items[0].delay, None);
        assert_eq!(snapshot.providers[0].items[0].delay, None);
        assert_eq!(snapshot.outbounds[0].delay, None);
    }

    fn connected(state: CoreState, api: Option<helper_proto::ApiEndpoint>) -> Connection {
        Connection::Connected {
            version: "1".into(),
            status: Box::new(helper_proto::Status {
                state: state.into(),
                generation: 7,
                api,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn phase_follows_core_state_and_api_availability() {
        let api = helper_proto::ApiEndpoint {
            port: 9090,
            secret: "secret".into(),
        };
        for state in [
            CoreState::Started,
            CoreState::Checking,
            CoreState::Replacing,
            CoreState::Starting,
            CoreState::Stopped,
            CoreState::Stopping,
            CoreState::Fatal,
        ] {
            for endpoint in [Some(api.clone()), None] {
                let expected = match (state, endpoint.is_some()) {
                    (CoreState::Started | CoreState::Checking, true) => Phase::Live(Target {
                        generation: 7,
                        port: 9090,
                        secret: "secret".into(),
                    }),
                    (CoreState::Replacing | CoreState::Starting, _) => Phase::Keep,
                    _ => Phase::Empty,
                };
                assert_eq!(phase(&connected(state, endpoint)), expected);
            }
        }
        for connection in [
            Connection::Connecting,
            Connection::NotInstalled,
            Connection::Unreachable("disconnected".into()),
        ] {
            assert_eq!(phase(&connection), Phase::Empty);
        }
    }

    #[test]
    fn phase_target_changes_with_generation_port_or_secret() {
        let original = connected(
            CoreState::Started,
            Some(helper_proto::ApiEndpoint {
                port: 9090,
                secret: "secret".into(),
            }),
        );
        for field in 0..3 {
            let mut next = original.clone();
            let Connection::Connected { status, .. } = &mut next else {
                unreachable!()
            };
            match field {
                0 => status.generation += 1,
                1 => status.api.as_mut().unwrap().port += 1,
                _ => status.api.as_mut().unwrap().secret.push('2'),
            }
            assert_ne!(phase(&original), phase(&next));
        }
    }
}
