use std::num::{NonZeroU16, NonZeroU64};
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tonic::Code;

use super::Request;
use super::api::{Api, DEFAULT_LIMIT, Failure};
use super::changes::{Object, failed};
use crate::core::SessionId;
use crate::core::dns::{Answer, Entry, Filter, History, Method, Period, Status};
use crate::diagnostics::{Check, Diagnosis, Outcome, Reading, queried_domain};
use crate::{Error, ErrorKind};

const MAX_LIMIT: usize = 200;

pub(super) async fn network(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    let (reply, started) = oneshot::channel();
    let _ = api.sources.requests.send(Request::Diagnose { reply });
    let diagnosis = started.await.map_err(|_| Failure::unavailable("MonoBox is quitting"))?.ended(|d| !d.checking).await;
    diagnosis_json(&diagnosis).map(Json).ok_or_else(|| Failure::internal("the network diagnosis did not finish"))
}

fn diagnosis_json(diagnosis: &Diagnosis) -> Option<Value> {
    let Reading { system, .. } = diagnosis.reading.as_ref()?;
    let check = |check| diagnosis.checks.get(check).map(check_json);
    Some(json!({
        "uplink": system.uplink.as_ref().map(|uplink| json!({
            "interface": uplink.label,
            "ipv4": uplink.ipv4,
            "ipv6": uplink.ipv6,
            "gateway": uplink.gateway,
            "dns": uplink.dns,
        })),
        "system_dns": system.dns,
        "checks": {
            "gateway": check(Check::Gateway)?,
            "dns": check(Check::Dns)?,
            "direct": check(Check::Direct)?,
            "proxy": check(Check::Proxy)?,
        },
    }))
}

fn check_json(outcome: Outcome) -> Value {
    let status = match outcome {
        Outcome::Delay(_) => "ok",
        Outcome::Timeout => "timeout",
        Outcome::Failed => "failed",
        Outcome::SignInRequired => "sign_in_required",
        Outcome::CoreStopped => "core_not_running",
        Outcome::Unavailable => "unavailable",
        Outcome::NoNetwork => "no_network",
        Outcome::NotApplicable => "not_applicable",
    };
    json!({ "status": status, "delay_ms": outcome.delay().map(millis) })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Question {
    domain: String,
    #[serde(default = "address")]
    query_type: String,
}

fn address() -> String {
    "A".into()
}

pub(super) async fn query(State(api): State<Api>, body: Result<Json<Object<Question>>, JsonRejection>) -> Result<Json<Value>, Failure> {
    let Json(Object(Question { domain, query_type })) = body?;
    let domain = queried_domain(&domain).map_err(failed)?;
    if query_type.is_empty() {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "query_type is empty"));
    }
    let (session, ()) = api.sources.now().control(|_| true, |_| ())?;
    let queries = api.sources.core.query_dns(session, domain, vec![query_type]).ended(|q| !q.running).await;
    let answered = queries.replies.into_iter().next().and_then(|reply| reply.result);
    match answered.unwrap_or_else(|| Err(queries.error.unwrap_or_else(|| ErrorKind::Superseded.into()))) {
        Ok(entry) => Ok(Json(entry_json(&entry))),
        Err(error) => Err(not_queried(error)),
    }
}

fn not_queried(error: Error) -> Failure {
    match error.kind() {
        ErrorKind::CoreStatus(Code::InvalidArgument) => Failure::new(StatusCode::BAD_REQUEST, error.to_string()),
        _ => failed(error),
    }
}

#[derive(Deserialize)]
pub(super) struct HistoryQuery {
    #[serde(default)]
    search: String,
    query_type: Option<String>,
    status: Option<Status>,
    method: Option<Method>,
    #[serde(default)]
    server: String,
    #[serde(default)]
    inbound: String,
    since_ms: Option<NonZeroU64>,
    until_ms: Option<NonZeroU64>,
    before: Option<NonZeroU64>,
    limit: Option<NonZeroU16>,
}

