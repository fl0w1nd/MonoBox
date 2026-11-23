//! The tun switch: what it shows for the system DNS helperd sets for the tun inbound.

use helper_api::proto::SystemDnsFailure;

/// The failure in full, one fact per line: what did not happen, then the error itself.
pub fn system_dns_problem(failure: Option<&SystemDnsFailure>) -> Option<String> {
    let failure = failure?;
    let what = if failure.removing { "系统 DNS 未能恢复" } else { "系统 DNS 未能接管" };
    Some(format!("{what}\n{}", failure.error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_reads_as_what_did_not_happen_then_the_error() {
        let failure = |removing| SystemDnsFailure { removing, error: "SCDynamicStoreSetValue failed".into() };
        assert_eq!(system_dns_problem(None), None);
        assert_eq!(system_dns_problem(Some(&failure(false))).as_deref(), Some("系统 DNS 未能接管\nSCDynamicStoreSetValue failed"));
        assert_eq!(system_dns_problem(Some(&failure(true))).as_deref(), Some("系统 DNS 未能恢复\nSCDynamicStoreSetValue failed"));
    }
}
