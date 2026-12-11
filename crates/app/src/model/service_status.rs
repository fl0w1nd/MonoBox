use std::collections::HashMap;

use app_state::core::{SessionId, Tailscale};
use app_state::service_status::{Check, Probes, Service, Status};
use gpui_kit::{Context, Task};
use helper_api::proto::CoreState;
use tokio::runtime::Handle;

use super::Model;

pub(super) struct ServiceStatus {
    probes: Probes,
    pending: HashMap<Service, Task<()>>,
    results: HashMap<Service, Check>,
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

pub(super) fn exit_nodes_changed(before: &Tailscale, after: &Tailscale) -> bool {
    fn exits(state: &Tailscale) -> impl Iterator<Item = (&str, &str)> {
        state.endpoints.iter().filter_map(|endpoint| {
            Some((endpoint.tag.as_str(), endpoint.exit_node.as_ref()?.stable_id.as_str()))
        })
    }
    exits(before).ne(exits(after))
}

impl Model {
    pub(super) fn service_route(&self) -> Option<(SessionId, u64)> {
        let status = self.status()?;
        (status.state() == CoreState::Running).then_some((self.runtime.session?, status.invocation_id))
    }

    pub fn can_check_services(&self) -> bool {
        self.service_route().is_some()
    }

    pub fn checking_service(&self, service: Service) -> bool {
        self.service_status.pending.contains_key(&service)
    }

    pub fn service_check(&self, service: Service) -> Option<&Check> {
        self.service_status.results.get(&service)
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
                    m.service_status.results.insert(service, check);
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
