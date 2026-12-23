use app_state::core::Live;
use app_state::diagnostics::{Details, Diagnosis, Lookup, MonoBox, Ping, Tun};
use app_state::helper::{Health, status_line};
use helper_api::proto::{CoreState, DnsMode, PortKind};

use super::Model;

impl Model {
    pub fn read_network(&self, previous: Diagnosis) -> Live<Diagnosis> {
        Diagnosis::read(&self.tokio, previous, self.diagnosed_state(), crate::DIAGNOSTICS)
    }

    pub fn check_network(&self, previous: Diagnosis) -> Live<Diagnosis> {
        Diagnosis::check(&self.tokio, previous, self.diagnosed_state(), crate::DIAGNOSTICS)
    }

    pub fn network_details(&self, previous: Details) -> Live<Details> {
        Details::read(&self.tokio, previous, crate::DIAGNOSTICS)
    }

    pub fn look_up(&self, domain: String, server: String) -> Live<Lookup> {
        Lookup::run(&self.tokio, domain, server, self.diagnosed_state(), crate::DIAGNOSTICS)
    }

    pub fn ping_host(&self, target: String) -> Live<Ping> {
        Ping::run(&self.tokio, target, self.diagnosed_state(), crate::DIAGNOSTICS)
    }

    pub fn recent_core_output(&self) -> String {
        app_state::startup::recent_output(&self.startup.borrow(), &self.logs.borrow())
    }

    fn diagnosed_state(&self) -> MonoBox {
        let (core, health) = status_line(&self.connection);
        let running = self.core_state() == Some(CoreState::Running);
        let tun = self.running_tun().filter(|_| running).map(|tun| Tun {
            addresses: tun.address.iter().filter_map(|prefix| prefix.split('/').next()?.parse().ok()).collect(),
            dns: if tun.dns_mode() == DnsMode::Disabled { Vec::new() } else { tun.dns_address.iter().filter_map(|ip| ip.parse().ok()).collect() },
        });
        let occupied = self.status().and_then(|status| status.unavailable_ports.iter().find(|port| port.kind() == PortKind::Proxy));
        MonoBox {
            core,
            core_failed: health == Health::Failed,
            core_version: self.core_version(),
            system_proxy: self.settings.system_proxy,
            proxy_port: self.running_overrides().filter(|_| running).map(|overrides| overrides.proxy_port as u16),
            occupied_proxy_port: occupied.map(|port| port.port as u16),
            tun,
        }
    }
}
