use std::net::IpAddr;
use std::time::Duration;

use tokio::net::lookup_host;
use tokio::runtime::Handle;
use tokio::time::{MissedTickBehavior, interval};

use super::echo::Echo;
use super::host::{self, Host};
use super::{MonoBox, NONE, Outcome, Row, Source, System, dns, local_address};
use crate::core::{Ends, Grade, Live};
use crate::error::ErrorKind;
use crate::Error;

pub const PING_TARGET: &str = "223.5.5.5";
pub const PING_COUNT: usize = 20;
const INTERVAL: Duration = Duration::from_secs(1);
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ping {
    pub running: bool,
    pub error: Option<Error>,
    pub replies: Vec<Outcome>,
    route: Option<Route>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Route {
    address: IpAddr,
    nic: Option<String>,
}

impl Ends for Ping {
    fn end(&mut self, error: Option<Error>) {
        self.running = false;
        self.error = error;
    }
}

impl Ping {
    pub fn run(runtime: &Handle, target: String, monobox: MonoBox, source: Source) -> Live<Self> {
        Live::spawn(runtime, Self { running: true, ..Self::default() }, |state| async move {
            let target = host::parse(&target).ok_or(ErrorKind::InvalidHost)?;
            let (system, monobox) = tokio::task::spawn_blocking(move || ((source.system)(&monobox), monobox)).await?;
            let address = address(target, &system, &monobox).await?;
            let local = local_address(address);
            // The core's tun answers echo requests itself when their route has no ICMP support.
            let via = if local.is_some_and(|ip| monobox.owns(ip)) { Some(system.uplink.as_ref().ok_or(ErrorKind::NoNetwork)?) } else { None };
            let local = match via {
                Some(uplink) => Some(uplink.address(address.is_ipv4()).map_err(|_| ErrorKind::NoNetwork)?),
                None => local,
            };
            let nic = local.and_then(|ip| system.holder(&[ip])).map(|nic| nic.name.clone());
            state.send_modify(|s| s.route = Some(Route { address, nic }));
            let mut echo = Echo::new(address, via, REPLY_TIMEOUT).await?;
            let mut ticks = interval(INTERVAL);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            for _ in 0..PING_COUNT {
                ticks.tick().await;
                let reply = echo.send().await;
                state.send_modify(|s| s.replies.push(reply));
            }
            Ok(())
        })
    }

    pub fn figures(&self) -> [Row; 4] {
        let delays: Vec<Duration> = self.replies.iter().filter_map(|reply| reply.delay()).collect();
        let figure = |label, delay: Option<Duration>| Row::new(label, delay.map_or_else(|| NONE.to_owned(), |delay| Outcome::Delay(delay).text()), None);
        let average = delays.iter().sum::<Duration>().checked_div(delays.len() as u32);
        let sent = self.replies.len();
        let lost = sent - delays.len();
        let loss = if sent == 0 { NONE.to_owned() } else { format!("{}%", (lost * 100).div_ceil(sent)) };
        let grade = (lost > 0).then_some(if delays.is_empty() { Grade::Bad } else { Grade::Fair });
        [
            figure("平均", average),
            figure("最低", delays.iter().min().copied()),
            figure("最高", delays.iter().max().copied()),
            Row::new("丢包", loss, grade),
        ]
    }

    pub fn rows(&self) -> Vec<Row> {
        let route = self.route.as_ref();
        vec![
            Row::new("地址", route.map_or_else(|| NONE.to_owned(), |route| route.address.to_string()), None),
            Row::new("网卡", route.and_then(|route| route.nic.clone()).unwrap_or_else(|| NONE.to_owned()), None),
        ]
    }
}

async fn address(target: Host, system: &System, monobox: &MonoBox) -> Result<IpAddr, Error> {
    let domain = match target {
        Host::Address(address) => return Ok(address),
        Host::Domain(domain) => domain,
    };
    let unresolved = |detail: String| Error::new(ErrorKind::Unresolved, detail);
    if monobox.tun.is_some() {
        let uplink = system.uplink.as_ref().ok_or(ErrorKind::NoNetwork)?;
        return dns::resolve(uplink, &domain).await.map_err(|error| unresolved(lifecycle::error::chain(&*error)));
    }
    let found = lookup_host((&*domain, 0)).await.map_err(|error| unresolved(error.to_string()))?.next();
    found.map(|address| address.ip()).ok_or_else(|| unresolved(domain))
}

#[cfg(test)]
mod tests {
    use super::super::Tun;
    use super::*;

    fn values(ping: &Ping) -> [(String, Option<Grade>); 4] {
        ping.figures().map(|row| (row.value, row.grade))
    }

    #[test]
    fn lost_replies_count_as_loss_and_not_as_delay() {
        let ms = |ms| Outcome::Delay(Duration::from_millis(ms));
        let mut ping = Ping::default();
        assert!(values(&ping).iter().all(|(value, grade)| value == NONE && grade.is_none()));
        ping.replies = vec![ms(10), Outcome::Timeout, ms(30)];
        assert_eq!(values(&ping), [("20 ms".into(), None), ("10 ms".into(), None), ("30 ms".into(), None), ("34%".into(), Some(Grade::Fair))]);
        ping.replies = vec![Outcome::Timeout, Outcome::Failed];
        assert_eq!(values(&ping)[0], (NONE.into(), None));
        assert_eq!(values(&ping)[3], ("100%".into(), Some(Grade::Bad)));
    }

    #[tokio::test]
    async fn the_loopback_answers() {
        let mut echo = Echo::new("127.0.0.1".parse().unwrap(), None, REPLY_TIMEOUT).await.unwrap();
        assert!(echo.send().await.delay().is_some());
        assert!(echo.send().await.delay().is_some());
    }

    #[tokio::test]
    async fn a_running_tun_is_never_asked_for_the_address() {
        let tunneled = MonoBox { tun: Some(Tun { addresses: vec!["172.19.0.1".parse().unwrap()], dns: Vec::new() }), ..MonoBox::default() };
        let error = address(Host::Domain("localhost".into()), &System::default(), &tunneled).await.unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::NoNetwork);
        assert!(address(Host::Domain("localhost".into()), &System::default(), &MonoBox::default()).await.unwrap().is_loopback());
        assert!(tunneled.owns("172.19.0.1".parse().unwrap()));
    }
}
