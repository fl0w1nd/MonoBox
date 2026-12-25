use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use helper_api::proto::{self, CoreState, FailureReason, SystemProxyState};
use lifecycle::events::EventKind;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::api::{Api, Failure};
use super::{Request, records};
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
            CoreState::Running => self.snapshot(received, |s| (s.session, read(s))),
            CoreState::CheckingConfig | CoreState::Starting | CoreState::Replacing | CoreState::Stopping => {
                Err(Failure::new(StatusCode::CONFLICT, format!("the core is changing ({})", core_state(status))))
            }
            CoreState::Stopped | CoreState::Failed => Err(Failure::unavailable(format!("the core is not running ({})", core_state(status)))),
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
            CoreState::Starting => true,
            CoreState::Failed => matches!(status.failure_reason(), FailureReason::StartFailed | FailureReason::ExitedUnexpectedly),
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

pub(super) async fn status(State(api): State<Api>) -> Json<Value> {
    Json(status_json(&api.sources.now(), true))
}

pub(super) async fn snapshot(State(api): State<Api>) -> Json<Value> {
    let sources = &*api.sources;
    let now = sources.now();
    let runtime = now.snapshot(|_| true, |s| {
        let mode = s.received.modes.then(|| mode_json(s.modes.as_ref()));
        let groups = s.received.groups.then(|| s.groups.iter().map(|group| group_summary(s, group)).collect::<Vec<_>>());
        let providers = s.received.providers.then(|| s.providers.iter().map(provider_summary).collect::<Vec<_>>());
        (mode, groups, providers)
    });
    let (mode, groups, providers) = runtime.unwrap_or_default();
    let mut body = status_json(&now, false);
    let summary = json!({
        "monobox_version": env!("CARGO_PKG_VERSION"),
        "system_proxy": sources.system_proxy.borrow().as_ref().map(|state| json!({ "applied": state.applied })),
        "problems": problems(sources, &[Switch::SystemProxy, Switch::Tun], clip),
        "traffic": now.traffic().ok(),
        "mode": mode,
        "groups": groups,
        "providers": providers,
        "recent_errors": recent_errors(&now),
    });
    merge(&mut body, summary);
    Json(body)
}

pub(super) async fn traffic(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    Ok(Json(json!(api.sources.now().traffic()?)))
}

pub(super) async fn outbounds(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    let outbounds = api.sources.now().snapshot(|received| received.outbounds, |s| items_json(s, &s.outbounds))?;
    Ok(Json(json!({ "outbounds": outbounds })))
}

pub(super) async fn groups(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    let groups: Vec<Value> = api.sources.now().snapshot(|received| received.groups, |s| s.groups.iter().map(|group| group_json(s, group)).collect())?;
    Ok(Json(json!({ "groups": groups })))
}

pub(super) async fn group(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<Value>, Failure> {
    let Path(tag) = path?;
    let group = api.sources.now().snapshot(|received| received.groups, |s| s.groups.iter().find(|group| group.tag == tag).map(|group| group_json(s, group)))?;
    group.map(Json).ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, format!("no such group: {tag}")))
}

pub(super) async fn mode(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    Ok(Json(api.sources.now().snapshot(|received| received.modes, |s| mode_json(s.modes.as_ref()))?))
}

pub(super) async fn providers(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    let providers: Vec<Value> = api.sources.now().snapshot(|received| received.providers, |s| s.providers.iter().map(provider_json).collect())?;
    Ok(Json(json!({ "providers": providers })))
}

pub(super) async fn provider(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<Value>, Failure> {
    let Path(tag) = path?;
    let provider = api.sources.now().snapshot(|received| received.providers, |s| {
        s.providers.iter().find(|provider| provider.tag == tag).map(|provider| {
            let mut body = provider_json(provider);
            merge(&mut body, json!({ "nodes": items_json(s, &provider.items) }));
            body
        })
    })?;
    provider.map(Json).ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, format!("no such provider: {tag}")))
}

pub(super) fn merge(body: &mut Value, more: Value) {
    if let (Value::Object(body), Value::Object(more)) = (body, more) {
        body.extend(more);
    }
}

fn helper_state(connection: &Connection) -> &'static str {
    match connection {
        Connection::Connecting => "connecting",
        Connection::EndpointMissing => "not_installed",
        Connection::Unreachable(_) => "unreachable",
        Connection::Mismatch => "version_mismatch",
        Connection::Connected { .. } => "connected",
    }
}

fn core_state(status: &proto::Status) -> String {
    enum_name(status.state().as_str_name(), "CORE_STATE_")
}

fn enum_name(name: &str, prefix: &str) -> String {
    name.trim_start_matches(prefix).to_lowercase()
}

fn status_json(now: &Now, with_output: bool) -> Value {
    let error = match &now.connection {
        Connection::Unreachable(error) => Some(error),
        _ => None,
    };
    let core = now.status().ok().map(|status| {
        let started_at = now.read(&now.sources.snapshot, |s| (s.session, s.started_at)).ok();
        core_json(status, started_at, with_output)
    });
    json!({ "helper": { "state": helper_state(&now.connection), "error": error }, "core": core })
}

