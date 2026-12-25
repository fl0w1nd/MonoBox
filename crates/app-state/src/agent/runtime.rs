use std::collections::VecDeque;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use helper_api::proto::{self, SystemProxyState};
use lifecycle::events::{self, EventKind};
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use utoipa::ToSchema;

use super::api::{Api, Failure};
use super::records::{self, LogLine};
use super::Request;
use crate::Error;
use crate::check::Checker;
use crate::core::groups::{effective_item_delay, group_delay};
use crate::core::logs::Line;
use crate::core::{Connections, Core, Group, Item, Logs, Metrics, Modes, Provider, Received, SessionId, Snapshot, Traffic, running_invocation};
use crate::events::{Events, Switch};
use crate::format::now_ms;
use crate::helper::{self, Connection, Helper};
use crate::startup::StartupLog;
use crate::subscription::SubscriptionInfo;

const SUMMARY_ERRORS: usize = 5;
const SUMMARY_TEXT_CHARS: usize = 500;

pub(super) type RunningConfig = Pin<Box<dyn Future<Output = Result<proto::RunningConfig, Error>> + Send>>;

pub struct Sources {
    pub(super) connection: watch::Receiver<Connection>,
    pub(super) startup: watch::Receiver<StartupLog>,
    pub(super) system_proxy: watch::Receiver<Option<SystemProxyState>>,
    pub(super) events: watch::Receiver<Option<proto::Events>>,
    pub(super) local_events: watch::Receiver<Vec<lifecycle::events::Event>>,
    pub(super) core: Core,
    pub(super) snapshot: watch::Receiver<Snapshot>,
    pub(super) metrics: watch::Receiver<Metrics>,
    pub(super) connections: watch::Receiver<Connections>,
    pub(super) logs: watch::Receiver<Logs>,
    pub(super) running_config: Box<dyn Fn() -> RunningConfig + Send + Sync>,
    pub(super) requests: mpsc::UnboundedSender<Request>,
    pub(super) checker: Checker,
}

impl Sources {
    pub fn new(helper: &Helper, core: &Core, requests: mpsc::UnboundedSender<Request>, checker: Checker) -> Self {
        let client = helper.client();
        Self {
            connection: helper.connection(),
            startup: helper.startup_output(),
            system_proxy: helper.system_proxy(),
            events: helper.events(),
            local_events: helper.local_events(),
            core: core.clone(),
            snapshot: core.snapshot(),
            metrics: core.metrics(),
            connections: core.connections(),
            logs: core.logs(),
            running_config: Box::new(move || Box::pin(helper::running_config(client.borrow().clone()))),
            requests,
            checker,
        }
    }

    pub(super) fn now(&self) -> Now<'_> {
        Now { sources: self, connection: self.connection.borrow().clone() }
    }
}

pub(super) struct Now<'a> {
    sources: &'a Sources,
    connection: Connection,
}

