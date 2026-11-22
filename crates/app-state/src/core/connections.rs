//! The connection table, rebuilt from `SubscribeConnections`: a reset snapshot (active and
//! recently closed connections), then NEW / UPDATE (byte deltas per interval) / CLOSED events.

use std::collections::HashMap;

use core_client::proto::{self, ConnectionEventType};

/// Closed connections kept for the list; the oldest go first.
pub const MAX_CLOSED: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub id: String,
    /// Unix milliseconds.
    pub created_at: i64,
    pub closed_at: Option<i64>,
    /// `tcp` or `udp`.
    pub network: String,
    /// 4 or 6; 0 when the core did not say.
    pub ip_version: u8,
    pub source: String,
    pub destination: String,
    /// Sniffed or requested domain; empty for plain IP destinations.
    pub domain: String,
    /// Sniffed protocol (`tls`, `http`, `quic`, `dns`…).
    pub protocol: String,
    pub inbound: String,
    pub inbound_type: String,
    /// Authenticated inbound user, if any.
    pub user: String,
    /// The outbound the connection came through before being routed again (a detour); usually
    /// empty.
    pub from_outbound: String,
    pub outbound: String,
    pub outbound_type: String,
    /// Outbound chain from the first group to the real outbound (the core sends it the other way
    /// round).
    pub chain: Vec<String>,
    /// The matched rule's conditions; empty when the connection fell through to `route.final`.
    pub rule: String,
    /// The owning process, when the profile has `route.find_process` and the core found it.
    pub process: Option<Process>,
    pub up_total: u64,
    pub down_total: u64,
    /// Bytes per second over the last interval.
    pub up: u64,
    pub down: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Process {
    pub pid: u32,
    pub uid: i32,
    pub user_name: String,
    /// Executable path; may be empty when only the package is known.
    pub path: String,
    /// Android packages.
    pub packages: Vec<String>,
}

impl Process {
    fn from_proto(p: proto::ProcessInfo) -> Option<Self> {
        let p = Self { pid: p.process_id, uid: p.user_id, user_name: p.user_name, path: p.process_path, packages: p.package_names };
        (p.pid != 0 || !p.path.is_empty() || !p.packages.is_empty()).then_some(p)
    }

    /// The executable's file name, else the first package.
    pub fn name(&self) -> Option<&str> {
        if !self.path.is_empty() {
            let path = self.path.trim_end_matches(['/', '\\']);
            return Some(path.rsplit(['/', '\\']).next().unwrap_or(path));
        }
        self.packages.first().map(String::as_str)
    }
}

impl Connection {
    fn from_proto(c: proto::Connection) -> Self {
        Self {
            closed_at: (c.closed_at > 0).then_some(c.closed_at),
            id: c.id,
            created_at: c.created_at,
            network: c.network,
            ip_version: c.ip_version.clamp(0, 255) as u8,
            source: c.source,
            destination: c.destination,
            domain: c.domain,
            protocol: c.protocol,
            inbound: c.inbound,
            inbound_type: c.inbound_type,
            user: c.user,
            from_outbound: c.from_outbound,
            outbound: c.outbound,
            outbound_type: c.outbound_type,
            chain: c.chain_list.into_iter().rev().collect(),
            rule: c.rule,
            process: c.process_info.and_then(Process::from_proto),
            up_total: c.uplink_total.max(0) as u64,
            down_total: c.downlink_total.max(0) as u64,
            up: 0,
            down: 0,
        }
    }

    /// The domain if known, else the destination address.
    pub fn host(&self) -> &str {
        if self.domain.is_empty() { &self.destination } else { &self.domain }
    }

    pub fn is_active(&self) -> bool {
        self.closed_at.is_none()
    }

    /// The domain, or the destination address without its port.
    pub fn host_name(&self) -> &str {
        if !self.domain.is_empty() {
            return &self.domain;
        }
        let d = self.destination.as_str();
        if let Some(rest) = d.strip_prefix('[') {
            return rest.split(']').next().unwrap_or(rest);
        }
        match d.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => host,
            _ => d,
        }
    }

    /// The destination's port, if it has one.
    pub fn port(&self) -> Option<&str> {
        let (host, port) = self.destination.rsplit_once(':')?;
        // A bare IPv6 address has colons but no port.
        let bare_v6 = host.contains(':') && !host.starts_with('[');
        (!bare_v6 && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())).then_some(port)
    }

    /// The owning process's name.
    pub fn process_name(&self) -> Option<&str> {
        self.process.as_ref()?.name()
    }

    /// Any field contains `term` (lowercase).
    pub fn matches(&self, term: &str) -> bool {
        let has = |f: &str| f.to_lowercase().contains(term);
        let fields = [
            &self.domain, &self.destination, &self.source, &self.inbound, &self.inbound_type, &self.outbound, &self.outbound_type, &self.rule, &self.network,
            &self.protocol, &self.user, &self.from_outbound,
        ];
        fields.iter().any(|f| has(f))
            || self.chain.iter().any(|f| has(f))
            || self.process.as_ref().is_some_and(|p| has(&p.path) || p.packages.iter().any(|n| has(n)) || p.pid.to_string() == term)
    }

    /// Carrying data in the last interval.
    pub fn is_transferring(&self) -> bool {
        self.up > 0 || self.down > 0
    }
}

