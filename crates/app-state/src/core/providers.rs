use core_client::proto;

use super::{Item, delays::Delays};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    pub tag: String,
    pub kind: String,
    /// Unix ms of the last successful update; None when never.
    pub updated_at: Option<i64>,
    pub updating: bool,
    /// The last update's error; None when it succeeded.
    pub error: Option<String>,
    /// None when the subscription reported no traffic or expiry.
    pub subscription: Option<Subscription>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub upload: u64,
    pub download: u64,
    /// 0 when unknown.
    pub total: u64,
    /// Unix ms; None when it does not expire or is unknown.
    pub expire: Option<i64>,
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

impl Subscription {
    pub fn traffic_standing(&self) -> Standing {
        match self.fraction() {
            Some(f) if f >= 1.0 => Standing::Out,
            Some(f) if f >= 0.9 => Standing::Low,
            _ => Standing::Fine,
        }
    }

    pub fn expiry_standing(&self, now_ms: i64) -> Standing {
        const LOW: i64 = 3 * 86_400_000;
        match self.expire {
            Some(at) if at <= now_ms => Standing::Out,
            Some(at) if at - now_ms <= LOW => Standing::Low,
            _ => Standing::Fine,
        }
    }

    pub fn used(&self) -> u64 {
        self.upload.saturating_add(self.download)
    }

    pub fn fraction(&self) -> Option<f32> {
        (self.total != 0).then(|| (self.used() as f32 / self.total as f32).clamp(0.0, 1.0))
    }
}

impl Provider {
    pub(super) fn from_proto(provider: proto::OutboundProviderStatus, delays: &mut Delays) -> Self {
        let subscription = provider.subscription_info.map(|info| Subscription {
            upload: info.upload.max(0) as u64,
            download: info.download.max(0) as u64,
            total: info.total.max(0) as u64,
            expire: (info.expire_time != 0).then(|| info.expire_time * 1000),
        }).filter(|s| s.upload != 0 || s.download != 0 || s.total != 0 || s.expire.is_some());
        Self {
            tag: provider.tag,
            kind: provider.r#type,
            updated_at: (provider.updated_at != 0).then(|| provider.updated_at * 1000),
            updating: provider.updating,
            error: (!provider.last_error.is_empty()).then_some(provider.last_error),
            subscription,
            items: provider.items.into_iter().map(|i| Item {
                delay: delays.observe(&i.tag, i.url_test_delay, i.url_test_time),
                tag: i.tag,
                kind: i.r#type,
            }).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_turns_low_then_out() {
        const DAY: i64 = 86_400_000;
        let at = |used, expire| Subscription { upload: 0, download: used, total: 100, expire };
        assert_eq!(at(89, None).traffic_standing(), Standing::Fine);
        assert_eq!(at(90, None).traffic_standing(), Standing::Low);
        assert_eq!(at(100, None).traffic_standing(), Standing::Out);
        assert_eq!(Subscription { total: 0, ..at(5, None) }.traffic_standing(), Standing::Fine);
        assert_eq!(at(0, None).expiry_standing(0), Standing::Fine);
        assert_eq!(at(0, Some(4 * DAY)).expiry_standing(0), Standing::Fine);
        assert_eq!(at(0, Some(3 * DAY)).expiry_standing(0), Standing::Low);
        assert_eq!(at(0, Some(DAY)).expiry_standing(DAY), Standing::Out);
    }

    #[test]
    fn subscription_fraction_uses_both_directions_and_caps_at_total() {
        let mut subscription = Subscription { upload: 20, download: 30, total: 100, expire: None };
        assert_eq!(subscription.used(), 50);
        assert_eq!(subscription.fraction(), Some(0.5));
        subscription.total = 40;
        assert_eq!(subscription.fraction(), Some(1.0));
        subscription.total = 0;
        assert_eq!(subscription.fraction(), None);
        subscription.upload = 0;
        subscription.download = 0;
        subscription.total = 100;
        assert_eq!(subscription.fraction(), Some(0.0));
    }

    #[test]
    fn provider_converts_seconds_to_milliseconds_and_preserves_status() {
        let provider = Provider::from_proto(proto::OutboundProviderStatus {
            tag: "remote".into(),
            r#type: "remote".into(),
            updated_at: 1_800_000_123,
            updating: true,
            last_error: "download failed".into(),
            subscription_info: Some(proto::OutboundProviderSubscriptionInfo {
                upload: 20, download: 30, total: 100, expire_time: 1_900_000_123,
            }),
            items: vec![proto::OutboundProviderItem {
                tag: "node".into(), r#type: "shadowsocks".into(), url_test_time: 1_800_000_124, url_test_delay: 42,
            }],
        }, &mut Delays::default());
        assert_eq!(provider.tag, "remote");
        assert_eq!(provider.kind, "remote");
        assert_eq!(provider.updated_at, Some(1_800_000_123_000));
        assert!(provider.updating);
        assert_eq!(provider.error.as_deref(), Some("download failed"));
        assert_eq!(provider.subscription, Some(Subscription {
            upload: 20, download: 30, total: 100, expire: Some(1_900_000_123_000),
        }));
        assert_eq!(provider.items, vec![Item { tag: "node".into(), kind: "shadowsocks".into(), delay: Some(42) }]);
    }

    #[test]
    fn zero_times_and_empty_subscription_are_absent() {
        for subscription_info in [None, Some(proto::OutboundProviderSubscriptionInfo::default())] {
            let provider = Provider::from_proto(proto::OutboundProviderStatus {
                subscription_info, ..Default::default()
            }, &mut Delays::default());
            assert_eq!(provider.updated_at, None);
            assert_eq!(provider.error, None);
            assert_eq!(provider.subscription, None);
        }
        let provider = Provider::from_proto(proto::OutboundProviderStatus {
            subscription_info: Some(proto::OutboundProviderSubscriptionInfo { total: 100, ..Default::default() }),
            ..Default::default()
        }, &mut Delays::default());
        assert_eq!(provider.subscription.unwrap().expire, None);
        let provider = Provider::from_proto(proto::OutboundProviderStatus {
            subscription_info: Some(proto::OutboundProviderSubscriptionInfo { expire_time: 42, ..Default::default() }),
            ..Default::default()
        }, &mut Delays::default());
        assert_eq!(provider.subscription.unwrap().expire, Some(42_000));
    }
}
