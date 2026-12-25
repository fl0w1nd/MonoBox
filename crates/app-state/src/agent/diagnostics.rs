use std::num::{NonZeroU16, NonZeroU64};
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tonic::Code;
use utoipa::{IntoParams, ToSchema};

use super::Request;
use super::api::{Api, DEFAULT_LIMIT, Failure};
use super::changes::{Object, failed};
use super::spec;
use crate::core::SessionId;
use crate::core::dns::{self, Entry, Filter, History, Method, Period, Status, Storage};
use crate::diagnostics::{Check, Diagnosis, Outcome, Reading, queried_domain};
use crate::{Error, ErrorKind};

pub(super) const MAX_LIMIT: usize = 200;

#[derive(Serialize, ToSchema)]
struct UplinkDetails {
    interface: String,
    ipv4: Option<String>,
    ipv6: Option<String>,
    gateway: String,
    dns: Vec<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum CheckStatus {
    Ok,
    Timeout,
    Failed,
    SignInRequired,
    CoreNotRunning,
    Unavailable,
    NoNetwork,
    NotApplicable,
}

#[derive(Serialize, ToSchema)]
struct NetworkCheck {
    /// Unavailable: the state of the core is unknown or changing.
    status: CheckStatus,
    delay_ms: Option<f64>,
}

#[derive(Serialize, ToSchema)]
struct NetworkChecks {
    gateway: NetworkCheck,
    /// Through the system DNS.
    dns: NetworkCheck,
    /// Past TUN and the system proxy.
    direct: NetworkCheck,
    /// Through the local proxy.
    proxy: NetworkCheck,
}

#[derive(Serialize, ToSchema)]
pub(super) struct NetworkReport {
    uplink: Option<UplinkDetails>,
    system_dns: Vec<String>,
    checks: NetworkChecks,
}

#[utoipa::path(
    post,
    path = "/diagnostics/network",
    summary = "Diagnose the network of the computer",
    description = "Works without a running core. Takes up to about 20 seconds.",
    operation_id = "diagnose_network",
    responses((status = 200, body = NetworkReport))
)]
pub(super) async fn network(State(api): State<Api>) -> Result<Json<NetworkReport>, Failure> {
    let (reply, started) = oneshot::channel();
    let _ = api.sources.requests.send(Request::Diagnose { reply });
    let diagnosis = started.await.map_err(|_| Failure::unavailable("MonoBox is quitting"))?.ended(|d| !d.checking).await;
    report(&diagnosis).map(Json).ok_or_else(|| Failure::internal("the network diagnosis did not finish"))
}

fn report(diagnosis: &Diagnosis) -> Option<NetworkReport> {
    let Reading { system, .. } = diagnosis.reading.as_ref()?;
    let check = |check| diagnosis.checks.get(check).map(NetworkCheck::from);
    Some(NetworkReport {
        uplink: system.uplink.as_ref().map(|uplink| UplinkDetails {
            interface: uplink.label.clone(),
            ipv4: uplink.ipv4.map(|ip| ip.to_string()),
            ipv6: uplink.ipv6.map(|ip| ip.to_string()),
            gateway: uplink.gateway.to_string(),
            dns: uplink.dns.iter().map(ToString::to_string).collect(),
        }),
        system_dns: system.dns.iter().map(ToString::to_string).collect(),
        checks: NetworkChecks { gateway: check(Check::Gateway)?, dns: check(Check::Dns)?, direct: check(Check::Direct)?, proxy: check(Check::Proxy)? },
    })
}

impl From<Outcome> for NetworkCheck {
    fn from(outcome: Outcome) -> Self {
        let status = match outcome {
            Outcome::Delay(_) => CheckStatus::Ok,
            Outcome::Timeout => CheckStatus::Timeout,
            Outcome::Failed => CheckStatus::Failed,
            Outcome::SignInRequired => CheckStatus::SignInRequired,
            Outcome::CoreStopped => CheckStatus::CoreNotRunning,
            Outcome::Unavailable => CheckStatus::Unavailable,
            Outcome::NoNetwork => CheckStatus::NoNetwork,
            Outcome::NotApplicable => CheckStatus::NotApplicable,
        };
        Self { status, delay_ms: outcome.delay().map(millis) }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DnsQuestion)]
