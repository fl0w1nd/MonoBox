use crate::core::connections::Connection;
use crate::remote::{UsageLine, UsageOrigin};
use crate::subscription::SubscriptionInfo;

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = if value >= 100.0 {
        0
    } else if value >= 10.0 {
        1
    } else {
        2
    };
    format!("{value:.decimals$} {}", UNITS[unit])
}

pub fn aligned_bytes(n: u64) -> (String, &'static str) {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return (n.to_string(), UNITS[0]);
    }
    let mut value = n as f64;
    let mut unit = 0;
    while (value * 10.0).round() >= 10240.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    (format!("{value:.1}"), UNITS[unit])
}

pub fn rate(bytes_per_second: u64) -> String {
    format!("{}/s", bytes(bytes_per_second))
}

pub fn delay(ms: u32) -> String {
    format!("{ms} ms")
}

pub fn bitrate(bits_per_second: u64) -> (String, &'static str) {
    const UNITS: [&str; 5] = ["bps", "Kbps", "Mbps", "Gbps", "Tbps"];
    let mut value = bits_per_second as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    let decimals = if unit == 0 || value >= 100.0 {
        0
    } else if value >= 10.0 {
        1
    } else {
        2
    };
    (format!("{value:.decimals$}"), UNITS[unit])
}

pub fn short_duration(duration: std::time::Duration) -> String {
    let ms = duration.as_secs_f64() * 1000.;
    match ms {
        0.0..0.005 => "<0.01 ms".into(),
        0.005..1. => format!("{ms:.2} ms"),
        1.0..10. => format!("{ms:.1} ms"),
        10.0..999.5 => format!("{ms:.0} ms"),
        _ => format!("{:.1} s", ms / 1000.),
    }
}

pub fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn clock(unix_ms: i64) -> String {
    local(unix_ms, "%H:%M:%S")
}

pub fn file_stamp(unix_ms: i64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_millis_opt(unix_ms) {
        chrono::LocalResult::Single(t) | chrono::LocalResult::Ambiguous(t, _) => t.format("%Y-%m-%d-%H%M%S").to_string(),
        chrono::LocalResult::None => unix_ms.to_string(),
    }
}

pub fn date_time(unix_ms: i64) -> String {
    local(unix_ms, "%Y-%m-%d %H:%M")
}

pub fn day_clock(now_ms: i64, unix_ms: i64) -> String {
    local(unix_ms, if date(now_ms) == date(unix_ms) { "%H:%M:%S" } else { day_pattern(now_ms, unix_ms, "%m-%d %H:%M:%S", "%Y-%m-%d %H:%M:%S") })
}

pub fn period(now_ms: i64, since_ms: i64, until_ms: i64) -> String {
    let start = local(since_ms, day_pattern(now_ms, since_ms, "%m-%d %H:%M", "%Y-%m-%d %H:%M"));
    let end = if date(since_ms) == date(until_ms) { hour_minute(until_ms) } else { local(until_ms, day_pattern(now_ms, until_ms, "%m-%d %H:%M", "%Y-%m-%d %H:%M")) };
    format!("{start} – {end}")
}

fn day_pattern(now_ms: i64, unix_ms: i64, this_year: &'static str, any_year: &'static str) -> &'static str {
    if local(now_ms, "%Y") == local(unix_ms, "%Y") { this_year } else { any_year }
}

pub fn hour_minute(unix_ms: i64) -> String {
    local(unix_ms, "%H:%M")
}

pub fn date(unix_ms: i64) -> String {
    local(unix_ms, "%Y-%m-%d")
}

fn local(unix_ms: i64, pattern: &str) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_millis_opt(unix_ms) {
        chrono::LocalResult::Single(t) | chrono::LocalResult::Ambiguous(t, _) => t.format(pattern).to_string(),
        chrono::LocalResult::None => "—".into(),
    }
}

pub fn days_left(now_ms: i64, at_ms: i64) -> i64 {
    const DAY: i64 = 86_400_000;
    ((at_ms - now_ms).max(0) + DAY - 1) / DAY
}

