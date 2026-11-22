//! The core's network tests: network quality (capacity and responsiveness, after Apple's
//! `networkQuality`) and STUN (the external address and how the NAT maps and filters).

use core_client::proto;

use super::Grade;
use crate::Error;

pub const QUALITY_CONFIG_URL: &str = "https://mensura.cdn-apple.com/api/v1/gm/config";
pub const STUN_SERVER: &str = "stun.voipgate.com:3478";
/// The longest a network quality test may run, in seconds.
pub const QUALITY_RUNTIMES: [u32; 3] = [20, 30, 60];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QualityPhase {
    #[default]
    Idle,
    Download,
    Upload,
    Done,
}

/// How far a measurement can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accuracy {
    Low,
    Medium,
    High,
}

impl Accuracy {
    fn parse(code: i32) -> Self {
        match code {
            2 => Self::High,
            1 => Self::Medium,
            _ => Self::Low,
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::High => "高",
            Self::Medium => "中",
            Self::Low => "低",
        }
    }

    pub fn grade(self) -> Grade {
        match self {
            Self::High => Grade::Good,
            Self::Medium => Grade::Fair,
            Self::Low => Grade::Bad,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accuracies {
    pub download: Accuracy,
    pub upload: Accuracy,
    pub download_rpm: Accuracy,
    pub upload_rpm: Accuracy,
}

/// A network quality test; the figures are 0 until measured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetworkQuality {
    pub running: bool,
    /// The core has reported a measurement.
    pub reported: bool,
    pub phase: QualityPhase,
    /// Bits per second.
    pub download: u64,
    pub upload: u64,
    /// Round trips per minute under load.
    pub download_rpm: u32,
    pub upload_rpm: u32,
    pub idle_latency_ms: u32,
    pub elapsed_ms: u64,
    /// With the final result.
    pub accuracy: Option<Accuracies>,
    pub error: Option<Error>,
}

impl NetworkQuality {
    pub(super) fn started() -> Self {
        Self { running: true, ..Self::default() }
    }

    /// `phase` is being measured now.
    pub fn measuring(&self, phase: QualityPhase) -> bool {
        self.running && self.accuracy.is_none() && self.phase == phase
    }

    pub(super) fn apply(&mut self, p: proto::NetworkQualityTestProgress) {
        // A failure carries no figures: the last ones stay.
        if !p.error.is_empty() {
            self.error = Some(Error::other(p.error));
            return;
        }
        self.reported = true;
        self.phase = match p.phase {
            1 => QualityPhase::Download,
            2 => QualityPhase::Upload,
            3 => QualityPhase::Done,
            _ => QualityPhase::Idle,
        };
        self.download = p.download_capacity.max(0) as u64;
        self.upload = p.upload_capacity.max(0) as u64;
        self.download_rpm = p.download_rpm.max(0) as u32;
        self.upload_rpm = p.upload_rpm.max(0) as u32;
        self.idle_latency_ms = p.idle_latency_ms.max(0) as u32;
        // The final result has no elapsed time.
        if p.elapsed_ms > 0 {
            self.elapsed_ms = p.elapsed_ms as u64;
        }
        if p.is_final {
            self.phase = QualityPhase::Done;
            self.accuracy = Some(Accuracies {
                download: Accuracy::parse(p.download_capacity_accuracy),
                upload: Accuracy::parse(p.upload_capacity_accuracy),
                download_rpm: Accuracy::parse(p.download_rpm_accuracy),
                upload_rpm: Accuracy::parse(p.upload_rpm_accuracy),
            });
        }
    }
}

impl super::Ends for NetworkQuality {
    fn end(&mut self, error: Option<Error>) {
        self.running = false;
        if error.is_some() {
            self.error = error;
        }
    }
}

/// How a NAT maps or filters (RFC 4787).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nat {
    EndpointIndependent,
    AddressDependent,
    AddressAndPortDependent,
    Unknown,
}

impl Nat {
    /// `None` until detected.
    fn mapping(code: i32) -> Option<Self> {
        match code {
            0 => None,
            2 => Some(Self::EndpointIndependent),
            3 => Some(Self::AddressDependent),
            4 => Some(Self::AddressAndPortDependent),
            _ => Some(Self::Unknown),
        }
    }

    fn filtering(code: i32) -> Option<Self> {
        match code {
            0 => None,
            1 => Some(Self::EndpointIndependent),
            2 => Some(Self::AddressDependent),
            3 => Some(Self::AddressAndPortDependent),
            _ => Some(Self::Unknown),
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::EndpointIndependent => "端点无关",
            Self::AddressDependent => "地址相关",
            Self::AddressAndPortDependent => "地址和端口相关",
            Self::Unknown => "未知",
        }
    }