fn core_json(status: &proto::Status, started_at: Option<i64>, with_output: bool) -> Value {
    let text = |text: &str| if with_output { text.to_owned() } else { clip(text) };
    let present = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    let listen = status.api.as_ref().zip(status.overrides.as_ref()).map(|(api, overrides)| {
        json!({
            "proxy": { "port": overrides.proxy_port, "allow_lan": overrides.allow_lan },
            "api": { "port": api.port, "allow_lan": overrides.api_allow_lan },
        })
    });
    let tun = status.tun.as_ref().map(|tun| {
        json!({ "address": tun.address, "dns_mode": enum_name(tun.dns_mode().as_str_name(), "DNS_MODE_"), "dns_address": tun.dns_address })
    });
    let failure = (status.state() == CoreState::Failed).then(|| {
        let ports = status.unavailable_ports.iter().map(|port| {
            json!({ "kind": enum_name(port.kind().as_str_name(), "PORT_KIND_"), "port": port.port, "suggested_port": port.suggested })
        });
        json!({
            "reason": enum_name(status.failure_reason().as_str_name(), "FAILURE_REASON_"),
            "message": text(&status.last_error),
            "unavailable_ports": ports.collect::<Vec<_>>(),
        })
    });
    let last_exit = status.last_exit.as_ref().map(|exit| {
        let mut body = json!({ "code": exit.code, "signal": exit.signal });
        if with_output {
            merge(&mut body, json!({ "output": exit.process_output_excerpt }));
        }
        body
    });
    json!({
        "state": core_state(status),
        "version": present(&status.core_version),
        "pid": (status.pid != 0).then_some(status.pid),
        "invocation_id": (status.invocation_id != 0).then_some(status.invocation_id),
        "profile_id": present(&status.profile_id),
        "started_at_ms": started_at,
        "uptime_ms": started_at.map(|at| (now_ms() - at).max(0)),
        "listen": listen,
        "tun": tun,
        "failure": failure,
        "last_exit": last_exit,
    })
}

pub(super) fn problems(sources: &Sources, switches: &[Switch], text: fn(&str) -> String) -> Vec<Value> {
    let mut events = Events::default();
    events.set_helper(sources.events.borrow().as_ref());
    events.set_local(&sources.local_events.borrow());
    switches.iter().flat_map(|switch| events.problems(*switch).into_events()).map(|event| {
        let (kind, operation) = match event.event.kind {
            EventKind::CoreExitedUnexpectedly => ("core_exited_unexpectedly", None),
            EventKind::HelperExitedUnexpectedly => ("helper_exited_unexpectedly", None),
            EventKind::SystemProxyOverwritten => ("system_proxy_overwritten", None),
            EventKind::SystemProxyFailed(operation) => ("system_proxy_failed", Some(operation)),
            EventKind::SystemDnsFailed(operation) => ("system_dns_failed", Some(operation)),
        };
        json!({
            "kind": kind,
            "operation": operation,
            "since_ms": event.event.start_time_ms,
            "services": event.event.services,
            "detail": text(&event.event.detail),
        })
    })
    .collect()
}

fn recent_errors(now: &Now) -> Vec<Value> {
    let summary = |lines: &VecDeque<Arc<Line>>, spawn_time_ms| {
        records::latest_errors(lines, SUMMARY_ERRORS)
            .into_iter()
            .map(|line| records::line_json(line, &clip(&line.text), spawn_time_ms))
            .collect()
    };
    now.logs(|logs| summary(logs.lines(), logs.spawn_time_ms))
        .or_else(|_| now.startup(|log, spawn_time_ms| summary(log.lines(), spawn_time_ms)))
        .unwrap_or_default()
}

fn items_json(snapshot: &Snapshot, items: &[Item]) -> Vec<Value> {
    items.iter().map(|item| json!({ "tag": item.tag, "type": item.kind, "delay_ms": effective_item_delay(snapshot, item) })).collect()
}

fn group_summary(snapshot: &Snapshot, group: &Group) -> Value {
    json!({
        "tag": group.tag,
        "type": group.kind,
        "selected": (!group.selected.is_empty()).then_some(&group.selected),
        "delay_ms": group_delay(snapshot, group),
    })
}

fn group_json(snapshot: &Snapshot, group: &Group) -> Value {
    let mut body = group_summary(snapshot, group);
    merge(&mut body, json!({ "selectable": group.selectable, "members": items_json(snapshot, &group.items) }));
    body
}

fn mode_json(modes: Option<&Modes>) -> Value {
    json!({ "current": modes.map(|modes| &modes.current), "available": modes.map_or(&[][..], |modes| &modes.list) })
}

fn provider_summary(provider: &Provider) -> Value {
    json!({
        "tag": provider.tag,
        "updated_at_ms": provider.updated_at,
        "updating": provider.updating,
        "error": provider.error.as_deref().map(clip),
        "node_count": provider.items.len(),
    })
}

fn provider_json(provider: &Provider) -> Value {
    let mut body = provider_summary(provider);
    merge(&mut body, json!({ "error": provider.error, "subscription": provider.subscription.as_ref().map(subscription_json) }));
    body
}

pub(super) fn subscription_json(info: &SubscriptionInfo) -> Value {
    json!({
        "upload_bytes": info.upload,
        "download_bytes": info.download,
        "quota_bytes": info.quota_bytes,
        "expires_at_ms": info.expire_time_ms,
    })
}

fn clip(text: &str) -> String {
    match text.char_indices().nth(SUMMARY_TEXT_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}
