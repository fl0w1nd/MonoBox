//! Display text for sizes and rates.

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
