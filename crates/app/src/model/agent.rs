use std::net::Ipv4Addr;

use app_state::agent::{self, Key, MissingKey, Preferences};
use app_state::paths::InterfaceAddress;
use gpui_kit::Context;

use super::Model;

impl Model {
    pub fn agent_on(&self) -> bool {
        self.agent.is_on()
    }

    pub fn set_agent_on(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on {
            self.agent.stop();
        } else {
            self.message = None;
            self.fill_empty_secrets(cx);
            if let (Err(MissingKey), Some(error)) = (self.agent.start(self.settings.agent.clone()), self.settings_error.clone()) {
                self.fail(START_AGENT, error);
            }
        }
        cx.notify();
    }

    pub fn set_agent_preferences(&mut self, change: impl FnOnce(&mut Preferences), cx: &mut Context<Self>) -> bool {
        self.update_settings(|s| change(&mut s.agent), cx)
    }

    pub fn reset_agent_key(&mut self, cx: &mut Context<Self>) {
        self.set_agent_preferences(|agent| agent.key = Key::random(), cx);
    }

    pub fn agent_addresses(&self) -> Vec<InterfaceAddress> {
        let mut addresses = vec![InterfaceAddress { name: "本机".into(), ip: Ipv4Addr::LOCALHOST }];
        if self.settings.agent.allow_lan {
            addresses.extend(self.lan_addresses());
        }
        addresses
    }

    pub fn agent_url(&self, address: &InterfaceAddress) -> String {
        agent::url(address.ip, self.settings.agent.port)
    }
}

pub(super) const START_AGENT: &str = "开启 Agent 服务";
