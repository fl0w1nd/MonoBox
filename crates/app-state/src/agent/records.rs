use std::collections::VecDeque;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::api::{Api, DEFAULT_LIMIT, Failure};
use crate::core::connections::Connection;
use crate::core::logs::{self, Level, Line};

const DEFAULT_LINES: usize = 100;

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct ConnectionQuery {
    /// Part of the domain, or of the destination host without one.
    domain: Option<String>,
    /// Part of the process path or package name.
    process: Option<String>,
    #[param(inline)]
    network: Option<Network>,
    /// Part of the inbound tag or type.
    inbound: Option<String>,
    /// Part of the outbound tag or type, or of any tag in the chain.
    outbound: Option<String>,
    /// Part of the destination address and port.
    destination: Option<String>,
    /// Active by default.
    #[serde(default)]
    #[param(inline)]
    state: Activity,
    #[param(default = json!(DEFAULT_LIMIT))]
    limit: Option<usize>,
}

#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
enum Network {
    #[serde(alias = "TCP")]
    Tcp,
    #[serde(alias = "UDP")]
    Udp,
    #[serde(alias = "ICMP")]
    Icmp,
}

impl Network {
    fn name(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Icmp => "icmp",
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
enum Activity {
    #[default]
    Active,
    Closed,
    All,
}

impl ConnectionQuery {
    fn lowercased(self) -> Self {
        let lower = |text: Option<String>| text.map(|text| text.to_lowercase());
        Self {
            domain: lower(self.domain),
            process: lower(self.process),
            inbound: lower(self.inbound),
            outbound: lower(self.outbound),
            destination: lower(self.destination),
            ..self
        }
    }

    fn matches(&self, c: &Connection) -> bool {
        let state = match self.state {
            Activity::Active => c.is_active(),
            Activity::Closed => !c.is_active(),
            Activity::All => true,
        };
        let process = c.process.as_ref();
        state
            && self.network.is_none_or(|network| c.network == network.name())
            && contains(&self.domain, [c.host_name()])
            && contains(&self.destination, [c.destination.as_str()])
            && contains(&self.inbound, [c.inbound.as_str(), &c.inbound_type])
            && contains(&self.outbound, [c.outbound.as_str(), &c.outbound_type].into_iter().chain(c.chain.iter().map(String::as_str)))
            && contains(&self.process, process.into_iter().flat_map(|p| [p.path.as_str()].into_iter().chain(p.packages.iter().map(String::as_str))))
    }
}

fn contains<'a>(wanted: &Option<String>, fields: impl IntoIterator<Item = &'a str>) -> bool {
    wanted.as_ref().is_none_or(|wanted| fields.into_iter().any(|field| field.to_lowercase().contains(wanted)))
}

#[derive(Serialize, ToSchema)]
pub(super) struct ConnectionList {
    total: usize,
    connections: Vec<Connection>,
}

#[utoipa::path(get, path = "/connections", summary = "Connections matching every condition, newest first", description = "Connections that a route rule rejects are not listed. The log has them.", params(ConnectionQuery), responses((status = 200, body = ConnectionList)))]
pub(super) async fn connections(State(api): State<Api>, query: Result<Query<ConnectionQuery>, QueryRejection>) -> Result<Json<ConnectionList>, Failure> {
    let query = query?.0.lowercased();
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    let (total, connections) = api.sources.now().connections(|table| {
        let mut total = 0;
        let mut shown = Vec::new();
        for connection in table.iter().filter(|c| query.matches(c)) {
            total += 1;
            if shown.len() < limit {
                shown.push(connection.clone());
            }
        }
        (total, shown)
    })?;
    Ok(Json(ConnectionList { total, connections }))
}

#[utoipa::path(get, path = "/connections/{id}", summary = "One connection", params(("id" = String, Path)), responses((status = 200, body = Connection)))]
pub(super) async fn connection(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<Connection>, Failure> {
    let Path(id) = path?;
    let connection = api.sources.now().connections(|table| table.get(&id).cloned())?;
    connection.map(Json).ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, format!("no such connection: {id}")))
}