/// How the connection list is ordered. Ties stay newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortBy {
    /// Newest first.
    #[default]
    Date,
    /// Fastest over the last interval first.
    Rate,
    /// Most bytes so far first.
    Total,
}

/// Orders `rows`, which come newest first, by `by`.
pub fn sort(rows: &mut [Connection], by: SortBy) {
    // A stable sort keeps the newest-first order among equals.
    match by {
        SortBy::Date => {}
        SortBy::Rate => rows.sort_by_key(|c| std::cmp::Reverse(c.up + c.down)),
        SortBy::Total => rows.sort_by_key(|c| std::cmp::Reverse(c.up_total + c.down_total)),
    }
}

/// What [`Connections::top`] groups by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopBy {
    Host,
    /// The outbound that carried the connection.
    Outbound,
    Process,
}

/// One row of [`Connections::top`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub name: String,
    pub up: u64,
    pub down: u64,
    pub connections: usize,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.up + self.down
    }
}

#[derive(Debug, Clone, Default)]
pub struct Connections {
    /// The session the connections are from; `None` while none is connected.
    pub session: Option<super::SessionId>,
    by_id: HashMap<String, Connection>,
    /// Ids, newest first.
    order: Vec<String>,
    /// Bumped on every change, so views can tell an unchanged table apart.
    pub version: u64,
}

impl Connections {
    /// Newest first.
    pub fn iter(&self) -> impl Iterator<Item = &Connection> {
        self.order.iter().filter_map(|id| self.by_id.get(id))
    }

    pub fn get(&self, id: &str) -> Option<&Connection> {
        self.by_id.get(id)
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn active(&self) -> usize {
        self.by_id.values().filter(|c| c.is_active()).count()
    }

    /// Traffic of the kept connections (active and recently closed) grouped by `by`, most first;
    /// connections without a process are left out of [`TopBy::Process`].
    pub fn top(&self, by: TopBy, n: usize) -> Vec<Usage> {
        let mut groups: HashMap<&str, Usage> = HashMap::new();
        for c in self.by_id.values() {
            let name = match by {
                TopBy::Host => c.host_name(),
                TopBy::Outbound => c.outbound.as_str(),
                TopBy::Process => match c.process_name() {
                    Some(name) => name,
                    None => continue,
                },
            };
            let usage = groups.entry(name).or_insert_with(|| Usage { name: name.to_owned(), up: 0, down: 0, connections: 0 });
            usage.up += c.up_total;
            usage.down += c.down_total;
            usage.connections += 1;
        }
        let mut top: Vec<Usage> = groups.into_values().collect();
        top.sort_by(|a, b| b.total().cmp(&a.total()).then_with(|| a.name.cmp(&b.name)));
        top.truncate(n);
        top
    }

    pub fn apply(&mut self, events: proto::ConnectionEvents) {
        if events.reset {
            self.by_id.clear();
        }
        let mut reorder = events.reset;
        for event in events.events {
            match event.r#type() {
                ConnectionEventType::ConnectionEventNew => {
                    let Some(connection) = event.connection else { continue };
                    let mut connection = Connection::from_proto(connection);
                    connection.id = event.id;
                    self.by_id.insert(connection.id.clone(), connection);
                    reorder = true;
                }
                ConnectionEventType::ConnectionEventUpdate => {
                    if let Some(c) = self.by_id.get_mut(&event.id) {
                        c.up = event.uplink_delta.max(0) as u64;
                        c.down = event.downlink_delta.max(0) as u64;
                        c.up_total += c.up;
                        c.down_total += c.down;
                    }
                }
                ConnectionEventType::ConnectionEventClosed => {
                    let closed_at = Some(event.closed_at).filter(|t| *t > 0);
                    match (self.by_id.get_mut(&event.id), event.connection) {
                        (Some(c), latest) => {
                            if let Some(latest) = latest {
                                c.up_total = latest.uplink_total.max(0) as u64;
                                c.down_total = latest.downlink_total.max(0) as u64;
                            }
                            c.closed_at = closed_at.or(Some(c.created_at));
                            (c.up, c.down) = (0, 0);
                        }
                        // Closed before we saw it open.
                        (None, Some(latest)) => {
                            let mut c = Connection::from_proto(latest);
                            c.id = event.id;
                            c.closed_at = closed_at.or(c.closed_at).or(Some(c.created_at));
                            self.by_id.insert(c.id.clone(), c);
                            reorder = true;
                        }
                        (None, None) => {}
                    }
                }
            }
        }
        if reorder {
            self.reorder();
        }
        self.prune();
        self.version += 1;
    }

