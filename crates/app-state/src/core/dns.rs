use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use core_client::{ExtendedClient, proto};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};
use tokio_stream::StreamExt;
use utoipa::ToSchema;

use super::{Core, Ends, Live, RETRY, SessionId};
use crate::Error;

pub const QUERY: &str = "dns_query";

const PAGE: usize = 200;
const CAPACITY: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = DnsStatus)]
pub enum Status {
    Upstream,
    Cached,
    Optimistic,
    FakeIp,
    Rejected,
    Predefined,
    Strategy,
    Local,
    Error,
}

impl Status {
    pub const ALL: [Self; 9] = [
        Self::Upstream,
        Self::Cached,
        Self::Optimistic,
        Self::FakeIp,
        Self::Rejected,
        Self::Predefined,
        Self::Strategy,
        Self::Local,
        Self::Error,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Upstream => "upstream",
            Self::Cached => "cached",
            Self::Optimistic => "optimistic",
            Self::FakeIp => "fakeip",
            Self::Rejected => "rejected",
            Self::Predefined => "predefined",
            Self::Strategy => "strategy",
            Self::Local => "local",
            Self::Error => "error",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Upstream => "上游应答",
            Self::Cached => "缓存",
            Self::Optimistic => "乐观缓存",
            Self::FakeIp => "FakeIP",
            Self::Rejected => "规则拒绝",
            Self::Predefined => "预定义应答",
            Self::Strategy => "解析策略排除",
            Self::Local => "核心应答",
            Self::Error => "失败",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = DnsMethod)]
pub enum Method {
    Exchange,
    Lookup,
    Background,
}

impl Method {
    pub const ALL: [Self; 3] = [Self::Exchange, Self::Lookup, Self::Background];