pub fn remaining(now_ms: i64, at_ms: i64) -> String {
    match days_left(now_ms, at_ms) {
        0 => "已到期".into(),
        days => format!("剩余 {days} 天"),
    }
}

fn unit_scale(unit: &str) -> f64 {
    match unit {
        "KB" => 1024f64,
        "MB" => 1024f64.powi(2),
        "GB" => 1024f64.powi(3),
        "TB" => 1024f64.powi(4),
        "PB" => 1024f64.powi(5),
        _ => 1.,
    }
}

pub fn quota(used: u64, total: u64) -> String {
    let whole = bytes(total);
    let (number, unit) = whole.split_once(' ').unwrap_or((whole.as_str(), ""));
    let value = used as f64 / unit_scale(unit);
    if used > 0 && value < 1.0 {
        return format!("{} / {whole}", bytes(used));
    }
    let decimals = if unit == "B" || value >= 100.0 { 0 } else { 1 };
    format!("{value:.decimals$} / {number} {unit}")
}

pub fn subscription_facts(subscription: &SubscriptionInfo, now_ms: i64) -> String {
    let traffic = match (subscription.quota_bytes, subscription.used()) {
        (0, 0) => None,
        (0, used) => Some(format!("已用 {}", bytes(used))),
        (total, used) => Some(quota(used, total)),
    };
    let expiry = subscription.expire_time_ms.map(|at| remaining(now_ms, at));
    [traffic, expiry].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

pub fn subscription_brief(subscription: &SubscriptionInfo, now_ms: i64) -> String {
    let traffic = match subscription.fraction() {
        Some(fraction) => Some(format!("{}%", (fraction * 100.0).round() as u32)),
        None => (subscription.used() > 0).then(|| bytes(subscription.used())),
    };
    let expiry = subscription.expire_time_ms.map(|at| match days_left(now_ms, at) {
        0 => "已到期".to_owned(),
        days => format!("{days} 天"),
    });
    [traffic, expiry].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

pub fn usage_label(line: &UsageLine) -> String {
    let origin = match line.origin {
        UsageOrigin::Profile => "配置",
        UsageOrigin::Provider => "订阅源",
    };
    format!("{origin} {}", line.label)
}

pub fn usage_facts(line: &UsageLine, now_ms: i64) -> String {
    match &line.subscription {
        Ok(Some(subscription)) => subscription_facts(subscription, now_ms),
        Ok(None) => "无流量信息".into(),
        Err(_) => "请求失败".into(),
    }
}

pub fn usage_brief(line: &UsageLine, subscription: &SubscriptionInfo, others: usize, now_ms: i64) -> String {
    let text = format!("{} {}", line.label, subscription_facts(subscription, now_ms));
    if others == 0 { text } else { format!("{text} +{others}") }
}

pub fn usage_lines(lines: &[UsageLine], now_ms: i64) -> String {
    lines.iter().map(|line| format!("{}：{}", usage_label(line), usage_facts(line, now_ms))).collect::<Vec<_>>().join("\n")
}

pub fn ago(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    match minutes {
        0 => "刚刚".into(),
        1..60 => format!("{minutes} 分钟前"),
        60..1440 => format!("{} 小时前", minutes / 60),
        _ => format!("{} 天前", minutes / 1440),
    }
}

pub fn relative(now_ms: i64, at_ms: i64) -> String {
    if at_ms <= now_ms {
        return ago(now_ms - at_ms);
    }
    let minutes = ((at_ms - now_ms) / 60_000).max(1);
    match minutes {
        1..60 => format!("{minutes} 分钟后"),
        60..1440 => format!("{} 小时后", minutes / 60),
        _ => format!("{} 天后", minutes / 1440),
    }
}

pub fn updated_ago(ms: i64) -> String {
    format!("{}更新", ago(ms))
}

pub fn duration(ms: i64) -> String {
    let ms = ms.max(0);
    let s = ms / 1000;
    match ms {
        0..1000 => format!("{ms}ms"),
        1000..60_000 => format!("{:.1}s", ms as f64 / 1000.0),
        60_000..3_600_000 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s / 60 % 60),
    }
}

pub fn elapsed(seconds: i64) -> String {
    let s = seconds.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s / 60 % 60),
    }
}

