//! Tailscale endpoints and Taildrop: streams the page holds while it shows them, and quick calls
//! whose failure is a message.

use std::path::PathBuf;

use app_state::core::{Live, SessionId};
use app_state::core::tailscale::{Download, Inbox, Peer, Ping};
use gpui_kit::{Context, Task};

use super::Model;

impl Model {
    pub fn ping(&self, session: Option<SessionId>, endpoint: &str, address: &str) -> Live<Ping> {
        self.core.ping(session, endpoint.to_owned(), address.to_owned())
    }

    pub fn taildrop_inbox(&self, session: Option<SessionId>, endpoint: &str) -> Live<Inbox> {
        self.core.taildrop_inbox(session, endpoint.to_owned())
    }

    pub fn download_taildrop_file(&self, session: Option<SessionId>, endpoint: &str, name: &str, path: PathBuf) -> Live<Download> {
        self.core.download_taildrop_file(session, endpoint.to_owned(), name.to_owned(), path)
    }

    /// `stable_id`: empty for none.
    pub fn set_exit_node(&mut self, session: Option<SessionId>, endpoint: &str, stable_id: &str, cx: &mut Context<Self>) {
        let call = self.core.set_exit_node(session, endpoint.to_owned(), stable_id.to_owned());
        self.report("切换出口节点", call, cx);
    }

    pub fn tailscale_logout(&mut self, session: Option<SessionId>, endpoint: &str, cx: &mut Context<Self>) {
        let call = self.core.tailscale_logout(session, endpoint.to_owned());
        self.report("退出登录", call, cx);
    }

    pub fn set_force_relay(&mut self, session: Option<SessionId>, on: bool, cx: &mut Context<Self>) {
        let call = self.core.set_force_relay(session, on);
        self.report(if on { "开启强制中继" } else { "关闭强制中继" }, call, cx);
    }

    /// Marks the endpoint's Taildrop inbox read; the task ends with whether the core did.
    pub fn mark_taildrop_read(&mut self, session: Option<SessionId>, endpoint: &str, cx: &mut Context<Self>) -> Task<bool> {
        let call = self.core.mark_taildrop_read(session, endpoint.to_owned());
        self.reported("将 Taildrop 文件标记为已读", call, cx)
    }

    pub fn delete_taildrop_files(&mut self, session: Option<SessionId>, endpoint: &str, names: Vec<String>, cx: &mut Context<Self>) {
        for name in names {
            let call = self.core.delete_taildrop_file(session, endpoint.to_owned(), name.clone());
            self.report(format!("删除 {name}"), call, cx);
        }
    }

    pub fn cancel_taildrop_receiving(&mut self, session: Option<SessionId>, endpoint: &str, sender_id: &str, name: &str, cx: &mut Context<Self>) {
        let call = self.core.cancel_taildrop_receiving(session, endpoint.to_owned(), sender_id.to_owned(), name.to_owned());
        self.report(format!("取消接收 {name}"), call, cx);
    }

    /// Sends the regular files among `paths` to `peer`; returns whether the send started.
    pub fn send_taildrop_files(&mut self, session: Option<SessionId>, endpoint: &str, peer: &Peer, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> bool {
        let sent = self.core.send_files(session, endpoint.to_owned(), peer.stable_id.clone(), peer.name().to_owned(), paths);
        if let Err(error) = &sent {
            self.show_error(format!("发送到 {}", peer.name()), error.clone(), cx);
        }
        sent.is_ok()
    }

    /// Stops a send if it runs and takes it off the list.
    pub fn close_taildrop_send(&mut self, id: u64) {
        self.core.remove_transfer(id);
    }
}

/// Makes Explorer's menu offer Taildrop, pointing at this program, or not, as `on` says.
#[cfg(windows)]
fn apply_taildrop_menu(on: bool) -> std::io::Result<()> {
    std::env::current_exe().and_then(|exe| app_state::taildrop_menu::apply(&exe, on))
}

#[cfg(windows)]
fn taildrop_menu_operation(on: bool) -> &'static str {
    if on { "添加右键菜单" } else { "移除右键菜单" }
}

#[cfg(windows)]
impl Model {
    /// Brings Explorer's menu in line with the loaded setting and shows any write failure.
    pub(super) fn sync_taildrop_menu(&mut self, cx: &mut Context<Self>) {
        if self.settings_error.is_some() {
            return;
        }
        let on = self.settings.taildrop_menu;
        if let Err(error) = apply_taildrop_menu(on) {
            self.show_error(taildrop_menu_operation(on), error, cx);
        }
    }

    /// Saves the setting, then brings Explorer's menu in line with it.
    pub fn set_taildrop_menu(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.update_settings(|s| s.taildrop_menu = on, cx)
            && let Err(error) = apply_taildrop_menu(on)
        {
            self.show_error(taildrop_menu_operation(on), error, cx);
        }
    }

    /// Takes `paths` into the outbox, emptied first when no send dialog is open. Returns whether
    /// a dialog is to open, which `dialog` then stands for.
    pub fn queue_taildrop_files(&mut self, paths: Vec<PathBuf>, dialog: &std::rc::Rc<()>, cx: &mut Context<Self>) -> bool {
        let open = self.taildrop_dialog.upgrade().is_some();
        if !open {
            self.taildrop_outbox = Default::default();
        }
        self.taildrop_outbox.add(paths);
        cx.notify();
        if open {
            return false;
        }
        if self.taildrop_outbox.is_empty() {
            self.show_error(app_state::taildrop_menu::VERB, app_state::ErrorKind::NothingToSend, cx);
            return false;
        }
        self.taildrop_dialog = std::rc::Rc::downgrade(dialog);
        true
    }

    /// Sends the outbox to `peer` of endpoint `tag` on core session `session`, then empties it;
    /// returns whether the send started. The outbox stays as it was otherwise.
    pub fn send_taildrop_outbox(&mut self, session: Option<SessionId>, tag: &str, peer: &Peer, cx: &mut Context<Self>) -> bool {
        let paths = self.taildrop_outbox.paths();
        let sent = self.send_taildrop_files(session, tag, peer, paths, cx);
        if sent {
            self.taildrop_outbox = Default::default();
        }
        sent
    }
}
