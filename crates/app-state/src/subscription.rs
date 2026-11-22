//! Traffic and expiry a subscription server reports in its `subscription-userinfo` response
//! header, e.g. `upload=1; download=2; total=3; expire=1893456000`.
//!
//! Two parties read this header from different URLs: the core, for each remote provider of the
//! running profile ([`crate::core::Provider::subscription`]), and the GUI, for a remote profile's
//! own URL ([`crate::profiles::Remote::subscription`]) and for the remote providers a profile
//! names ([`crate::remote::ProviderUsage`]). Each value belongs to the URL it came from.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionInfo {
    pub upload: u64,
    pub download: u64,
    /// 0 when unknown.
    pub quota_bytes: u64,
    /// Unix ms; None when it does not expire or is unknown.
    pub expire_time_ms: Option<i64>,
}

/// How near a subscription is to its end, by traffic or by date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Fine,
    /// At least 90 % used, or at most 3 days left.
    Low,
    /// Used up, or expired.
    Out,
}

impl SubscriptionInfo {
    /// Byte counts and an expiry in Unix seconds, negatives as 0 and expiry 0 as none. None when
    /// every value is 0: nothing was reported.
    pub fn from_counts(upload: i64, download: i64, quota_bytes: i64, expire_secs: i64) -> Option<Self> {
        let subscription = Self {
            upload: upload.max(0) as u64,
            download: download.max(0) as u64,
            quota_bytes: quota_bytes.max(0) as u64,
            expire_time_ms: (expire_secs > 0).then(|| expire_secs.saturating_mul(1000)),
        };
        (subscription.upload != 0 || subscription.download != 0 || subscription.quota_bytes != 0 || subscription.expire_time_ms.is_some())
            .then_some(subscription)
    }

    /// Parses a `subscription-userinfo` value the way the core does: every match of
    /// `(upload|download|total|expire)\s*=\s*(-?\d+)` in any case, left to right, a later one
    /// replacing an earlier one and a number beyond i64 skipped. None when nothing matches or
    /// every value is 0.
    pub fn from_userinfo(value: &str) -> Option<Self> {
        const KEYS: [&str; 4] = ["upload", "download", "total", "expire"];
        let lower = value.to_ascii_lowercase();
        let bytes = lower.as_bytes();
        let mut counts = [0i64; 4];
        let mut found = false;
        let mut at = 0;
        while at < bytes.len() {
            let matched = KEYS.iter().enumerate().find_map(|(slot, key)| {
                lower[at..].starts_with(key).then(|| assignment(bytes, at + key.len()).map(|(digits, end)| (slot, digits, end)))?
            });
            let Some((slot, digits, end)) = matched else {
                at += 1;
                continue;
            };
            found = true;
            if let Ok(number) = lower[digits].parse::<i64>() {
                counts[slot] = number;
            }
            at = end;
        }
        found.then(|| Self::from_counts(counts[0], counts[1], counts[2], counts[3]))?
    }

    pub fn traffic_standing(&self) -> Standing {
        match self.fraction() {
            Some(f) if f >= 1.0 => Standing::Out,
            Some(f) if f >= 0.9 => Standing::Low,
            _ => Standing::Fine,
        }
    }

    pub fn expiry_standing(&self, now_ms: i64) -> Standing {
        const LOW: i64 = 3 * 86_400_000;
        match self.expire_time_ms {
            Some(at) if at <= now_ms => Standing::Out,
            Some(at) if at - now_ms <= LOW => Standing::Low,
            _ => Standing::Fine,
        }
    }

    /// The worse of the traffic and expiry standings.
    pub fn standing(&self, now_ms: i64) -> Standing {
        match (self.traffic_standing(), self.expiry_standing(now_ms)) {
            (Standing::Out, _) | (_, Standing::Out) => Standing::Out,
            (Standing::Low, _) | (_, Standing::Low) => Standing::Low,
            _ => Standing::Fine,
        }
    }

    pub fn used(&self) -> u64 {
        self.upload.saturating_add(self.download)
    }

    pub fn fraction(&self) -> Option<f32> {
        (self.quota_bytes != 0).then(|| (self.used() as f32 / self.quota_bytes as f32).clamp(0.0, 1.0))
    }
}