pub fn elapsed_seconds(start_ms: i64, now_ms: i64) -> i64 {
    (now_ms.div_euclid(1000) - start_ms.div_euclid(1000)).max(0)
}

pub fn uptime(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    let (days, h, m, s) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    match (days, h) {
        (0, 0) => format!("{m:02}:{s:02}"),
        (0, _) => format!("{h}:{m:02}:{s:02}"),
        _ => format!("{days} 天 {h:02}:{m:02}"),
    }
}

pub fn outbound_kind(kind: &str) -> String {
    let name = match kind {
        "direct" => "Direct",
        "block" => "Block",
        "dns" => "DNS",
        "selector" => "Selector",
        "urltest" => "URLTest",
        "socks" => "SOCKS",
        "http" => "HTTP",
        "shadowsocks" => "Shadowsocks",
        "vmess" => "VMess",
        "vless" => "VLESS",
        "trojan" => "Trojan",
        "naive" => "Naive",
        "hysteria" => "Hysteria",
        "hysteria2" => "Hysteria2",
        "shadowtls" => "ShadowTLS",
        "tuic" => "TUIC",
        "anytls" => "AnyTLS",
        "wireguard" => "WireGuard",
        "ssh" => "SSH",
        "tor" => "Tor",
        "tailscale" => "Tailscale",
        "tun" => "TUN",
        "tproxy" => "TProxy",
        other => {
            let mut chars = other.chars();
            return chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
        }
    };
    name.into()
}