#[derive(Serialize, ToSchema)]
pub(super) struct LogLine {
    seq: u64,
    /// Null after a start that failed.
    time_ms: Option<i64>,
    elapsed_seconds: Option<u32>,
    level: Level,
    text: String,
}

impl LogLine {
    pub(super) fn new(line: &Line, text: String, spawn_time_ms: Option<i64>) -> Self {
        Self { seq: line.seq, time_ms: line.time_ms(spawn_time_ms), elapsed_seconds: line.elapsed, level: line.level, text }
    }
}

#[derive(Serialize, ToSchema)]
pub(super) struct LogPage {
    invocation_id: Option<u64>,
    total: usize,
    /// Pass as after to read on.
    next_after: Option<u64>,
    missed: bool,
    lines: Vec<LogLine>,
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct LogQuery {
    /// The lowest level to include.
    #[param(inline)]
    level: Option<Level>,
    /// Words separated by spaces, all of which must appear.
    keyword: Option<String>,
    /// Only lines after this seq. Without it, the latest lines.
    after: Option<u64>,
    #[param(default = json!(DEFAULT_LINES))]
    limit: Option<usize>,
}

#[utoipa::path(get, path = "/logs", summary = "Log of the running core, oldest line first", params(LogQuery), responses((status = 200, body = LogPage)))]
pub(super) async fn logs(State(api): State<Api>, query: Result<Query<LogQuery>, QueryRejection>) -> Result<Json<LogPage>, Failure> {
    let Query(query) = query?;
    api.sources.now().logs(|logs| {
        let invocation_id = logs.session.map(|session| session.invocation_id());
        page(invocation_id, logs.lines(), logs.next_seq(), logs.spawn_time_ms, query)
    })?
}

#[utoipa::path(
    get,
    path = "/logs/startup",
    summary = "Output of the core process until it was ready or failed",
    operation_id = "startup_log",
    description = "Numbered from zero in each launch. A start that fails before the process is created has none.",
    params(LogQuery),
    responses((status = 200, body = LogPage))
)]
pub(super) async fn startup(State(api): State<Api>, query: Result<Query<LogQuery>, QueryRejection>) -> Result<Json<LogPage>, Failure> {
    let Query(query) = query?;
    api.sources.now().startup(|log, spawn_time_ms| page(Some(log.invocation_id), log.lines(), log.written(), spawn_time_ms, query))?
}

fn page(invocation_id: Option<u64>, lines: &VecDeque<Arc<Line>>, next_seq: u64, spawn_time_ms: Option<i64>, query: LogQuery) -> Result<Json<LogPage>, Failure> {
    let after = query.after;
    if after.is_some_and(|after| after >= next_seq) {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "after is beyond the latest line"));
    }
    let limit = query.limit.unwrap_or(DEFAULT_LINES);
    let keyword = logs::Query::parse(query.keyword.as_deref().unwrap_or_default());
    let mut matched: Vec<&Arc<Line>> = lines
        .iter()
        .filter(|line| after.is_none_or(|after| line.seq > after) && query.level.is_none_or(|level| line.level >= level) && keyword.matches(&line.text))
        .collect();
    let total = matched.len();
    let mut next_after = next_seq.checked_sub(1);
    match after {
        None => drop(matched.drain(..total.saturating_sub(limit))),
        Some(after) if total > limit => {
            matched.truncate(limit);
            next_after = Some(matched.last().map_or(after, |line| line.seq));
        }
        Some(_) => {}
    }
    let missed = after.is_some_and(|after| lines.front().map_or(next_seq, |line| line.seq) > after + 1);
    let lines = matched.into_iter().map(|line| LogLine::new(line, line.text.to_string(), spawn_time_ms)).collect();
    Ok(Json(LogPage { invocation_id, total, next_after, missed, lines }))
}

pub(super) fn latest_errors(lines: &VecDeque<Arc<Line>>, count: usize) -> Vec<&Arc<Line>> {
    let mut errors: Vec<_> = lines.iter().rev().filter(|line| line.level >= Level::Error).take(count).collect();
    errors.reverse();
    errors
}