impl HistoryQuery {
    fn period(&self) -> Result<Period, Failure> {
        let at = |time: Option<NonZeroU64>| i64::try_from(time.map_or(0, NonZeroU64::get)).map_err(|_| Failure::new(StatusCode::BAD_REQUEST, "the time is out of range"));
        let (since, until) = (at(self.since_ms)?, at(self.until_ms)?);
        if until > 0 && since > until {
            return Err(Failure::new(StatusCode::BAD_REQUEST, "since_ms is after until_ms"));
        }
        Ok(Period::Past { since, until })
    }

    fn query_type(&self) -> Result<Option<String>, Failure> {
        match self.query_type.as_deref() {
            Some(name) if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => {
                Err(Failure::new(StatusCode::BAD_REQUEST, "query_type is not a single record type"))
            }
            name => Ok(name.map(str::to_owned)),
        }
    }

    fn limit(&self) -> Result<usize, Failure> {
        match self.limit.map_or(DEFAULT_LIMIT, |limit| limit.get().into()) {
            limit @ 1..=MAX_LIMIT => Ok(limit),
            _ => Err(Failure::new(StatusCode::BAD_REQUEST, format!("limit is over {MAX_LIMIT}"))),
        }
    }
}

pub(super) async fn queries(State(api): State<Api>, query: Result<Query<HistoryQuery>, QueryRejection>) -> Result<Json<Value>, Failure> {
    let Query(query) = query?;
    let (query_type, period, limit, before) = (query.query_type()?, query.period()?, query.limit()?, query.before.map(NonZeroU64::get));
    let HistoryQuery { search, status, method, server, inbound, .. } = query;
    let session = api.sources.now().snapshot(|_| true, |s| s.session)?;
    let filter = Filter { search, query_type, status, method, server, inbound };
    let History { storage, entries, next_before } = api.sources.core.dns_query_history(session, filter, period, before, limit).await.map_err(failed)?;
    Ok(Json(json!({
        "invocation_id": session.map(SessionId::invocation_id),
        "storage": storage,
        "entries": entries.iter().map(entry_json).collect::<Vec<_>>(),
        "next_before": next_before,
    })))
}

fn entry_json(entry: &Entry) -> Value {
    let rules = entry.rules.iter().map(|rule| json!({ "index": rule.index, "rule": present(&rule.rule), "action": rule.action, "action_type": rule.action_type }));
    let upstreams = entry.upstreams.iter().map(|upstream| {
        json!({
            "server": upstream.server,
            "type": upstream.kind,
            "address": present(&upstream.address),
            "detour": present(&upstream.detour),
            "query_type": upstream.query_type,
            "duration_ms": millis(upstream.duration),
            "rcode": present(&upstream.rcode),
            "answers": answers_json(&upstream.answers),
            "error": present(&upstream.error),
            "rejected": upstream.rejected,
        })
    });
    json!({
        "id": (entry.id != 0).then_some(entry.id),
        "time_ms": entry.time,
        "duration_ms": millis(entry.duration),
        "method": entry.method,
        "domain": entry.domain,
        "query_type": present(&entry.query_type),
        "status": entry.status,
        "cached": entry.cached,
        "optimistic": entry.optimistic,
        "rejected": entry.rejected,
        "rcode": present(&entry.rcode),
        "answers": answers_json(&entry.answers),
        "ttl_seconds": entry.answers.iter().any(|answer| answer.kind.is_some()).then_some(entry.ttl),
        "error": present(&entry.error),
        "rules": rules.collect::<Vec<_>>(),
        "upstreams": upstreams.collect::<Vec<_>>(),
        "process": present(&entry.process),
        "source": present(&entry.source),
        "user": present(&entry.user),
        "inbound": present(&entry.inbound),
        "inbound_type": present(&entry.inbound_type),
        "outbound": present(&entry.outbound),
        "destination": present(&entry.destination),
    })
}

fn answers_json(answers: &[Answer]) -> Vec<Value> {
    answers.iter().map(|answer| json!({ "type": answer.kind, "value": answer.value })).collect()
}

fn present(text: &str) -> Option<&str> {
    (!text.is_empty()).then_some(text)
}

fn millis(duration: Duration) -> f64 {
    duration.as_micros() as f64 / 1000.
}