impl Now<'_> {
    fn status(&self) -> Result<&proto::Status, Failure> {
        match &self.connection {
            Connection::Connected { status } => Ok(status),
            other => Err(Failure::unavailable(format!("the helper is not connected ({})", helper_state(other)))),
        }
    }

    pub(super) fn running_status(&self) -> Result<&proto::Status, Failure> {
        let status = self.status()?;
        match running_invocation(&self.connection) {
            Some(_) => Ok(status),
            None => Err(Failure::unavailable(format!("the core is not running ({})", core_state(status)))),
        }
    }

    fn read<T, R>(&self, channel: &watch::Receiver<T>, read: impl FnOnce(&T) -> (Option<SessionId>, Option<R>)) -> Result<R, Failure> {
        let invocation_id = self.running_status()?.invocation_id;
        let (session, data) = read(&channel.borrow());
        if session.map(SessionId::invocation_id) != Some(invocation_id) {
            return Err(Failure::unavailable("the core API is not connected yet"));
        }
        data.ok_or_else(|| Failure::unavailable("the core has not reported this yet"))
    }

    pub(super) fn snapshot<R>(&self, received: impl FnOnce(&Received) -> bool, read: impl FnOnce(&Snapshot) -> R) -> Result<R, Failure> {
        self.read(&self.sources.snapshot, |s| (s.session, received(&s.received).then(|| read(s))))
    }

    pub(super) fn control<R>(&self, received: impl FnOnce(&Received) -> bool, read: impl FnOnce(&Snapshot) -> R) -> Result<(Option<SessionId>, R), Failure> {
        let status = self.status()?;
        match status.state() {
            proto::CoreState::Running => self.snapshot(received, |s| (s.session, read(s))),
            proto::CoreState::CheckingConfig | proto::CoreState::Starting | proto::CoreState::Replacing | proto::CoreState::Stopping => {
                Err(Failure::new(StatusCode::CONFLICT, format!("the core is changing ({})", core_state(status))))
            }
            proto::CoreState::Stopped | proto::CoreState::Failed => Err(Failure::unavailable(format!("the core is not running ({})", core_state(status)))),
        }
    }

    fn traffic(&self) -> Result<Traffic, Failure> {
        self.read(&self.sources.metrics, |m| (m.session, m.traffic))
    }

    pub(super) fn connections<R>(&self, read: impl FnOnce(&Connections) -> R) -> Result<R, Failure> {
        self.read(&self.sources.connections, |c| (c.session, c.received.then(|| read(c))))
    }

    pub(super) fn logs<R>(&self, read: impl FnOnce(&Logs) -> R) -> Result<R, Failure> {
        self.read(&self.sources.logs, |l| (l.session, l.received.then(|| read(l))))
    }

    pub(super) fn startup<R>(&self, read: impl FnOnce(&StartupLog, Option<i64>) -> R) -> Result<R, Failure> {
        let status = self.status()?;
        let started = match status.state() {
            proto::CoreState::Starting => true,
            proto::CoreState::Failed => matches!(status.failure_reason(), proto::FailureReason::StartFailed | proto::FailureReason::ExitedUnexpectedly),
            _ => status.api.is_some(),
        };
        if !started {
            return Err(Failure::unavailable(format!("the core is not running ({})", core_state(status))));
        }
        let log = self.sources.startup.borrow();
        if log.invocation_id != status.invocation_id {
            return Err(Failure::unavailable("the startup output has not arrived yet"));
        }
        Ok(read(&log, Some(status.spawn_time_ms).filter(|ms| *ms > 0)))
    }
}

macro_rules! named {
    ($($name:ident from $source:path { $($variant:ident),+ })+) => {
        $(#[derive(Serialize, ToSchema)]
        #[serde(rename_all = "snake_case")]
        enum $name {
            $($variant),+
        }

        impl From<$source> for $name {
            fn from(value: $source) -> Self {
                use $source as Source;
                match value {
                    $(Source::$variant => Self::$variant),+
                }
            }
        })+
    };
}

named! {
    CoreState from proto::CoreState { Stopped, CheckingConfig, Starting, Running, Replacing, Stopping, Failed }
    FailureReason from proto::FailureReason { Unspecified, ConfigInvalid, ConfigCheckFailed, StartFailed, ExitedUnexpectedly, PortUnavailable }
    PortKind from proto::PortKind { Unspecified, Proxy, Api }
    TunDnsMode from proto::DnsMode { Unset, Disabled, Native, Hijack }
    Operation from events::Operation { Apply, Clear }
}

impl fmt::Display for CoreState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.serialize(f)
    }
}

#[derive(Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum HelperState {
    Connected,
    Connecting,
    NotInstalled,
    Unreachable,
    VersionMismatch,
}

impl fmt::Display for HelperState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.serialize(f)
    }
}