    pub fn grade(self) -> Option<Grade> {
        match self {
            Self::EndpointIndependent => Some(Grade::Good),
            Self::AddressDependent => Some(Grade::Fair),
            Self::AddressAndPortDependent => Some(Grade::Bad),
            Self::Unknown => None,
        }
    }
}

/// A STUN test.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stun {
    pub running: bool,
    /// The core has reported a result.
    pub reported: bool,
    /// The address the server saw.
    pub address: String,
    pub latency_ms: u32,
    pub mapping: Option<Nat>,
    pub filtering: Option<Nat>,
    /// With the final result: whether the server can tell how the NAT behaves.
    pub nat_detectable: Option<bool>,
    pub error: Option<Error>,
}

impl Stun {
    pub(super) fn started() -> Self {
        Self { running: true, ..Self::default() }
    }

    pub(super) fn apply(&mut self, p: proto::StunTestProgress) {
        if !p.error.is_empty() {
            self.error = Some(Error::other(p.error));
            return;
        }
        self.reported = true;
        if !p.external_addr.is_empty() {
            self.address = p.external_addr;
        }
        if p.latency_ms > 0 {
            self.latency_ms = p.latency_ms as u32;
        }
        // Zero is "not yet" until the final result says the NAT was examined.
        let examined = p.is_final && p.nat_type_supported;
        self.mapping = Nat::mapping(p.nat_mapping).or(examined.then_some(Nat::Unknown));
        self.filtering = Nat::filtering(p.nat_filtering).or(examined.then_some(Nat::Unknown));
        if p.is_final {
            self.nat_detectable = Some(p.nat_type_supported);
        }
    }
}

impl super::Ends for Stun {
    fn end(&mut self, error: Option<Error>) {
        self.running = false;
        if error.is_some() {
            self.error = error;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Ends;

    #[test]
    fn quality_keeps_the_elapsed_time_and_figures_through_the_final_result_and_failures() {
        let mut test = NetworkQuality::started();
        test.apply(proto::NetworkQualityTestProgress { phase: 1, download_capacity: 80_000_000, elapsed_ms: 4200, ..Default::default() });
        assert!(test.measuring(QualityPhase::Download));
        test.apply(proto::NetworkQualityTestProgress {
            phase: 3,
            download_capacity: 90_000_000,
            upload_capacity: 20_000_000,
            download_rpm: 800,
            is_final: true,
            download_capacity_accuracy: 2,
            upload_capacity_accuracy: 1,
            ..Default::default()
        });
        assert_eq!(test.elapsed_ms, 4200);
        assert_eq!(test.download, 90_000_000);
        let accuracy = test.accuracy.unwrap();
        assert_eq!((accuracy.download, accuracy.upload, accuracy.upload_rpm), (Accuracy::High, Accuracy::Medium, Accuracy::Low));
        assert!(!test.measuring(QualityPhase::Done));
        test.apply(proto::NetworkQualityTestProgress { is_final: true, error: "timeout".into(), ..Default::default() });
        assert_eq!(test.download, 90_000_000);
        assert_eq!(test.error.as_ref().and_then(Error::detail), Some("timeout"));
        test.end(None);
        assert!(!test.running);
        assert_eq!(test.error.as_ref().and_then(Error::detail), Some("timeout"));
    }

    #[test]
    fn stun_reads_mapping_and_filtering_codes_apart() {
        let mut test = Stun::started();
        test.apply(proto::StunTestProgress { phase: 0, external_addr: "1.2.3.4:5".into(), latency_ms: 30, ..Default::default() });
        assert_eq!((test.mapping, test.filtering, test.nat_detectable), (None, None, None));
        test.apply(proto::StunTestProgress { phase: 3, nat_mapping: 2, nat_filtering: 3, is_final: true, nat_type_supported: true, ..Default::default() });
        assert_eq!(test.mapping, Some(Nat::EndpointIndependent));
        assert_eq!(test.filtering, Some(Nat::AddressAndPortDependent));
        assert_eq!(test.nat_detectable, Some(true));
        assert_eq!(Nat::mapping(1), Some(Nat::Unknown));
        assert_eq!(Nat::filtering(4), Some(Nat::Unknown));
    }

    #[test]
    fn stun_tells_an_unknown_nat_from_one_not_examined() {
        let mut test = Stun::started();
        test.apply(proto::StunTestProgress { phase: 3, is_final: true, nat_type_supported: true, nat_filtering: 1, ..Default::default() });
        assert_eq!((test.mapping, test.filtering), (Some(Nat::Unknown), Some(Nat::EndpointIndependent)));
        let mut test = Stun::started();
        test.apply(proto::StunTestProgress { phase: 3, is_final: true, nat_type_supported: false, ..Default::default() });
        assert_eq!((test.mapping, test.filtering, test.nat_detectable), (None, None, Some(false)));
    }
}
