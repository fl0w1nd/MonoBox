use app_state::core::dns::{Filter, Period, Query, Reading};
use app_state::core::{Live, SessionId};
use app_state::helper::Connection;
use gpui_kit::{Context, Task};
use helper_api::proto::CoreState;

use super::Model;

impl Model {
    pub fn dns_query_log(&self, session: Option<SessionId>, filter: Filter, period: Period) -> Reading {
        self.core.dns_query_log(session, filter, period)
    }

    pub fn query_dns(&self, session: Option<SessionId>, domain: String, query_type: String) -> Live<Query> {
        self.core.query_dns(session, domain, query_type)
    }

    pub fn clear_dns_cache(&mut self, session: Option<SessionId>, cx: &mut Context<Self>) {
        let call = self.core.clear_dns_cache(session);
        self.report("清除 DNS 缓存", call, cx);
    }

    pub fn clear_dns_query_log(&mut self, session: Option<SessionId>, cx: &mut Context<Self>) -> Task<bool> {
        let call = self.core.clear_dns_query_log(session);
        self.reported("清空查询记录", call, cx)
    }

    pub fn core_ended(&self) -> bool {
        match &self.connection {
            Connection::Connected { status } => matches!(status.state(), CoreState::Stopped | CoreState::Failed),
            Connection::EndpointMissing | Connection::Mismatch => true,
            Connection::Connecting | Connection::Unreachable(_) => false,
        }
    }
}