    /// Forgets everything about the last core.
    pub fn reset(&mut self) {
        self.session = None;
        self.by_id.clear();
        self.order.clear();
        self.version += 1;
    }

    fn reorder(&mut self) {
        let mut order: Vec<(&String, i64)> = self.by_id.iter().map(|(id, c)| (id, c.created_at)).collect();
        // Newest first; ties by id so the order is stable.
        order.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        self.order = order.into_iter().map(|(id, _)| id.clone()).collect();
    }

    fn prune(&mut self) {
        let closed = self.by_id.values().filter(|c| !c.is_active()).count();
        if closed <= MAX_CLOSED {
            return;
        }
        let mut closed: Vec<(i64, String)> =
            self.by_id.values().filter_map(|c| Some((c.closed_at?, c.id.clone()))).collect();
        closed.sort();
        for (_, id) in closed.into_iter().take(self.by_id.len() - self.active() - MAX_CLOSED) {
            self.by_id.remove(&id);
        }
        self.order.retain(|id| self.by_id.contains_key(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(id: &str, created_at: i64) -> proto::Connection {
        proto::Connection {
            id: id.into(),
            created_at,
            network: "tcp".into(),
            destination: "1.2.3.4:443".into(),
            uplink_total: 10,
            downlink_total: 20,
            ..Default::default()
        }
    }

    fn event(kind: ConnectionEventType, id: &str) -> proto::ConnectionEvent {
        proto::ConnectionEvent { r#type: kind as i32, id: id.into(), ..Default::default() }
    }

    fn new(id: &str, created_at: i64) -> proto::ConnectionEvent {
        proto::ConnectionEvent { connection: Some(conn(id, created_at)), ..event(ConnectionEventType::ConnectionEventNew, id) }
    }

    fn batch(reset: bool, events: Vec<proto::ConnectionEvent>) -> proto::ConnectionEvents {
        proto::ConnectionEvents { events, reset }
    }

    fn ids(t: &Connections) -> Vec<&str> {
        t.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn search_matches_each_text_field_case_insensitively() {
        for (field, data) in [
            ("domain", proto::Connection { domain: "MiXeD.example".into(), ..Default::default() }),
            ("destination", proto::Connection { destination: "MiXeD:443".into(), ..Default::default() }),
            ("source", proto::Connection { source: "MiXeD:1234".into(), ..Default::default() }),
            ("inbound", proto::Connection { inbound: "MiXeD-in".into(), ..Default::default() }),
            ("inbound type", proto::Connection { inbound_type: "MiXeD-in-type".into(), ..Default::default() }),
            ("outbound", proto::Connection { outbound: "MiXeD-out".into(), ..Default::default() }),
            ("outbound type", proto::Connection { outbound_type: "MiXeD-out-type".into(), ..Default::default() }),
            ("rule", proto::Connection { rule: "domain_suffix=MiXeD".into(), ..Default::default() }),
            ("network", proto::Connection { network: "MiXeD-network".into(), ..Default::default() }),
            ("protocol", proto::Connection { protocol: "MiXeD-protocol".into(), ..Default::default() }),
            ("user", proto::Connection { user: "MiXeD-user".into(), ..Default::default() }),
            ("from outbound", proto::Connection { from_outbound: "MiXeD-detour".into(), ..Default::default() }),
            ("chain", proto::Connection { chain_list: vec!["first".into(), "MiXeD-chain".into()], ..Default::default() }),
            ("process path", proto::Connection { process_info: Some(proto::ProcessInfo { process_path: "/Applications/MiXeD".into(), ..Default::default() }), ..Default::default() }),
            ("package", proto::Connection { process_info: Some(proto::ProcessInfo { package_names: vec!["org.MiXeD.app".into()], ..Default::default() }), ..Default::default() }),
        ] {
            let connection = Connection::from_proto(data);
            assert!(connection.matches("mixed"), "{field}");
            assert!(!connection.matches("absent"), "{field}");
        }
    }

    #[test]
    fn search_matches_complete_pids_and_excludes_display_only_fields() {
        let connection = Connection::from_proto(proto::Connection {
            id: "hidden-id".into(), ip_version: 6, created_at: 987654, uplink_total: 5555,
            process_info: Some(proto::ProcessInfo { process_id: 4242, user_id: 7777, user_name: "hidden-account".into(), ..Default::default() }),
            ..Default::default()
        });
        assert!(connection.matches("4242"));
        for term in ["42", "hidden-id", "ipv6", "987654", "5555", "7777", "hidden-account"] {
            assert!(!connection.matches(term), "{term}");
        }
        assert!(!Connection::from_proto(proto::Connection::default()).matches("4242"));
    }

    #[test]
    fn lifecycle() {
        let mut t = Connections::default();
        let mut closed_before = conn("old", 1);
        closed_before.closed_at = 5;
        let snapshot = proto::ConnectionEvent { connection: Some(closed_before), ..event(ConnectionEventType::ConnectionEventNew, "old") };
        t.apply(batch(true, vec![new("a", 10), snapshot]));
        assert_eq!(ids(&t), ["a", "old"]);
        assert_eq!(t.active(), 1);
        assert_eq!(t.get("old").unwrap().closed_at, Some(5));

        t.apply(batch(false, vec![new("b", 20)]));
        assert_eq!(ids(&t), ["b", "a", "old"]);

        let update = proto::ConnectionEvent { uplink_delta: 100, downlink_delta: 1000, ..event(ConnectionEventType::ConnectionEventUpdate, "a") };
        t.apply(batch(false, vec![update]));
        let a = t.get("a").unwrap();
        assert_eq!((a.up, a.down, a.up_total, a.down_total), (100, 1000, 110, 1020));

        // Closing takes the final totals and stops the rate.
        let mut last = conn("a", 10);
        last.uplink_total = 500;
        let close = proto::ConnectionEvent {
            closed_at: 30,
            connection: Some(last),
            ..event(ConnectionEventType::ConnectionEventClosed, "a")
        };
        t.apply(batch(false, vec![close]));
        let a = t.get("a").unwrap();
        assert_eq!((a.closed_at, a.up, a.up_total), (Some(30), 0, 500));
        assert_eq!(t.active(), 1);

        // Updates and closes for unknown ids without details are dropped.
        t.apply(batch(false, vec![event(ConnectionEventType::ConnectionEventUpdate, "x"), event(ConnectionEventType::ConnectionEventClosed, "y")]));
        assert_eq!(t.len(), 3);

        // A reset replaces everything.
        t.apply(batch(true, vec![new("c", 40)]));
        assert_eq!(ids(&t), ["c"]);
    }

    #[test]
    fn host_names() {
        let with = |domain: &str, destination: &str| {
            let mut c = Connection::from_proto(conn("x", 0));
            (c.domain, c.destination) = (domain.into(), destination.into());
            c.host_name().to_owned()
        };
        assert_eq!(with("example.com", "1.2.3.4:443"), "example.com");
        assert_eq!(with("", "speed.cloudflare.com:443"), "speed.cloudflare.com");
        assert_eq!(with("", "1.2.3.4:53"), "1.2.3.4");
        assert_eq!(with("", "[2001:db8::1]:443"), "2001:db8::1");
        assert_eq!(with("", "2001:db8::1"), "2001:db8::1");
    }

    #[test]
    fn ports_and_processes() {
        let with = |destination: &str| {
            let mut c = Connection::from_proto(conn("x", 0));
            c.destination = destination.into();
            c.port().map(str::to_owned)
        };
        assert_eq!(with("example.com:443").as_deref(), Some("443"));
        assert_eq!(with("[2001:db8::1]:53").as_deref(), Some("53"));
        assert_eq!(with("2001:db8::1"), None);
        assert_eq!(with("example.com"), None);

        let mut c = conn("x", 0);
        (c.ip_version, c.inbound_type, c.user, c.from_outbound) = (6, "mixed".into(), "alice".into(), "relay".into());
        c.process_info = Some(proto::ProcessInfo {
            process_id: 762,
            user_id: 501,
            user_name: "me".into(),
            process_path: "/Applications/Spark.app/Contents/MacOS/Spark".into(),
            ..Default::default()
        });
        let c = Connection::from_proto(c);
        assert_eq!((c.ip_version, c.inbound_type.as_str(), c.user.as_str(), c.from_outbound.as_str()), (6, "mixed", "alice", "relay"));
        assert_eq!(c.process_name(), Some("Spark"));
        assert_eq!(c.process.as_ref().map(|p| (p.pid, p.uid)), Some((762, 501)));

        // Android: only the package is known.
        let p = Process { packages: vec!["com.example.app".into()], ..Default::default() };
        assert_eq!(p.name(), Some("com.example.app"));
        // An empty record is no process at all.
        assert_eq!(Process::from_proto(proto::ProcessInfo::default()), None);
    }

    #[test]
    fn sorting() {
        let mut t = Connections::default();
        let mk = |id: &str, created_at: i64, total: i64| {
            let mut c = conn(id, created_at);
            (c.uplink_total, c.downlink_total) = (0, total);
            proto::ConnectionEvent { connection: Some(c), ..event(ConnectionEventType::ConnectionEventNew, id) }
        };
        t.apply(batch(true, vec![mk("old-big", 1, 900), mk("mid", 2, 100), mk("new", 3, 100)]));
        let rate = |id: &str, delta: i64| proto::ConnectionEvent { downlink_delta: delta, ..event(ConnectionEventType::ConnectionEventUpdate, id) };
        t.apply(batch(false, vec![rate("mid", 50), rate("old-big", 0), rate("new", 0)]));
        let order = |by: SortBy| {
            let mut rows: Vec<Connection> = t.iter().cloned().collect();
            sort(&mut rows, by);
            rows.into_iter().map(|c| c.id).collect::<Vec<_>>()
        };
        assert_eq!(order(SortBy::Date), ["new", "mid", "old-big"]);
        // Only "mid" moves data; the idle two stay newest first.
        assert_eq!(order(SortBy::Rate), ["mid", "new", "old-big"]);
        // 900, then 150 (100 plus the 50 just counted), then 100.
        assert_eq!(order(SortBy::Total), ["old-big", "mid", "new"]);
    }

    #[test]
    fn top_usage() {
        let mut t = Connections::default();
        let mk = |id: &str, domain: &str, outbound: &str, process: Option<&str>, up: i64, down: i64| {
            let mut c = conn(id, 0);
            (c.domain, c.outbound, c.uplink_total, c.downlink_total) = (domain.into(), outbound.into(), up, down);
            c.process_info = process.map(|p| proto::ProcessInfo { process_path: p.into(), ..Default::default() });
            proto::ConnectionEvent { connection: Some(c), ..event(ConnectionEventType::ConnectionEventNew, id) }
        };
        t.apply(batch(
            true,
            vec![
                mk("1", "a.com", "proxy", Some("/Applications/Safari.app/Contents/MacOS/Safari"), 10, 100),
                mk("2", "a.com", "direct", None, 0, 50),
                mk("3", "b.com", "proxy", Some("/usr/bin/curl"), 5, 500),
            ],
        ));
        let hosts: Vec<_> = t.top(TopBy::Host, 10).into_iter().map(|u| (u.total(), u.connections, u.name)).map(|(t, n, name)| (name, t, n)).collect();
        assert_eq!(hosts, [("b.com".into(), 505, 1), ("a.com".into(), 160, 2)]);
        let outbounds: Vec<_> = t.top(TopBy::Outbound, 1).into_iter().map(|u| (u.total(), u.name)).map(|(t, name)| (name, t)).collect();
        assert_eq!(outbounds, [("proxy".to_owned(), 615)]);
        let processes: Vec<_> = t.top(TopBy::Process, 10).into_iter().map(|u| u.name).collect();
        assert_eq!(processes, ["curl", "Safari"]);
    }

    #[test]
    fn keeps_the_newest_closed() {
        let mut t = Connections::default();
        let events = (0..MAX_CLOSED as i64 + 5).map(|i| new(&format!("c{i:05}"), i)).collect();
        t.apply(batch(true, events));
        let closes = (0..MAX_CLOSED as i64 + 5)
            .map(|i| proto::ConnectionEvent { closed_at: 10_000 + i, ..event(ConnectionEventType::ConnectionEventClosed, &format!("c{i:05}")) })
            .collect();
        t.apply(batch(false, vec![new("live", 0)]));
        t.apply(batch(false, closes));
        assert_eq!(t.len(), MAX_CLOSED + 1);
        assert!(t.get("live").is_some(), "active connections are never pruned");
        assert!(t.get("c00000").is_none() && t.get("c00004").is_none());
        assert!(t.get("c00005").is_some());
    }
}