    fn id(self) -> &'static str {
        match self {
            Self::Exchange => "exchange",
            Self::Lookup => "lookup",
            Self::Background => "background",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Exchange => "DNS 交换",
            Self::Lookup => "内部解析",
            Self::Background => "后台刷新",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub kind: Option<String>,
    pub value: String,
}

impl Answer {
    fn parse(text: String) -> Self {
        match text.split_once(' ') {
            Some((kind, value)) => Self { kind: Some(kind.to_owned()), value: value.to_owned() },
            None => Self { kind: None, value: text },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub index: i32,
    pub rule: String,
    pub action: String,
    pub action_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    pub server: String,
    pub kind: String,
    pub address: String,
    pub detour: String,
    pub query_type: String,
    pub duration: Duration,
    pub rcode: String,
    pub answers: Vec<Answer>,
    pub error: String,
    pub rejected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Answered,
    NoRecords,
    Rcode(String),
    Rejected,
    TimedOut,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub time: i64,
    pub duration: Duration,
    pub method: Option<Method>,
    pub domain: String,
    pub query_type: String,
    pub inbound: String,
    pub inbound_type: String,
    pub source: String,
    pub user: String,
    pub process: String,
    pub outbound: String,
    pub destination: String,
    pub rules: Vec<Rule>,
    pub upstreams: Vec<Upstream>,
    pub cached: bool,
    pub optimistic: bool,
    pub rejected: bool,
    pub status: Option<Status>,
    pub rcode: String,
    pub answers: Vec<Answer>,
    pub ttl: Option<u32>,
    pub error: String,
}

impl From<proto::DnsQueryLogEntry> for Entry {
    fn from(entry: proto::DnsQueryLogEntry) -> Self {
        let parse = |answers: Vec<String>| answers.into_iter().map(Answer::parse).collect::<Vec<_>>();
        let answers = parse(entry.answers);
        Self {
            id: entry.id,
            time: entry.time,
            duration: micros(entry.duration),
            method: Method::ALL.into_iter().find(|m| m.id() == entry.method),
            domain: if entry.domain.is_empty() { ".".into() } else { entry.domain },
            query_type: entry.query_type,
            inbound: entry.inbound,
            inbound_type: entry.inbound_type,
            source: entry.source,
            user: entry.user,
            process: entry.process,
            outbound: entry.outbound,
            destination: entry.destination,
            rules: entry.rules.into_iter().map(|r| Rule { index: r.index, rule: r.rule, action: r.action, action_type: r.action_type }).collect(),
            upstreams: entry
                .upstreams
                .into_iter()
                .map(|u| Upstream {
                    server: u.server,
                    kind: u.r#type,
                    address: u.address,
                    detour: u.detour,
                    query_type: u.query_type,
                    duration: micros(u.duration),
                    rcode: u.rcode,
                    answers: parse(u.answers),
                    error: u.error,
                    rejected: u.rejected,
                })
                .collect(),
            cached: entry.cached,
            optimistic: entry.optimistic,
            rejected: entry.rejected,
            status: Status::ALL.into_iter().find(|s| s.id() == entry.status),
            rcode: entry.rcode,
            // The core reports a lookup's addresses without their record types or TTL.
            ttl: answers.iter().any(|answer| answer.kind.is_some()).then_some(entry.ttl),
            answers,
            error: entry.error,
        }
    }
}

fn micros(duration: i64) -> Duration {
    Duration::from_micros(duration.max(0) as u64)
}

pub fn timed_out(error: &str) -> bool {
    let exchanges = error.trim_end_matches(')').split(" | ");
    exchanges.into_iter().all(|exchange| ["context deadline exceeded", "i/o timeout"].iter().any(|timeout| exchange.ends_with(timeout)))
}

impl Entry {
    pub fn cached(&self) -> bool {
        matches!(self.status, Some(Status::Cached | Status::Optimistic))
    }

    pub fn servers(&self) -> Vec<&str> {
        let mut servers: Vec<&str> = Vec::new();
        for upstream in &self.upstreams {
            if !servers.contains(&upstream.server.as_str()) {
                servers.push(&upstream.server);
            }
        }
        servers
    }

    pub fn process_name(&self) -> &str {
        self.process.rsplit(['/', '\\']).next().unwrap_or_default()
    }

    pub fn outcome(&self) -> Outcome {
        if self.status == Some(Status::Rejected) {
            Outcome::Rejected
        } else if !matches!(self.rcode.as_str(), "" | "NOERROR") {
            Outcome::Rcode(self.rcode.clone())
        } else if timed_out(&self.error) {
            Outcome::TimedOut
        } else if !self.error.is_empty() && !self.error.ends_with(": empty result") {
            Outcome::Failed
        } else if self.answers.is_empty() {
            Outcome::NoRecords
        } else {
            Outcome::Answered
        }
    }

    pub fn query_types(&self) -> Vec<String> {
        let types: Vec<String> = self.query_type.split(',').filter(|t| !t.is_empty()).map(str::to_owned).collect();
        // sing-box leaves the type empty only for lookups that exchanged nothing, and lookups ask for A and AAAA.
        if types.is_empty() { vec!["A".into(), "AAAA".into()] } else { types }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub search: String,
    pub query_type: Option<String>,
    pub status: Option<Status>,
    pub method: Option<Method>,
    pub server: String,
    pub inbound: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Live,
    Past { since: i64, until: i64 },
}

fn request(filter: Filter, period: Period) -> proto::DnsQueryLogRequest {
    let (since, until) = match period {
        Period::Live => (0, 0),
        Period::Past { since, until } => (since, until),
    };
    proto::DnsQueryLogRequest {
        search: filter.search,
        query_type: filter.query_type.unwrap_or_default(),
        status: filter.status.map(Status::id).unwrap_or_default().into(),
        method: filter.method.map(Method::id).unwrap_or_default().into(),
        server: filter.server,
        inbound: filter.inbound,
        since,
        until,
        before: 0,
        limit: PAGE as i32,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = DnsStorage)]
pub enum Storage {
    Disabled,
    Memory,
    Persistent,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Older {
    #[default]
    End,
    More,
    Loading,
    Failed(Error),
}

struct Page {
    entries: Vec<Arc<Entry>>,
    more: bool,
}

impl From<proto::DnsQueryLogPage> for Page {
    fn from(page: proto::DnsQueryLogPage) -> Self {
        Self { entries: page.entries.into_iter().map(|e| Arc::new(e.into())).collect(), more: page.next != 0 }
    }
}

#[derive(Debug, Clone, Default)]
pub struct QueryLog {
    pub storage: Option<Storage>,
    pub loaded: bool,
    pub entries: Vec<Arc<Entry>>,
    pub older: Older,
    pub error: Option<Error>,
}

impl Ends for QueryLog {
    fn end(&mut self, error: Option<Error>) {
        if error.is_some() {
            self.error = error;
        }
    }
}

impl QueryLog {
    fn oldest(&self) -> Option<u64> {
        self.entries.last().map(|e| e.id)
    }

    fn settle(&mut self, more: bool) {
        if self.older != Older::Loading {
            self.older = if more { Older::More } else { Older::End };
        }
    }

    fn insert(&mut self, entry: Arc<Entry>) {
        let at = self.entries.partition_point(|e| e.id > entry.id);
        if self.entries.get(at).is_none_or(|e| e.id != entry.id) {
            self.entries.insert(at, entry);
        }
    }

    fn trim(&mut self) {
        if self.entries.len() > CAPACITY {
            self.entries.truncate(CAPACITY);
            self.settle(true);
        }
    }

    fn push(&mut self, entry: Arc<Entry>) {
        if self.older != Older::End && self.oldest().is_some_and(|oldest| entry.id < oldest) {
            return;
        }
        self.insert(entry);
        self.trim();
    }

    fn apply_latest(&mut self, page: Page) {
        self.loaded = true;
        self.error = None;
        let (newest, oldest) = (self.entries.first().map(|e| e.id), self.oldest());
        let reaches = page.entries.last().map(|e| e.id);
        let gap = page.more && reaches > newest;
        if gap || newest.is_none() {
            self.entries = page.entries;
            self.settle(page.more);
        } else {
            for entry in page.entries {
                self.insert(entry);
            }
            if reaches.is_none() || reaches <= oldest {
                self.settle(page.more);
            }
        }
        self.trim();
    }

    fn apply_older(&mut self, before: u64, page: Page) {
        if self.oldest() == Some(before) {
            self.entries.extend(page.entries);
            self.older = if page.more { Older::More } else { Older::End };
        } else {
            self.older = Older::More;
        }
    }
}

#[derive(Default)]
struct Requests {
    hold: Notify,
    older: Notify,
}

pub struct Reading {
    live: Live<QueryLog>,
    requests: Arc<Requests>,
}

impl Deref for Reading {
    type Target = Live<QueryLog>;

    fn deref(&self) -> &Live<QueryLog> {
        &self.live
    }
}

impl Reading {
    pub fn hold(&self) {
        self.requests.hold.notify_one();
    }

    pub fn load_older(&self) {
        let started = self.live.state.send_if_modified(|log| {
            let waiting = matches!(log.older, Older::More | Older::Failed(_));
            if waiting {
                log.older = Older::Loading;
            }
            waiting
        });
        if started {
            self.requests.older.notify_one();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub storage: Storage,
    pub entries: Vec<Entry>,
    pub next_before: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub running: bool,
    pub answer: Option<Result<Entry, Error>>,
}

impl Ends for Query {
    fn end(&mut self, error: Option<Error>) {
        self.running = false;
        if let Some(error) = error {
            self.answer = Some(Err(error));
        }
    }
}

impl Core {
    pub fn dns_query_log(&self, session: Option<SessionId>, filter: Filter, period: Period) -> Reading {
        let requests = Arc::new(Requests::default());
        let given = requests.clone();
        let live = self.live(session, QueryLog::default(), move |(_, client), state| async move {
            read(client, request(filter, period), period == Period::Live, &given, &state).await
        });
        Reading { live, requests }
    }

    pub async fn dns_query_history(&self, session: Option<SessionId>, filter: Filter, period: Period, before: Option<u64>, limit: usize) -> Result<History, Error> {
        let ((_, client), ended) = self.shared.clients(session)?;
        let request = proto::DnsQueryLogRequest { before: before.unwrap_or_default(), limit: limit as i32, ..request(filter, period) };
        ended.guard(async {
            let storage = storage(&client).await?;
            if storage == Storage::Disabled {
                return Ok(History { storage, entries: Vec::new(), next_before: None });
            }
            let page = client.clone().query_dns_query_log(request).await.map_err(Error::core)?.into_inner();
            Ok(History { storage, entries: page.entries.into_iter().map(Entry::from).collect(), next_before: (page.next != 0).then_some(page.next) })
        })
        .await
    }

    pub fn clear_dns_query_log(&self, session: Option<SessionId>) -> impl Future<Output = Result<(), Error>> + 'static {
        let call = self.call_extended(session, |mut c| async move { c.clear_dns_query_log(()).await });
        async move { call.await.map(drop) }
    }

    pub fn query_dns(&self, session: Option<SessionId>, domain: String, query_type: String) -> Live<Query> {
        self.live(session, Query { running: true, answer: None }, move |(_, mut client), state| async move {
            let entry = client.query_dns(proto::DnsQueryRequest { domain, query_type }).await.map_err(Error::core)?.into_inner();
            state.send_modify(|q| q.answer = Some(Ok(entry.into())));
            Ok(())
        })
    }
}

async fn storage(client: &ExtendedClient) -> Result<Storage, Error> {
    let status = client.clone().get_dns_query_log_status(()).await.map_err(Error::core)?.into_inner();
    Ok(match status {
        proto::DnsQueryLogStatus { enabled: false, .. } => Storage::Disabled,
        proto::DnsQueryLogStatus { persistent: true, .. } => Storage::Persistent,
        _ => Storage::Memory,
    })
}

async fn read(client: ExtendedClient, request: proto::DnsQueryLogRequest, live: bool, requests: &Requests, state: &watch::Sender<QueryLog>) -> Result<(), Error> {
    let storage = storage(&client).await?;
    state.send_modify(|log| log.storage = Some(storage));
    if storage == Storage::Disabled {
        return Ok(());
    }
    let latest = async {
        if live {
            tokio::select! {
                () = follow(&client, &request, state) => {}
                () = requests.hold.notified() => {}
            }
        } else if let Err(error) = read_latest(&client, &request, state).await {
            state.send_modify(|log| log.error = Some(Error::core(error)));
        }
    };
    let older = async {
        loop {
            requests.older.notified().await;
            read_older(&client, &request, state).await;
        }
    };
    tokio::join!(latest, older);
    Ok(())
}

async fn follow(client: &ExtendedClient, request: &proto::DnsQueryLogRequest, state: &watch::Sender<QueryLog>) {
    loop {
        if let Err(status) = receive(client, request, state).await {
            tracing::warn!(code = ?status.code(), message = status.message(), "DNS query log");
            state.send_if_modified(|log| {
                if !log.loaded {
                    log.error = Some(Error::core(status));
                }
                !log.loaded
            });
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn page(client: &ExtendedClient, request: &proto::DnsQueryLogRequest, before: u64) -> Result<Page, tonic::Status> {
    let request = proto::DnsQueryLogRequest { before, ..request.clone() };
    Ok(client.clone().query_dns_query_log(request).await?.into_inner().into())
}

async fn read_latest(client: &ExtendedClient, request: &proto::DnsQueryLogRequest, state: &watch::Sender<QueryLog>) -> Result<(), tonic::Status> {
    let page = page(client, request, 0).await?;
    state.send_modify(|log| log.apply_latest(page));
    Ok(())
}

async fn receive(client: &ExtendedClient, request: &proto::DnsQueryLogRequest, state: &watch::Sender<QueryLog>) -> Result<(), tonic::Status> {
    let mut subscriber = client.clone();
    let subscribed = async {
        let mut stream = subscriber.subscribe_dns_query_log(request.clone()).await?.into_inner();
        let answered = stream.next().await.transpose()?.is_some();
        Ok((stream, answered))
    };
    let ((), (mut stream, answered)) = tokio::try_join!(read_latest(client, request, state), subscribed)?;
    // sing-box answers a subscription with its first entry, so entries added before it took effect are only in the history.
    if answered {
        read_latest(client, request, state).await?;
    }
    while let Some(entry) = stream.next().await {
        let entry = Arc::new(entry?.into());
        state.send_modify(|log| log.push(entry));
    }
    Ok(())
}

async fn read_older(client: &ExtendedClient, request: &proto::DnsQueryLogRequest, state: &watch::Sender<QueryLog>) {
    let Some(before) = state.borrow().oldest() else { return };
    match page(client, request, before).await {
        Ok(page) => state.send_modify(|log| log.apply_older(before, page)),
        Err(status) => state.send_modify(|log| log.older = Older::Failed(Error::core(status))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64) -> Arc<Entry> {
        Arc::new(proto::DnsQueryLogEntry { id, ..Default::default() }.into())
    }

    fn page(ids: impl DoubleEndedIterator<Item = u64>, more: bool) -> Page {
        Page { entries: ids.rev().map(entry).collect(), more }
    }

    fn ids(log: &QueryLog) -> Vec<u64> {
        log.entries.iter().map(|e| e.id).collect()
    }

    fn descending(ids: impl DoubleEndedIterator<Item = u64>) -> Vec<u64> {
        ids.rev().collect()
    }

    fn loaded(ids: impl DoubleEndedIterator<Item = u64>, more: bool) -> QueryLog {
        let mut log = QueryLog::default();
        log.apply_latest(page(ids, more));
        log
    }

    #[test]
    fn an_entry_received_and_read_is_kept_once() {
        let mut log = loaded(1..=11, false);
        log.push(entry(12));
        log.apply_latest(page(1..=12, false));
        log.push(entry(12));
        assert_eq!((ids(&log), &log.older), (descending(1..=12), &Older::End));
    }

    #[test]
    fn a_read_that_does_not_reach_the_shown_entries_replaces_them() {
        let mut log = loaded(1..=200, true);
        log.apply_latest(page(301..=500, true));
        assert_eq!((ids(&log), &log.older), (descending(301..=500), &Older::More));
        log.push(entry(250));
        assert_eq!(ids(&log), descending(301..=500));
        log.apply_latest(page(302..=501, true));
        assert_eq!(ids(&log), descending(301..=501));
    }

    #[test]
    fn older_entries_continue_from_the_oldest_kept_one() {
        let mut log = loaded(1..=3, false);
        assert_eq!(log.older, Older::End);
        for id in 4..=1100 {
            log.push(entry(id));
        }
        assert_eq!((log.entries.len(), log.oldest(), &log.older), (CAPACITY, Some(101), &Older::More));

        log.older = Older::Loading;
        log.push(entry(1101));
        log.apply_older(101, page(1..=100, false));
        assert_eq!((log.oldest(), &log.older), (Some(102), &Older::More));

        log.older = Older::Loading;
        log.apply_older(102, page(1..=101, false));
        assert_eq!((ids(&log), &log.older), (descending(1..=1101), &Older::End));
    }

    #[test]
    fn a_read_during_paging_leaves_the_page_to_settle_it() {
        let mut log = loaded(101..=300, true);
        log.older = Older::Loading;
        log.apply_latest(page(102..=301, true));
        assert_eq!(log.older, Older::Loading);
        log.apply_older(101, page(1..=100, false));
        assert_eq!((ids(&log), &log.older), (descending(1..=301), &Older::End));

        let mut log = loaded(101..=300, true);
        log.older = Older::Loading;
        log.apply_latest(page(501..=700, true));
        log.apply_older(101, page(1..=100, false));
        assert_eq!((ids(&log), &log.older), (descending(501..=700), &Older::More));
    }

    #[test]
    fn an_empty_history_has_nothing_older() {
        let log = loaded(std::iter::empty(), false);
        assert!(log.loaded && log.entries.is_empty());
        assert_eq!(log.older, Older::End);
        let mut log = loaded(std::iter::empty(), false);
        log.push(entry(1));
        assert_eq!((ids(&log), &log.older), (vec![1], &Older::End));
    }

    fn with(change: impl FnOnce(&mut proto::DnsQueryLogEntry)) -> Entry {
        let mut entry = proto::DnsQueryLogEntry { method: "exchange".into(), domain: "a.test".into(), query_type: "A".into(), status: "upstream".into(), ..Default::default() };
        change(&mut entry);
        entry.into()
    }

    #[test]
    fn outcomes_follow_what_the_entry_reports() {
        assert_eq!(with(|e| e.answers = vec!["A 1.1.1.1".into()]).outcome(), Outcome::Answered);
        assert_eq!(with(|e| e.rcode = "NOERROR".into()).outcome(), Outcome::NoRecords);
        assert_eq!(with(|e| e.rcode = "NXDOMAIN".into()).outcome(), Outcome::Rcode("NXDOMAIN".into()));
        let dangling = with(|e| (e.rcode, e.answers) = ("NXDOMAIN".into(), vec!["CNAME missing.test.".into()]));
        assert_eq!((dangling.outcome(), dangling.answers.len()), (Outcome::Rcode("NXDOMAIN".into()), 1));
        assert_eq!(with(|e| (e.rcode, e.answers) = ("NOERROR".into(), vec!["A 1.1.1.1".into()])).outcome(), Outcome::Answered);
        let cached = with(|e| (e.status, e.rcode) = ("cached".into(), "NXDOMAIN".into()));
        assert_eq!((cached.outcome(), cached.cached()), (Outcome::Rcode("NXDOMAIN".into()), true));
        let dropped = with(|e| (e.status, e.error) = ("rejected".into(), "packet dropped".into()));
        assert_eq!(dropped.outcome(), Outcome::Rejected);
        assert_eq!(with(|e| (e.status, e.rcode) = ("rejected".into(), "REFUSED".into())).outcome(), Outcome::Rejected);
        assert_eq!(with(|e| (e.status, e.error) = ("error".into(), "context deadline exceeded".into())).outcome(), Outcome::TimedOut);
        assert_eq!(with(|e| (e.status, e.error) = ("error".into(), "connection refused".into())).outcome(), Outcome::Failed);
        let lookup = |rcode: &str, error: &str| with(|e| (e.method, e.query_type, e.status, e.rcode, e.error) = ("lookup".into(), "A,AAAA".into(), "error".into(), rcode.into(), error.into())).outcome();
        assert_eq!(lookup("NXDOMAIN", "lookup a.test: exchange4: NXDOMAIN"), Outcome::Rcode("NXDOMAIN".into()));
        assert_eq!(lookup("", "lookup a.test: empty result"), Outcome::NoRecords);
        assert_eq!(lookup("", "lookup a.test: exchange4: context deadline exceeded"), Outcome::TimedOut);
        assert_eq!(lookup("", "lookup a.test: (exchange6: context deadline exceeded | exchange4: context deadline exceeded)"), Outcome::TimedOut);
        assert_eq!(lookup("", "lookup a.test: (exchange6: context deadline exceeded | exchange4: connection refused)"), Outcome::Failed);
        let limited = with(|e| (e.rejected, e.answers) = (true, vec!["A 1.1.1.1".into()]));
        assert_eq!(limited.outcome(), Outcome::Answered);
    }

    #[test]
    fn units_types_and_names_are_read_from_the_entry() {
        let e = with(|e| {
            (e.time, e.duration, e.query_type, e.process) = (1_700_000_000_123, 1_500, "A,AAAA".into(), r"C:\Program Files\App\app.exe".into());
            e.answers = vec!["1.1.1.1".into(), "HTTPS 1 . alpn=h2".into()];
            e.upstreams = ["a", "b", "a"].map(|server| proto::DnsQueryLogUpstream { server: server.into(), ..Default::default() }).into();
        });
        assert_eq!((e.time, e.duration), (1_700_000_000_123, Duration::from_micros(1_500)));
        assert_eq!((e.process_name(), e.servers()), ("app.exe", vec!["a", "b"]));
        assert_eq!(e.query_types(), ["A", "AAAA"]);
        assert_eq!(e.answers[0], Answer { kind: None, value: "1.1.1.1".into() });
        assert_eq!(e.answers[1], Answer { kind: Some("HTTPS".into()), value: "1 . alpn=h2".into() });
        assert_eq!(with(|e| e.query_type.clear()).query_types(), ["A", "AAAA"]);
        assert_eq!(with(|e| e.query_type = "TXT".into()).query_types(), ["TXT"]);
        assert_eq!(with(|e| e.domain.clear()).domain, ".");
    }

    #[test]
    fn each_condition_goes_to_the_core_as_one_value() {
        let filter = Filter { search: "x".into(), query_type: Some("AAAA".into()), status: Some(Status::FakeIp), method: Some(Method::Background), server: "s".into(), inbound: "i".into() };
        let sent = request(filter, Period::Past { since: 1, until: 2 });
        assert_eq!((sent.search.as_str(), sent.query_type.as_str(), sent.status.as_str(), sent.method.as_str()), ("x", "AAAA", "fakeip", "background"));
        assert_eq!((sent.server.as_str(), sent.inbound.as_str(), sent.since, sent.until), ("s", "i", 1, 2));
        assert_eq!(request(Filter::default(), Period::Live), proto::DnsQueryLogRequest { limit: PAGE as i32, ..Default::default() });
    }

    struct Scripted {
        history: std::sync::Mutex<Vec<u64>>,
        page: usize,
        stalled: std::sync::Mutex<Option<Arc<Notify>>>,
        refuse_older: std::sync::atomic::AtomicBool,
        asked: std::sync::Mutex<Vec<u64>>,
        pushed: tokio::sync::broadcast::Sender<u64>,
    }

    struct Service(Arc<Scripted>);

    #[tonic::async_trait]
    impl proto::extended_service_server::ExtendedService for Service {
        async fn get_dns_query_log_status(&self, _: tonic::Request<()>) -> Result<tonic::Response<proto::DnsQueryLogStatus>, tonic::Status> {
            Ok(tonic::Response::new(proto::DnsQueryLogStatus { enabled: true, ..Default::default() }))
        }

        async fn query_dns_query_log(&self, request: tonic::Request<proto::DnsQueryLogRequest>) -> Result<tonic::Response<proto::DnsQueryLogPage>, tonic::Status> {
            let before = request.into_inner().before;
            self.0.asked.lock().unwrap().push(before);
            if before > 0 && self.0.refuse_older.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return Err(tonic::Status::internal("unreadable"));
            }
            let mut ids = self.0.history.lock().unwrap().clone();
            let stalled = self.0.stalled.lock().unwrap().take();
            if let Some(stalled) = stalled {
                stalled.notified().await;
            }
            ids.retain(|id| before == 0 || *id < before);
            let shown: Vec<u64> = ids.iter().rev().take(self.0.page).copied().collect();
            let next = if ids.len() > shown.len() { *shown.last().unwrap() } else { 0 };
            let entries = shown.into_iter().map(|id| proto::DnsQueryLogEntry { id, ..Default::default() }).collect();
            Ok(tonic::Response::new(proto::DnsQueryLogPage { entries, next }))
        }

        async fn subscribe_dns_query_log(&self, _: tonic::Request<proto::DnsQueryLogRequest>) -> Result<tonic::Response<tonic::codegen::BoxStream<proto::DnsQueryLogEntry>>, tonic::Status> {
            let stream = tokio_stream::wrappers::BroadcastStream::new(self.0.pushed.subscribe());
            let entries = stream.map(|id| match id {
                Ok(0) => Err(tonic::Status::unavailable("reset")),
                Ok(id) => Ok(proto::DnsQueryLogEntry { id, ..Default::default() }),
                Err(error) => Err(tonic::Status::internal(error.to_string())),
            });
            Ok(tonic::Response::new(Box::pin(entries)))
        }
    }

    async fn scripted(history: Vec<u64>) -> (Arc<Scripted>, ExtendedClient) {
        served(history, 2, None).await
    }

    async fn served(history: Vec<u64>, page: usize, stalled: Option<Arc<Notify>>) -> (Arc<Scripted>, ExtendedClient) {
        let script = Arc::new(Scripted { history: history.into(), page, stalled: stalled.into(), refuse_older: false.into(), asked: Default::default(), pushed: tokio::sync::broadcast::channel(16).0 });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let service = proto::extended_service_server::ExtendedServiceServer::new(Service(script.clone()));
        let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
        tokio::spawn(tonic::transport::Server::builder().add_service(service).serve_with_incoming(incoming));
        let (_, client) = core_client::connect_services(port, "s", Duration::from_secs(3)).await.unwrap();
        (script, client)
    }

    fn reading(client: ExtendedClient, period: Period) -> Reading {
        let requests = Arc::new(Requests::default());
        let given = requests.clone();
        let live = Live::spawn(&tokio::runtime::Handle::current(), QueryLog::default(), move |state| async move {
            read(client, request(Filter::default(), period), period == Period::Live, &given, &state).await
        });
        Reading { live, requests }
    }

    async fn until(reading: &Reading, what: &str, reached: impl Fn(&QueryLog) -> bool) -> QueryLog {
        let mut changes = reading.subscribe();
        let found = tokio::time::timeout(Duration::from_secs(10), changes.wait_for(|log| reached(log))).await.map(|log| log.unwrap().clone());
        found.unwrap_or_else(|_| panic!("{what}: {:?}", *reading.get()))
    }

    async fn subscribed(script: &Scripted) {
        while script.pushed.receiver_count() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn entries_added_before_the_subscription_took_effect_are_read_with_its_first_entry() {
        let (script, client) = served(vec![1, 2, 3, 4], 3, None).await;
        let reading = reading(client, Period::Live);
        until(&reading, "the first page", |log| log.loaded).await;
        subscribed(&script).await;
        script.history.lock().unwrap().extend([5, 6]);
        script.pushed.send(6).unwrap();
        assert_eq!(ids(&until(&reading, "both", |log| log.entries.len() == 5).await), [6, 5, 4, 3, 2]);

        script.pushed.send(0).unwrap();
        while script.pushed.receiver_count() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        script.history.lock().unwrap().push(7);
        assert_eq!(ids(&until(&reading, "the entry added while disconnected", |log| log.entries.len() == 6).await), [7, 6, 5, 4, 3, 2]);
        subscribed(&script).await;

        held(&script, &reading).await;
        script.history.lock().unwrap().push(8);
        reading.load_older();
        assert_eq!(ids(&until(&reading, "the rest", |log| log.older == Older::End).await), [7, 6, 5, 4, 3, 2, 1]);
    }

    async fn read_to_the_end(reading: &Reading) -> Vec<u64> {
        while until(reading, "a page", |log| log.older != Older::Loading).await.older == Older::More {
            reading.load_older();
        }
        ids(&reading.get())
    }

    async fn held(script: &Scripted, reading: &Reading) {
        reading.hold();
        while script.pushed.receiver_count() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn no_entry_is_skipped_between_the_shown_ones_and_the_first_received() {
        let full = |ids: std::ops::RangeInclusive<u64>| ids.collect::<Vec<_>>();
        for (size, shown, missed) in [(2, full(1..=3), full(4..=7)), (2, vec![3, 10, 11], vec![19, 40, 52, 60]), (PAGE, full(1..=201), full(202..=452))] {
            let (script, client) = served(shown.clone(), size, None).await;
            let reading = reading(client, Period::Live);
            until(&reading, "the first page", |log| log.loaded).await;
            subscribed(&script).await;
            let newest = *missed.last().unwrap();
            script.history.lock().unwrap().extend(&missed);
            script.pushed.send(newest).unwrap();
            until(&reading, "the received entry", |log| log.entries.first().is_some_and(|e| e.id == newest)).await;
            held(&script, &reading).await;
            assert_eq!(read_to_the_end(&reading).await, descending(shown.into_iter().chain(missed)));
        }
    }

    #[tokio::test]
    async fn a_first_page_answered_late_leaves_no_gap() {
        let release = Arc::new(Notify::new());
        let (script, client) = served(vec![1, 2, 3], 2, Some(release.clone())).await;
        let reading = reading(client, Period::Live);
        subscribed(&script).await;
        while script.asked.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        script.history.lock().unwrap().extend([4, 5, 6, 7]);
        script.pushed.send(7).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        release.notify_one();
        while script.asked.lock().unwrap().len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        until(&reading, "the received entry", |log| log.loaded && log.entries[0].id == 7).await;
        script.history.lock().unwrap().push(8);
        script.pushed.send(8).unwrap();
        until(&reading, "the next entry", |log| log.entries[0].id == 8).await;
        held(&script, &reading).await;
        assert_eq!(read_to_the_end(&reading).await, descending(1..=8));
    }

    #[tokio::test]
    async fn a_page_that_failed_is_read_again_from_the_same_entry() {
        let (script, client) = scripted((1..=5).collect()).await;
        let reading = reading(client, Period::Past { since: 1, until: 2 });
        until(&reading, "the first page", |log| log.loaded).await;
        script.refuse_older.store(true, std::sync::atomic::Ordering::SeqCst);
        reading.load_older();
        reading.load_older();
        let failed = until(&reading, "the failure", |log| matches!(log.older, Older::Failed(_))).await;
        assert_eq!(ids(&failed), [5, 4]);
        reading.load_older();
        until(&reading, "the second page", |log| log.older == Older::More).await;
        reading.load_older();
        assert_eq!(ids(&until(&reading, "the last page", |log| log.older == Older::End).await), [5, 4, 3, 2, 1]);
        reading.load_older();
        assert_eq!(*script.asked.lock().unwrap(), [0, 4, 4, 2]);
        assert_eq!(script.pushed.receiver_count(), 0);
    }
}
