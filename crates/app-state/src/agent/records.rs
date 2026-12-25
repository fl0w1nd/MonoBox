use std::collections::VecDeque;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::api::{Api, DEFAULT_LIMIT, Failure};
use crate::core::connections::Connection;
use crate::core::logs::{self, Level, Line};

const DEFAULT_LINES: usize = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ConnectionQuery {
    domain: Option<String>,
    process: Option<String>,
    network: Option<Network>,
    inbound: Option<String>,
    outbound: Option<String>,
    destination: Option<String>,
    #[serde(default)]
    state: Activity,
    limit: Option<usize>,
}

#[derive(Clone, Copy, Deserialize)]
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

#[derive(Clone, Copy, Default, Deserialize)]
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

pub(super) async fn connections(State(api): State<Api>, query: Result<Query<ConnectionQuery>, QueryRejection>) -> Result<Json<Value>, Failure> {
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
    Ok(Json(json!({ "total": total, "connections": connections })))
}

pub(super) async fn connection(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<Connection>, Failure> {
    let Path(id) = path?;
    let connection = api.sources.now().connections(|table| table.get(&id).cloned())?;
    connection.map(Json).ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, format!("no such connection: {id}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LogQuery {
    level: Option<Level>,
    keyword: Option<String>,
    after: Option<u64>,
    limit: Option<usize>,
}

pub(super) async fn logs(State(api): State<Api>, query: Result<Query<LogQuery>, QueryRejection>) -> Result<Json<Value>, Failure> {
    let Query(query) = query?;
    api.sources.now().logs(|logs| {
        let invocation_id = logs.session.map(|session| session.invocation_id());
        page(invocation_id, logs.lines(), logs.next_seq(), logs.spawn_time_ms, query)
    })?
}

pub(super) async fn startup(State(api): State<Api>, query: Result<Query<LogQuery>, QueryRejection>) -> Result<Json<Value>, Failure> {
    let Query(query) = query?;
    api.sources.now().startup(|log, spawn_time_ms| page(Some(log.invocation_id), log.lines(), log.written(), spawn_time_ms, query))?
}

fn page(invocation_id: Option<u64>, lines: &VecDeque<Arc<Line>>, next_seq: u64, spawn_time_ms: Option<i64>, query: LogQuery) -> Result<Json<Value>, Failure> {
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
    Ok(Json(json!({
        "invocation_id": invocation_id,
        "total": total,
        "next_after": next_after,
        "missed": missed,
        "lines": matched.into_iter().map(|line| line_json(line, &line.text, spawn_time_ms)).collect::<Vec<_>>(),
    })))
}

pub(super) fn latest_errors(lines: &VecDeque<Arc<Line>>, count: usize) -> Vec<&Arc<Line>> {
    let mut errors: Vec<_> = lines.iter().rev().filter(|line| line.level >= Level::Error).take(count).collect();
    errors.reverse();
    errors
}

pub(super) fn line_json(line: &Line, text: &str, spawn_time_ms: Option<i64>) -> Value {
    json!({ "seq": line.seq, "time_ms": line.time_ms(spawn_time_ms), "elapsed_seconds": line.elapsed, "level": line.level, "text": text })
}