#[derive(Serialize, ToSchema)]
pub(super) struct HelperStatus {
    state: HelperState,
    error: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Listener {
    port: u32,
    allow_lan: bool,
}

#[derive(Serialize, ToSchema)]
#[schema(description = "What MonoBox adds to the configuration. Other inbounds of the profile are not listed.")]
struct Listeners {
    proxy: Listener,
    api: Listener,
}

#[derive(Serialize, ToSchema)]
struct TunStatus {
    address: Vec<String>,
    dns_mode: TunDnsMode,
    dns_address: Vec<String>,
}

#[derive(Serialize, ToSchema)]
struct UnavailablePort {
    kind: PortKind,
    port: u32,
    suggested_port: Option<u32>,
}

#[derive(Serialize, ToSchema)]
struct CoreFailure {
    reason: FailureReason,
    message: String,
    unavailable_ports: Vec<UnavailablePort>,
}

#[derive(Serialize, ToSchema)]
struct CoreExit {
    code: Option<i32>,
    signal: Option<i32>,
    /// The last output of the process. Only in /status.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    output: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct CoreStatus {
    state: CoreState,
    version: Option<String>,
    pid: Option<u32>,
    /// Identifies one launch and grows with each. A start that fails before the process is created does not change it.
    invocation_id: Option<u64>,
    profile_id: Option<String>,
    started_at_ms: Option<i64>,
    uptime_ms: Option<i64>,
    listen: Option<Listeners>,
    tun: Option<TunStatus>,
    failure: Option<CoreFailure>,
    last_exit: Option<CoreExit>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct AppStatus {
    helper: HelperStatus,
    /// Null while the helper is not connected.
    core: Option<CoreStatus>,
}

#[derive(Serialize, ToSchema)]
struct AppliedProxy {
    /// Network services whose system proxy points to MonoBox.
    applied: Vec<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum ProblemKind {
    CoreExitedUnexpectedly,
    HelperExitedUnexpectedly,
    SystemProxyOverwritten,
    SystemProxyFailed,
    SystemDnsFailed,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Problem {
    kind: ProblemKind,
    operation: Option<Operation>,
    since_ms: i64,
    services: Vec<String>,
    detail: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Mode {
    current: Option<String>,
    available: Vec<String>,
}

#[derive(Serialize, ToSchema)]
struct GroupSummary {
    tag: String,
    #[serde(rename = "type")]
    kind: String,
    selected: Option<String>,
    delay_ms: Option<u32>,
}

#[derive(Serialize, ToSchema)]
struct Outbound {
    tag: String,
    #[serde(rename = "type")]
    kind: String,
    /// Null without a result or while a test runs.
    delay_ms: Option<u32>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GroupDetails {
    #[serde(flatten)]
    summary: GroupSummary,
    /// Whether a member can be selected. Otherwise the group chooses by itself.
    selectable: bool,
    members: Vec<Outbound>,
}

#[derive(Serialize, ToSchema)]
struct ProviderSummary {
    tag: String,
    updated_at_ms: Option<i64>,
    updating: bool,
    error: Option<String>,
    node_count: usize,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Subscription {
    upload_bytes: u64,
    download_bytes: u64,
    quota_bytes: u64,
    expires_at_ms: Option<i64>,
}

#[derive(Serialize, ToSchema)]
struct ProviderEntry {
    #[serde(flatten)]
    summary: ProviderSummary,
    subscription: Option<Subscription>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct ProviderDetails {
    #[serde(flatten)]
    provider: ProviderEntry,
    nodes: Vec<Outbound>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Outbounds {
    outbounds: Vec<Outbound>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Groups {
    groups: Vec<GroupDetails>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Providers {
    providers: Vec<ProviderEntry>,
}

#[derive(Serialize, ToSchema)]
#[schema(description = "Long texts are cut. Live data is null when it is not available.")]
pub(super) struct Overview {
    #[serde(flatten)]
    status: AppStatus,
    monobox_version: &'static str,
    system_proxy: Option<AppliedProxy>,
    /// Problems with the system proxy or system DNS that still last.
    problems: Vec<Problem>,
    traffic: Option<Traffic>,
    mode: Option<Mode>,
    groups: Option<Vec<GroupSummary>>,
    providers: Option<Vec<ProviderSummary>>,
    recent_errors: Vec<LogLine>,
}

#[utoipa::path(get, path = "/status", summary = "State of the helper and the core", responses((status = 200, body = AppStatus)))]
pub(super) async fn status(State(api): State<Api>) -> Json<AppStatus> {
    Json(app_status(&api.sources.now(), true))
}

#[utoipa::path(get, path = "/snapshot", summary = "Overview of the current state", responses((status = 200, body = Overview)))]
pub(super) async fn snapshot(State(api): State<Api>) -> Json<Overview> {
    let sources = &*api.sources;
    let now = sources.now();
    let runtime = now.snapshot(|_| true, |s| {
        let mode = s.received.modes.then(|| mode_of(s.modes.as_ref()));
        let groups = s.received.groups.then(|| s.groups.iter().map(|group| group_summary(s, group)).collect());
        let providers = s.received.providers.then(|| s.providers.iter().map(|provider| provider_summary(provider, clip)).collect());
        (mode, groups, providers)
    });
    let (mode, groups, providers) = runtime.unwrap_or_default();
    Json(Overview {
        status: app_status(&now, false),
        monobox_version: env!("CARGO_PKG_VERSION"),
        system_proxy: sources.system_proxy.borrow().as_ref().map(|state| AppliedProxy { applied: state.applied.clone() }),
        problems: problems(sources, &[Switch::SystemProxy, Switch::Tun], clip),
        traffic: now.traffic().ok(),
        mode,
        groups,
        providers,
        recent_errors: recent_errors(&now),
    })
}

#[utoipa::path(get, path = "/traffic", summary = "Rates, totals, connections and memory", responses((status = 200, body = Traffic)))]
pub(super) async fn traffic(State(api): State<Api>) -> Result<Json<Traffic>, Failure> {
    api.sources.now().traffic().map(Json)
}

#[utoipa::path(get, path = "/outbounds", summary = "All outbounds, including groups and provider nodes", responses((status = 200, body = Outbounds)))]
pub(super) async fn outbounds(State(api): State<Api>) -> Result<Json<Outbounds>, Failure> {
    let outbounds = api.sources.now().snapshot(|received| received.outbounds, |s| outbounds_of(s, &s.outbounds))?;
    Ok(Json(Outbounds { outbounds }))
}

#[utoipa::path(get, path = "/groups", summary = "Groups with their members", responses((status = 200, body = Groups)))]
pub(super) async fn groups(State(api): State<Api>) -> Result<Json<Groups>, Failure> {
    let groups = api.sources.now().snapshot(|received| received.groups, |s| s.groups.iter().map(|group| group_details(s, group)).collect())?;
    Ok(Json(Groups { groups }))
}

#[utoipa::path(get, path = "/groups/{tag}", summary = "One group", params(("tag" = String, Path)), responses((status = 200, body = GroupDetails)))]
pub(super) async fn group(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<GroupDetails>, Failure> {
    let Path(tag) = path?;
    let group = api.sources.now().snapshot(|received| received.groups, |s| s.groups.iter().find(|group| group.tag == tag).map(|group| group_details(s, group)))?;
    group.map(Json).ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, format!("no such group: {tag}")))
}

#[utoipa::path(get, path = "/mode", summary = "Clash modes", responses((status = 200, body = Mode)))]
pub(super) async fn mode(State(api): State<Api>) -> Result<Json<Mode>, Failure> {
    api.sources.now().snapshot(|received| received.modes, |s| mode_of(s.modes.as_ref())).map(Json)
}

#[utoipa::path(get, path = "/providers", summary = "Providers of the running configuration", responses((status = 200, body = Providers)))]
pub(super) async fn providers(State(api): State<Api>) -> Result<Json<Providers>, Failure> {
    let providers = api.sources.now().snapshot(|received| received.providers, |s| s.providers.iter().map(provider_entry).collect())?;
    Ok(Json(Providers { providers }))
}

#[utoipa::path(get, path = "/providers/{tag}", summary = "One provider with its nodes", params(("tag" = String, Path)), responses((status = 200, body = ProviderDetails)))]
pub(super) async fn provider(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<ProviderDetails>, Failure> {
    let Path(tag) = path?;
    let provider = api.sources.now().snapshot(|received| received.providers, |s| {
        let provider = s.providers.iter().find(|provider| provider.tag == tag)?;
        Some(ProviderDetails { provider: provider_entry(provider), nodes: outbounds_of(s, &provider.items) })
    })?;
    provider.map(Json).ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, format!("no such provider: {tag}")))
}

fn helper_state(connection: &Connection) -> HelperState {
    match connection {
        Connection::Connecting => HelperState::Connecting,
        Connection::EndpointMissing => HelperState::NotInstalled,
        Connection::Unreachable(_) => HelperState::Unreachable,
        Connection::Mismatch => HelperState::VersionMismatch,
        Connection::Connected { .. } => HelperState::Connected,
    }
}

fn core_state(status: &proto::Status) -> CoreState {
    status.state().into()
}

fn app_status(now: &Now, with_output: bool) -> AppStatus {
    let error = match &now.connection {
        Connection::Unreachable(error) => Some(error.clone()),
        _ => None,
    };
    let core = now.status().ok().map(|status| {
        let started_at = now.read(&now.sources.snapshot, |s| (s.session, s.started_at)).ok();
        core_status(status, started_at, with_output)
    });
    AppStatus { helper: HelperStatus { state: helper_state(&now.connection), error }, core }
}

fn core_status(status: &proto::Status, started_at: Option<i64>, with_output: bool) -> CoreStatus {
    let present = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    CoreStatus {
        state: core_state(status),
        version: present(&status.core_version),
        pid: (status.pid != 0).then_some(status.pid),
        invocation_id: (status.invocation_id != 0).then_some(status.invocation_id),
        profile_id: present(&status.profile_id),
        started_at_ms: started_at,
        uptime_ms: started_at.map(|at| (now_ms() - at).max(0)),
        listen: status.api.as_ref().zip(status.overrides.as_ref()).map(|(api, overrides)| Listeners {
            proxy: Listener { port: overrides.proxy_port, allow_lan: overrides.allow_lan },
            api: Listener { port: api.port, allow_lan: overrides.api_allow_lan },
        }),
        tun: status.tun.as_ref().map(|tun| TunStatus { address: tun.address.clone(), dns_mode: tun.dns_mode().into(), dns_address: tun.dns_address.clone() }),
        failure: (status.state() == proto::CoreState::Failed).then(|| CoreFailure {
            reason: status.failure_reason().into(),
            message: if with_output { status.last_error.clone() } else { clip(&status.last_error) },
            unavailable_ports: status
                .unavailable_ports
                .iter()
                .map(|port| UnavailablePort { kind: port.kind().into(), port: port.port, suggested_port: port.suggested })
                .collect(),
        }),
        last_exit: status.last_exit.as_ref().map(|exit| CoreExit { code: exit.code, signal: exit.signal, output: with_output.then(|| exit.process_output_excerpt.clone()) }),
    }
}

pub(super) fn problems(sources: &Sources, switches: &[Switch], text: fn(&str) -> String) -> Vec<Problem> {
    let mut events = Events::default();
    events.set_helper(sources.events.borrow().as_ref());
    events.set_local(&sources.local_events.borrow());
    switches.iter().flat_map(|switch| events.problems(*switch).into_events()).map(|event| {
        let (kind, operation) = match event.event.kind {
            EventKind::CoreExitedUnexpectedly => (ProblemKind::CoreExitedUnexpectedly, None),
            EventKind::HelperExitedUnexpectedly => (ProblemKind::HelperExitedUnexpectedly, None),
            EventKind::SystemProxyOverwritten => (ProblemKind::SystemProxyOverwritten, None),
            EventKind::SystemProxyFailed(operation) => (ProblemKind::SystemProxyFailed, Some(operation)),
            EventKind::SystemDnsFailed(operation) => (ProblemKind::SystemDnsFailed, Some(operation)),
        };
        Problem { kind, operation: operation.map(Operation::from), since_ms: event.event.start_time_ms, services: event.event.services.clone(), detail: text(&event.event.detail) }
    })
    .collect()
}

fn recent_errors(now: &Now) -> Vec<LogLine> {
    let summary = |lines: &VecDeque<Arc<Line>>, spawn_time_ms| {
        records::latest_errors(lines, SUMMARY_ERRORS)
            .into_iter()
            .map(|line| LogLine::new(line, clip(&line.text), spawn_time_ms))
            .collect()
    };
    now.logs(|logs| summary(logs.lines(), logs.spawn_time_ms))
        .or_else(|_| now.startup(|log, spawn_time_ms| summary(log.lines(), spawn_time_ms)))
        .unwrap_or_default()
}

fn outbounds_of(snapshot: &Snapshot, items: &[Item]) -> Vec<Outbound> {
    items.iter().map(|item| Outbound { tag: item.tag.clone(), kind: item.kind.clone(), delay_ms: effective_item_delay(snapshot, item) }).collect()
}

fn group_summary(snapshot: &Snapshot, group: &Group) -> GroupSummary {
    GroupSummary {
        tag: group.tag.clone(),
        kind: group.kind.clone(),
        selected: (!group.selected.is_empty()).then(|| group.selected.clone()),
        delay_ms: group_delay(snapshot, group),
    }
}

fn group_details(snapshot: &Snapshot, group: &Group) -> GroupDetails {
    GroupDetails { summary: group_summary(snapshot, group), selectable: group.selectable, members: outbounds_of(snapshot, &group.items) }
}

fn mode_of(modes: Option<&Modes>) -> Mode {
    Mode { current: modes.map(|modes| modes.current.clone()), available: modes.map(|modes| modes.list.clone()).unwrap_or_default() }
}

fn provider_summary(provider: &Provider, text: fn(&str) -> String) -> ProviderSummary {
    ProviderSummary {
        tag: provider.tag.clone(),
        updated_at_ms: provider.updated_at,
        updating: provider.updating,
        error: provider.error.as_deref().map(text),
        node_count: provider.items.len(),
    }
}

fn provider_entry(provider: &Provider) -> ProviderEntry {
    ProviderEntry { summary: provider_summary(provider, str::to_owned), subscription: provider.subscription.as_ref().map(Subscription::from) }
}

impl From<&SubscriptionInfo> for Subscription {
    fn from(info: &SubscriptionInfo) -> Self {
        Self { upload_bytes: info.upload, download_bytes: info.download, quota_bytes: info.quota_bytes, expires_at_ms: info.expire_time_ms }
    }
}

fn clip(text: &str) -> String {
    match text.char_indices().nth(SUMMARY_TEXT_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}
