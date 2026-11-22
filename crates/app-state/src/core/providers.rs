use core_client::proto;

use super::{Item, delays::Delays};
use crate::subscription::SubscriptionInfo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    pub tag: String,
    pub kind: String,
    /// Unix ms of the last successful update; None when never.
    pub updated_at: Option<i64>,
    pub updating: bool,
    /// The last update's error; None when it succeeded.
    pub error: Option<String>,
    /// What the core read from the provider URL's `subscription-userinfo`; None when it reported
    /// no traffic or expiry.
    pub subscription: Option<SubscriptionInfo>,
    pub items: Vec<Item>,
}

impl Provider {
    pub(super) fn from_proto(provider: proto::OutboundProviderStatus, delays: &mut Delays) -> Self {
        let subscription = provider.subscription_info
            .and_then(|info| SubscriptionInfo::from_counts(info.upload, info.download, info.total, info.expire_time));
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
        assert_eq!(provider.subscription, Some(SubscriptionInfo {
            upload: 20, download: 30, quota_bytes: 100, expire_time_ms: Some(1_900_000_123_000),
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
        assert_eq!(provider.subscription.unwrap().expire_time_ms, None);
        let provider = Provider::from_proto(proto::OutboundProviderStatus {
            subscription_info: Some(proto::OutboundProviderSubscriptionInfo { expire_time: 42, ..Default::default() }),
            ..Default::default()
        }, &mut Delays::default());
        assert_eq!(provider.subscription.unwrap().expire_time_ms, Some(42_000));
    }
}
