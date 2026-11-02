//! Display text for sizes, rates and times.

pub use lifecycle::service_settings::spaced;

/// `1023 B`, `1.0 KB`, `12.3 MB`, `1.50 GB`: three significant digits, binary units.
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

pub fn rate(bytes_per_second: u64) -> String {
    format!("{}/s", bytes(bytes_per_second))
}

/// Local wall-clock time of a Unix millisecond timestamp: `14:03:22`.
pub fn clock(unix_ms: i64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_millis_opt(unix_ms) {
        chrono::LocalResult::Single(t) | chrono::LocalResult::Ambiguous(t, _) => t.format("%H:%M:%S").to_string(),
        chrono::LocalResult::None => "—".into(),
    }
}

/// Local time for a file name: `2026-10-21-140322`.
pub fn file_stamp(unix_ms: i64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_millis_opt(unix_ms) {
        chrono::LocalResult::Single(t) | chrono::LocalResult::Ambiguous(t, _) => t.format("%Y-%m-%d-%H%M%S").to_string(),
        chrono::LocalResult::None => unix_ms.to_string(),
    }
}

/// Local date and time: `2026-10-21 14:03`.
pub fn date_time(unix_ms: i64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_millis_opt(unix_ms) {
        chrono::LocalResult::Single(t) | chrono::LocalResult::Ambiguous(t, _) => t.format("%Y-%m-%d %H:%M").to_string(),
        chrono::LocalResult::None => "—".into(),
    }
}

/// How long ago, roughly: `刚刚`, `3 分钟前`, `2 小时前`, `5 天前`.
pub fn ago(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    match minutes {
        0 => "刚刚".into(),
        1..60 => format!("{minutes} 分钟前"),
        60..1440 => format!("{} 小时前", minutes / 60),
        _ => format!("{} 天前", minutes / 1440),
    }
}

/// `850ms`, `12.4s`, `3m 05s`, `2h 07m`.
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

/// Whole seconds of something still going, for a display that steps once a second: `0s`, `36s`,
/// `1m 05s`, `2h 07m`.
pub fn elapsed(seconds: i64) -> String {
    let s = seconds.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s / 60 % 60),
    }
}

/// Whole wall-clock seconds from `start_ms` to `now_ms`. Counting whole seconds of the clock
/// rather than of the span makes every running timer step at the same instant.
pub fn elapsed_seconds(start_ms: i64, now_ms: i64) -> i64 {
    (now_ms.div_euclid(1000) - start_ms.div_euclid(1000)).max(0)
}

/// How long something has been running, as a clock: `04:05`, `1:02:03`, `3 天 02:10`.
pub fn uptime(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    let (days, h, m, s) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    match (days, h) {
        (0, 0) => format!("{m:02}:{s:02}"),
        (0, _) => format!("{h}:{m:02}:{s:02}"),
        _ => format!("{days} 天 {h:02}:{m:02}"),
    }
}

/// An outbound type for display: `vless` → `VLESS`, `urltest` → `URLTest`.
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

/// Milliseconds since the Unix epoch.
/// Where a profile comes from; each place adds its own facts after it.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_kinds() {
        use crate::profiles::{DEFAULT_ID, Profile, Remote, Source};
        let profile = |id, source| Profile { id, name: "p".into(), builtin: id == DEFAULT_ID, source };
        assert_eq!(profile_kind(&profile(DEFAULT_ID, Source::Local)), "内置");
        assert_eq!(profile_kind(&profile(7, Source::Local)), "本地");
        assert_eq!(profile_kind(&profile(7, Source::Remote(Remote::new("https://example.com", true, 60, 0)))), "远程");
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
        // 0.9 s after a start at x.8 s is already a whole second on the clock.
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
}