pub(super) struct Question {
    domain: String,
    /// One type, such as AAAA.
    #[serde(default = "address")]
    query_type: String,
}

fn address() -> String {
    "A".into()
}

#[utoipa::path(
    post,
    path = "/diagnostics/dns",
    summary = "Resolve a domain through the running core",
    description = "By its rules, cache and upstreams, whether or not queries are recorded. Failures of the resolution are results with status 200. The query has no process, source or inbound for rules to match. A `direct` outbound may resolve the domain of a connection differently: its `domain_resolver`, or else `route.default_domain_resolver`, skips the DNS rules.",
    operation_id = "query_dns",
    request_body = Question,
    responses((status = 200, body = DnsEntry))
)]
pub(super) async fn query(State(api): State<Api>, body: Result<Json<Object<Question>>, JsonRejection>) -> Result<Json<DnsEntry>, Failure> {
    let Json(Object(Question { domain, query_type })) = body?;
    let domain = queried_domain(&domain).map_err(failed)?;
    if query_type.is_empty() {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "query_type is empty"));
    }
    let (session, ()) = api.sources.now().control(|_| true, |_| ())?;
    let query = api.sources.core.query_dns(session, domain, query_type).ended(|q| !q.running).await;
    let entry = query.answer.unwrap_or_else(|| Err(ErrorKind::Superseded.into())).map_err(not_queried)?;
    Ok(Json(entry.into()))
}

