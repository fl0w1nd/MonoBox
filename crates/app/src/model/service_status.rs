use std::collections::HashMap;

use app_state::format::now_ms;
use app_state::service_status::{Check, Probes, Service, Status};
use gpui_kit::{Context, Task};
use helper_api::proto::CoreState;
use tokio::runtime::Handle;

use super::Model;

struct Found {
    check: Check,
    at: i64,
}

pub(super) struct ServiceStatus {
    probes: Probes,
    pending: HashMap<Service, Task<()>>,
    results: HashMap<Service, Found>,
}

impl ServiceStatus {
    pub(super) fn new(runtime: &Handle) -> Self {
        Self { probes: Probes::new(runtime), pending: HashMap::new(), results: HashMap::new() }
    }

    pub(super) fn invalidate(&mut self) {
        self.pending.clear();
        self.results.clear();
    }
}

impl Model {
    pub(super) fn core_run(&self) -> Option<u64> {
        self.status().filter(|status| status.state() == CoreState::Running).map(|status| status.invocation_id)
    }

    pub fn can_check_services(&self) -> bool {
        self.core_run().is_some() && self.runtime.session.is_some()
    }

    pub fn checking_service(&self, service: Service) -> bool {
        self.service_status.pending.contains_key(&service)
    }

    pub fn service_check(&self, service: Service) -> Option<&Check> {
        self.service_status.results.get(&service).map(|found| &found.check)
    }

    pub fn services_checked_at(&self) -> Option<i64> {
        let enabled = self.settings.services.enabled();
        enabled.iter().filter_map(|service| self.service_status.results.get(service)).map(|found| found.at).min()
    }

    pub fn needs_service_check(&self, service: Service) -> bool {
        !self.checking_service(service) && self.service_check(service).is_none()
    }

    pub fn check_services(&mut self, targets: Vec<Service>, refresh: bool, cx: &mut Context<Self>) {
        if !self.can_check_services() {
            return;
        }
        let enabled = self.settings.services.enabled();
        let mut changed = false;
        for service in targets {
            if !enabled.contains(&service) || self.checking_service(service)
                || (!refresh && self.service_check(service).is_some())
            {
                continue;
            }
            let result = self.service_status.probes.start(service);
            let task = cx.spawn(async move |this, cx| {
                let check = result.await.unwrap_or_else(|_| Check::new(Status::Failed));
                this.update(cx, |m, cx| {
                    m.service_status.pending.remove(&service);
                    m.service_status.results.insert(service, Found { check, at: now_ms() });
                    cx.notify();
                }).ok();
            });
            self.service_status.pending.insert(service, task);
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub fn set_service_enabled(&mut self, service: Service, enabled: bool, cx: &mut Context<Self>) {
        self.update_settings(|settings| settings.services.set_enabled(service, enabled), cx);
    }

    pub fn reorder_service(&mut self, service: Service, anchor: Service, after: bool, cx: &mut Context<Self>) {
        self.update_settings(|settings| settings.services.reorder(service, anchor, after), cx);
    }
}
