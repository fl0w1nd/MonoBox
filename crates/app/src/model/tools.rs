//! Network tests: streams the tools page holds while they run.

use app_state::core::{Live, SessionId};
use app_state::core::tools::{NetworkQuality, Stun};

use super::Model;

impl Model {
    /// `outbound`: empty for the default outbound.
    pub fn network_quality(&self, session: Option<SessionId>, config_url: String, outbound: String, max_runtime: u32, serial: bool, http3: bool) -> Live<NetworkQuality> {
        self.core.network_quality(session, config_url, outbound, max_runtime, serial, http3)
    }

    pub fn stun(&self, session: Option<SessionId>, server: String, outbound: String) -> Live<Stun> {
        self.core.stun(session, server, outbound)
    }
}