fn not_queried(error: Error) -> Failure {
    match error.kind() {
        ErrorKind::CoreStatus(Code::InvalidArgument) => Failure::new(StatusCode::BAD_REQUEST, error.to_string()),
        _ => failed(error),
    }
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct HistoryQuery {
    /// Part of the domain, source, process, destination or answers.
    #[serde(default)]
    search: String,
    /// One type, such as AAAA.
    query_type: Option<String>,
    #[param(inline)]
    status: Option<Status>,
    #[param(inline)]
    method: Option<Method>,
    /// The tag of a server that was asked.
    #[serde(default)]
    server: String,
    #[serde(default)]
    inbound: String,
    #[param(value_type = Option<u64>, minimum = 1)]
    since_ms: Option<NonZeroU64>,
    #[param(value_type = Option<u64>, minimum = 1)]
    until_ms: Option<NonZeroU64>,
    #[param(value_type = Option<u64>, minimum = 1)]
    before: Option<NonZeroU64>,
    #[param(schema_with = spec::history_limit, required = false)]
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

#[derive(Serialize, ToSchema)]
pub(super) struct DnsHistory {
    /// Entries can be renumbered in another launch.
    invocation_id: Option<u64>,
    /// Disabled: nothing is recorded. Persistent: entries can come from earlier launches and other profiles.
    storage: Storage,
    entries: Vec<DnsEntry>,
    /// Pass as before to read on, or null at the end.
    next_before: Option<u64>,
}

#[utoipa::path(get, path = "/dns/queries", summary = "Recorded DNS queries matching every condition", operation_id = "dns_history", params(HistoryQuery), responses((status = 200, body = DnsHistory)))]
pub(super) async fn queries(State(api): State<Api>, query: Result<Query<HistoryQuery>, QueryRejection>) -> Result<Json<DnsHistory>, Failure> {
    let Query(query) = query?;
    let (query_type, period, limit, before) = (query.query_type()?, query.period()?, query.limit()?, query.before.map(NonZeroU64::get));
    let HistoryQuery { search, status, method, server, inbound, .. } = query;
    let session = api.sources.now().snapshot(|_| true, |s| s.session)?;
    let filter = Filter { search, query_type, status, method, server, inbound };
    let History { storage, entries, next_before } = api.sources.core.dns_query_history(session, filter, period, before, limit).await.map_err(failed)?;
    Ok(Json(DnsHistory { invocation_id: session.map(SessionId::invocation_id), storage, entries: entries.into_iter().map(DnsEntry::from).collect(), next_before }))
}

#[derive(Serialize, ToSchema)]
struct DnsAnswer {
    #[serde(rename = "type")]
    kind: Option<String>,
    value: String,
}

#[derive(Serialize, ToSchema)]
struct DnsRule {
    index: i32,
    rule: Option<String>,
    action: String,
    action_type: String,
}

#[derive(Serialize, ToSchema)]
struct DnsUpstream {
    server: String,
    #[serde(rename = "type")]
    kind: String,
    address: Option<String>,
    /// The outbound configured for the server, not always the node that was used.
    detour: Option<String>,
    query_type: String,
    duration_ms: f64,
    rcode: Option<String>,
    answers: Vec<DnsAnswer>,
    error: Option<String>,
    rejected: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct DnsEntry {
    /// Null when the query is not recorded.
    id: Option<u64>,
    time_ms: i64,
    duration_ms: f64,
    method: Option<Method>,
    domain: String,
    /// Can name several types, as in A,AAAA.
    query_type: Option<String>,
    status: Option<Status>,
    cached: bool,
    optimistic: bool,
    /// An address condition of a rule rejected an answer. A query refused by a rule has the status rejected.
    rejected: bool,
    /// Can be a failure even with answers.
    rcode: Option<String>,
    answers: Vec<DnsAnswer>,
    /// Null without answers or when the core gives none.
    ttl_seconds: Option<u32>,
    error: Option<String>,
    rules: Vec<DnsRule>,
    /// Every exchange with an upstream and its own result.
    upstreams: Vec<DnsUpstream>,
    process: Option<String>,
    source: Option<String>,
    user: Option<String>,
    inbound: Option<String>,
    inbound_type: Option<String>,
    outbound: Option<String>,
    destination: Option<String>,
}

impl From<dns::Answer> for DnsAnswer {
    fn from(dns::Answer { kind, value }: dns::Answer) -> Self {
        Self { kind, value }
    }
}

impl From<dns::Rule> for DnsRule {
    fn from(dns::Rule { index, rule, action, action_type }: dns::Rule) -> Self {
        Self { index, rule: present(rule), action, action_type }
    }
}

impl From<dns::Upstream> for DnsUpstream {
    fn from(upstream: dns::Upstream) -> Self {
        Self {
            server: upstream.server,
            kind: upstream.kind,
            address: present(upstream.address),
            detour: present(upstream.detour),
            query_type: upstream.query_type,
            duration_ms: millis(upstream.duration),
            rcode: present(upstream.rcode),
            answers: upstream.answers.into_iter().map(DnsAnswer::from).collect(),
            error: present(upstream.error),
            rejected: upstream.rejected,
        }
    }
}

impl From<Entry> for DnsEntry {
    fn from(entry: Entry) -> Self {
        Self {
            id: (entry.id != 0).then_some(entry.id),
            time_ms: entry.time,
            duration_ms: millis(entry.duration),
            method: entry.method,
            domain: entry.domain,
            query_type: present(entry.query_type),
            status: entry.status,
            cached: entry.cached,
            optimistic: entry.optimistic,
            rejected: entry.rejected,
            rcode: present(entry.rcode),
            answers: entry.answers.into_iter().map(DnsAnswer::from).collect(),
            ttl_seconds: entry.ttl,
            error: present(entry.error),
            rules: entry.rules.into_iter().map(DnsRule::from).collect(),
            upstreams: entry.upstreams.into_iter().map(DnsUpstream::from).collect(),
            process: present(entry.process),
            source: present(entry.source),
            user: present(entry.user),
            inbound: present(entry.inbound),
            inbound_type: present(entry.inbound_type),
            outbound: present(entry.outbound),
            destination: present(entry.destination),
        }
    }
}

fn present(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn millis(duration: Duration) -> f64 {
    duration.as_micros() as f64 / 1000.
}
