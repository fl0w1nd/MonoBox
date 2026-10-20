//! Display text for sizes, rates and times.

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

/// An outbound type as the official clients print it: `vless` → `VLESS`, `urltest` → `URLTest`.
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
        other => {
            let mut chars = other.chars();
            return chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
        }
    };
    name.into()
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn durations() {
        assert_eq!(duration(-5), "0ms");
        assert_eq!(duration(850), "850ms");
        assert_eq!(duration(12_449), "12.4s");
        assert_eq!(duration(185_000), "3m 05s");
        assert_eq!(duration(7_620_000), "2h 07m");
        assert_eq!(clock(0).len(), 8);
    }
}