pub fn profile_kind(profile: &crate::profiles::Profile) -> &'static str {
    match profile.remote() {
        _ if profile.builtin => "内置",
        Some(_) => "远程",
        None => "本地",
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

pub fn age(c: &Connection, now: i64) -> String {
    match c.closed_at {
        Some(closed) => duration(closed - c.created_at),
        None => elapsed(elapsed_seconds(c.created_at, now)),
    }
}

pub fn protocol(c: &Connection) -> String {
    let mut s = c.network.to_uppercase();
    if !c.protocol.is_empty() {
        s.push('/');
        s.push_str(&c.protocol.to_uppercase());
    }
    s
}

pub fn protocol_long(c: &Connection) -> String {
    let ip = (c.ip_version > 0).then(|| format!("IPv{}", c.ip_version));
    [Some(c.network.to_uppercase()), Some(c.protocol.to_uppercase()), ip]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn labelled(tag: &str, kind: &str) -> String {
    match (tag.is_empty(), kind.is_empty()) {
        (true, _) => String::new(),
        (false, true) => tag.to_owned(),
        (false, false) => format!("{tag} · {}", outbound_kind(kind)),
    }
}

pub fn route(c: &Connection) -> String {
    if c.chain.is_empty() { c.outbound.clone() } else { c.chain.join(" → ") }
}

pub fn spaced(label: &str, text: &str) -> String {
    let (Some(end), Some(start)) = (label.chars().last(), text.chars().next()) else { return format!("{label}{text}") };
    let meet = (end.is_ascii_alphanumeric() && !start.is_ascii()) || (!end.is_ascii() && start.is_ascii_alphanumeric());
    if meet { format!("{label} {text}") } else { format!("{label}{text}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_read_in_milliseconds() {
        assert_eq!(delay(42), "42 ms");
    }

    #[test]
    fn short_durations_keep_two_or_three_digits() {
        for (us, text) in [(0, "<0.01 ms"), (4, "<0.01 ms"), (5, "0.01 ms"), (40, "0.04 ms"), (340, "0.34 ms"), (1_000, "1.0 ms"), (9_940, "9.9 ms"), (9_999, "10.0 ms"), (23_400, "23 ms"), (999_400, "999 ms"), (999_600, "1.0 s"), (10_000_812, "10.0 s")] {
            assert_eq!(short_duration(std::time::Duration::from_micros(us)), text);
        }
    }

    #[test]
    fn times_name_the_day_only_when_it_is_another() {
        use chrono::{Local, TimeZone};
        let at = |y, m, d, h, min| Local.with_ymd_and_hms(y, m, d, h, min, 5).unwrap().timestamp_millis();
        let now = at(2026, 3, 2, 0, 1);
        assert_eq!(day_clock(now, at(2026, 3, 2, 0, 0)), "00:00:05");
        assert_eq!(day_clock(now, at(2026, 3, 1, 23, 59)), "03-01 23:59:05");
        assert_eq!(day_clock(now, at(2025, 12, 31, 23, 59)), "2025-12-31 23:59:05");
        assert_eq!(period(now, at(2026, 3, 1, 8, 0), at(2026, 3, 1, 9, 30)), "03-01 08:00 – 09:30");
        assert_eq!(period(now, at(2025, 12, 31, 8, 0), at(2026, 1, 1, 9, 30)), "2025-12-31 08:00 – 01-01 09:30");
    }

    #[test]
    fn large_counts_are_grouped() {
        assert_eq!([0, 999, 1000, 1234567].map(grouped), ["0", "999", "1,000", "1,234,567"]);
    }

    #[test]
    fn spaces_where_latin_meets_cjk() {
        assert_eq!(spaced("切换模式", "失败"), "切换模式失败");
        assert_eq!(spaced("导入 a.json", "失败"), "导入 a.json 失败");
        assert_eq!(spaced("Wi-Fi", "的代理设置"), "Wi-Fi 的代理设置");
        assert_eq!(spaced("", "失败"), "失败");
    }

    fn connection() -> Connection {
        Connection {
            id: "c".into(), created_at: 10_800, closed_at: None, network: "tcp".into(), ip_version: 0,
            source: String::new(), destination: String::new(), domain: String::new(), protocol: String::new(),
            inbound: String::new(), inbound_type: String::new(), user: String::new(), from_outbound: String::new(),
            outbound: "香港 01".into(), outbound_type: "vless".into(), chain: Vec::new(), rule: String::new(),
            process: None, up_total: 0, down_total: 0, up: 0, down: 0,
        }
    }

    #[test]
    fn relative_times_read_both_ways() {
        let now = 10 * 86_400_000;
        assert_eq!(relative(now, now - 3 * 3_600_000), "3 小时前");
        assert_eq!(relative(now, now + 20_000), "1 分钟后");
        assert_eq!(relative(now, now + 2 * 86_400_000 + 5), "2 天后");
    }

    #[test]
    fn bitrates_keep_three_significant_digits() {
        for (bps, text) in [(850, "850 bps"), (12_340_000, "12.3 Mbps"), (245_300_000, "245 Mbps"), (1_204_000_000, "1.20 Gbps")] {
            let (value, unit) = bitrate(bps);
            assert_eq!(format!("{value} {unit}"), text);
        }
    }

    #[test]
    fn connection_protocol_labels() {
        let mut c = connection();
        for (network, protocol_name, ip_version, short, long) in [
            ("tcp", "tls", 4, "TCP/TLS", "TCP · TLS · IPv4"),
            ("udp", "quic", 6, "UDP/QUIC", "UDP · QUIC · IPv6"),
            ("tcp", "", 0, "TCP", "TCP"),
            ("", "dns", 4, "/DNS", "DNS · IPv4"),
            ("", "", 0, "", ""),
        ] {
            c.network = network.into();
            c.protocol = protocol_name.into();
            c.ip_version = ip_version;
            assert_eq!(protocol(&c), short);
            assert_eq!(protocol_long(&c), long);
        }
    }

    #[test]
    fn connection_tags_and_routes() {
        for (tag, kind, expected) in [("", "vless", ""), ("香港 01", "", "香港 01"), ("香港 01", "vless", "香港 01 · VLESS"), ("自动", "urltest", "自动 · URLTest")] {
            assert_eq!(labelled(tag, kind), expected);
        }
        let mut c = connection();
        assert_eq!(route(&c), "香港 01");
        c.chain = vec!["节点选择".into(), "自动".into(), "香港 01".into()];
        assert_eq!(route(&c), "节点选择 → 自动 → 香港 01");
        c.chain = vec!["Direct".into()];
        assert_eq!(route(&c), "Direct");
    }

    #[test]
    fn connection_age_uses_wall_seconds_until_closed() {
        let mut c = connection();
        for (closed, now, expected) in [(None, 10_999, "0s"), (None, 11_700, "1s"), (None, 9_000, "0s"), (Some(11_650), 99_000, "850ms"), (Some(23_249), 99_000, "12.4s"), (Some(10_799), 99_000, "0ms")] {
            c.closed_at = closed;
            assert_eq!(age(&c, now), expected);
        }
    }

    #[test]
    fn profile_kinds() {
        use crate::profiles::{DEFAULT_ID, Profile, ProfileId, Remote, Source};
        let profile = |id, source| Profile { id, name: "p".into(), builtin: id == DEFAULT_ID, source, file_metadata: None };
        assert_eq!(profile_kind(&profile(DEFAULT_ID, Source::Local)), "内置");
        assert_eq!(profile_kind(&profile(ProfileId::random(), Source::Local)), "本地");
        assert_eq!(profile_kind(&profile(ProfileId::random(), Source::Remote(Remote::new("https://example.com", true, 60, 0)))), "远程");
    }

    #[test]
    fn outbound_kinds() {
        assert_eq!(outbound_kind("vless"), "VLESS");
        assert_eq!(outbound_kind("urltest"), "URLTest");
        assert_eq!(outbound_kind("someday"), "Someday");
        assert_eq!(outbound_kind(""), "");
    }

    #[test]
    fn uptimes() {
        assert_eq!(uptime(0), "00:00");
        assert_eq!(uptime(245_000), "04:05");
        assert_eq!(uptime(3_723_000), "1:02:03");
        assert_eq!(uptime(3 * 86_400_000 + 2 * 3_600_000 + 10 * 60_000), "3 天 02:10");
    }

    #[test]
    fn units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.00 KB");
        assert_eq!(bytes(1536), "1.50 KB");
        assert_eq!(bytes(12 * 1024 + 300), "12.3 KB");
        assert_eq!(bytes(500 * 1024), "500 KB");
        assert_eq!(bytes(5 * 1024 * 1024 * 1024), "5.00 GB");
        assert_eq!(bytes(u64::MAX), "16384 PB");
        assert_eq!(rate(2048), "2.00 KB/s");
    }

    #[test]
    fn elapsed_steps() {
        assert_eq!(elapsed(-1), "0s");
        assert_eq!(elapsed(36), "36s");
        assert_eq!(elapsed(65), "1m 05s");
        assert_eq!(elapsed(7_620), "2h 07m");
        assert_eq!(elapsed_seconds(10_800, 11_700), 1);
        assert_eq!(elapsed_seconds(10_800, 10_999), 0);
        assert_eq!(elapsed_seconds(10_800, 9_000), 0);
    }

    #[test]
    fn durations() {
        assert_eq!(duration(-5), "0ms");
        assert_eq!(duration(850), "850ms");
        assert_eq!(duration(12_449), "12.4s");
        assert_eq!(duration(185_000), "3m 05s");
        assert_eq!(duration(7_620_000), "2h 07m");
        assert_eq!(clock(0).len(), 8);
        assert_eq!(date_time(0).len(), 16);
    }

    #[test]
    fn ago_steps() {
        assert_eq!(ago(-5), "刚刚");
        assert_eq!(ago(59_999), "刚刚");
        assert_eq!(ago(3 * 60_000), "3 分钟前");
        assert_eq!(ago(2 * 3_600_000 + 5), "2 小时前");
        assert_eq!(ago(5 * 86_400_000), "5 天前");
    }

    #[test]
    fn profile_update_age_steps() {
        for (ms, expected) in [
            (-1, "刚刚更新"),
            (59_999, "刚刚更新"),
            (3 * 60_000, "3 分钟前更新"),
            (2 * 3_600_000, "2 小时前更新"),
            (5 * 86_400_000, "5 天前更新"),
        ] {
            assert_eq!(updated_ago(ms), expected);
        }
    }

    #[test]
    fn subscription_facts_show_traffic_then_days() {
        const DAY: i64 = 86_400_000;
        const GB: u64 = 1 << 30;
        let sub = |used, quota_bytes, expire_time_ms| SubscriptionInfo { upload: 0, download: used, quota_bytes, expire_time_ms };
        assert_eq!(subscription_facts(&sub(42 * GB, 100 * GB, Some(12 * DAY)), 0), "42.0 / 100 GB · 剩余 12 天");
        assert_eq!(subscription_facts(&sub(3 * GB, 0, None), 0), "已用 3.00 GB");
        assert_eq!(subscription_facts(&sub(0, 0, Some(DAY)), DAY), "已到期");
        assert_eq!(subscription_facts(&sub(0, 100 * GB, None), 0), "0.0 / 100 GB");
        assert_eq!(subscription_brief(&sub(41 * GB, 100 * GB, Some(44 * DAY)), 0), "41% · 44 天");
        assert_eq!(subscription_brief(&sub(3 * GB, 0, None), 0), "3.00 GB");
        assert_eq!(subscription_brief(&sub(0, 0, Some(DAY)), DAY), "已到期");
    }

    #[test]
    fn usage_text_names_each_origin() {
        const GB: u64 = 1 << 30;
        let quota = SubscriptionInfo { upload: 0, download: 42 * GB, quota_bytes: 100 * GB, expire_time_ms: None };
        let line = |origin, label: &str, subscription| UsageLine { origin, label: label.into(), subscription };
        let lines = [
            line(UsageOrigin::Profile, "same", Ok(Some(quota.clone()))),
            line(UsageOrigin::Provider, "same", Ok(None)),
            line(UsageOrigin::Provider, "b", Err(crate::Error::other("timeout"))),
        ];
        assert_eq!(usage_lines(&lines, 0), "配置 same：42.0 / 100 GB\n订阅源 same：无流量信息\n订阅源 b：请求失败");
        assert_eq!(usage_brief(&lines[0], &quota, 0, 0), "same 42.0 / 100 GB");
        assert_eq!(usage_brief(&lines[0], &quota, 2, 0), "same 42.0 / 100 GB +2");
    }

    #[test]
    fn aligned_bytes_keep_one_decimal_and_carry_into_the_next_unit() {
        const KB: f64 = 1024.0;
        let at = |n: f64| {
            let (value, unit) = aligned_bytes(n as u64);
            format!("{value} {unit}")
        };
        assert_eq!(at(0.0), "0 B");
        assert_eq!(at(1023.0), "1023 B");
        assert_eq!(at(KB), "1.0 KB");
        assert_eq!(at(9.996 * KB), "10.0 KB");
        assert_eq!(at(99.96 * KB), "100.0 KB");
        assert_eq!(at(1023.94 * KB), "1023.9 KB");
        assert_eq!(at(1023.96 * KB), "1.0 MB");
        assert_eq!(at(4.98 * KB * KB), "5.0 MB");
        assert!(at(u64::MAX as f64).ends_with(" PB"));
    }

    #[test]
    fn days_left_round_up() {
        assert_eq!(days_left(0, 0), 0);
        assert_eq!(days_left(0, 1), 1);
        assert_eq!(days_left(0, 86_400_000), 1);
        assert_eq!(days_left(0, 86_400_001), 2);
        assert_eq!(days_left(10, 0), 0);
    }

    #[test]
    fn quotas() {
        const GB: u64 = 1024 * 1024 * 1024;
        assert_eq!(quota(GB * 421 / 10, 100 * GB), "42.1 / 100 GB");
        assert_eq!(quota(GB * 182, 200 * GB), "182 / 200 GB");
        assert_eq!(quota(512 * 1024 * 1024, 2 * GB), "512 MB / 2.00 GB");
        assert_eq!(quota(40 * GB, 1024 * GB), "40.0 GB / 1.00 TB");
        assert_eq!(quota(0, 100 * GB), "0.0 / 100 GB");
    }
}