/// After a key at `from`: `\s*=\s*-?\d+`. Returns the signed number's range and the end.
fn assignment(bytes: &[u8], from: usize) -> Option<(std::ops::Range<usize>, usize)> {
    let space = |at: usize| (at..bytes.len()).find(|&i| !matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')).unwrap_or(bytes.len());
    let at = space(from);
    if bytes.get(at) != Some(&b'=') {
        return None;
    }
    let start = space(at + 1);
    let digits = if bytes.get(start) == Some(&b'-') { start + 1 } else { start };
    let end = (digits..bytes.len()).find(|&i| !bytes[i].is_ascii_digit()).unwrap_or(bytes.len());
    (end > digits).then_some((start..end, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_turns_low_then_out() {
        const DAY: i64 = 86_400_000;
        let at = |used, expire_time_ms| SubscriptionInfo { upload: 0, download: used, quota_bytes: 100, expire_time_ms };
        assert_eq!(at(89, None).traffic_standing(), Standing::Fine);
        assert_eq!(at(90, None).traffic_standing(), Standing::Low);
        assert_eq!(at(100, None).traffic_standing(), Standing::Out);
        assert_eq!(SubscriptionInfo { quota_bytes: 0, ..at(5, None) }.traffic_standing(), Standing::Fine);
        assert_eq!(at(0, None).expiry_standing(0), Standing::Fine);
        assert_eq!(at(0, Some(4 * DAY)).expiry_standing(0), Standing::Fine);
        assert_eq!(at(0, Some(3 * DAY)).expiry_standing(0), Standing::Low);
        assert_eq!(at(0, Some(DAY)).expiry_standing(DAY), Standing::Out);
        assert_eq!(at(90, Some(DAY)).standing(DAY), Standing::Out);
        assert_eq!(at(90, Some(10 * DAY)).standing(0), Standing::Low);
        assert_eq!(at(10, None).standing(0), Standing::Fine);
    }

    #[test]
    fn subscription_fraction_uses_both_directions_and_caps_at_total() {
        let mut subscription = SubscriptionInfo { upload: 20, download: 30, quota_bytes: 100, expire_time_ms: None };
        assert_eq!(subscription.used(), 50);
        assert_eq!(subscription.fraction(), Some(0.5));
        subscription.quota_bytes = 40;
        assert_eq!(subscription.fraction(), Some(1.0));
        subscription.quota_bytes = 0;
        assert_eq!(subscription.fraction(), None);
        subscription.upload = 0;
        subscription.download = 0;
        subscription.quota_bytes = 100;
        assert_eq!(subscription.fraction(), Some(0.0));
    }

    #[test]
    fn userinfo_parses_like_the_core() {
        let full = SubscriptionInfo { upload: 1, download: 2, quota_bytes: 3, expire_time_ms: Some(1_893_456_000_000) };
        for value in [
            "upload=1; download=2; total=3; expire=1893456000",
            "Upload = 1;Download=2 ; TOTAL=3; expire=1893456000;",
            "upload=1, download=2, total=3, expire=1893456000",
            "upload=1.0; download=2; total=3e0; expire=1893456000; plan=pro",
            "upload=1 download=2 total=3 expire=1893456000",
            "upload=9; download=2; total=3; expire=1893456000; upload=1",
            "upload=1; download=2; total=3; expire=1893456000; total=99999999999999999999",
        ] {
            assert_eq!(SubscriptionInfo::from_userinfo(value), Some(full.clone()), "{value}");
        }
        assert_eq!(
            SubscriptionInfo::from_userinfo("upload=-5; download=7; total=0; expire=0"),
            Some(SubscriptionInfo { upload: 0, download: 7, quota_bytes: 0, expire_time_ms: None }),
        );
        for value in ["", "plan=pro", "upload=; total=x", "upload=0; download=0; total=0; expire=0", "upload=99999999999999999999"] {
            assert_eq!(SubscriptionInfo::from_userinfo(value), None, "{value}");
        }
    }

    #[test]
    fn counts_of_zero_are_nothing_reported() {
        assert_eq!(SubscriptionInfo::from_counts(0, 0, 0, 0), None);
        assert_eq!(SubscriptionInfo::from_counts(0, 0, 100, 0).unwrap().expire_time_ms, None);
        assert_eq!(SubscriptionInfo::from_counts(0, 0, 0, 42).unwrap().expire_time_ms, Some(42_000));
        assert_eq!(SubscriptionInfo::from_counts(-1, -1, -1, -1), None);
    }
}
