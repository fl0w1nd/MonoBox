//! Tailscale endpoints and Taildrop: streams the page holds while it shows them, and quick calls
//! whose failure is a message.

use std::path::PathBuf;

use app_state::core::Live;
use app_state::core::tailscale::{Download, Inbox, Peer, Ping};
use gpui_kit::Context;

use super::Model;

impl Model {
    pub fn ping(&self, endpoint: &str, address: &str) -> Live<Ping> {
        self.core.ping(endpoint.to_owned(), address.to_owned())
    }

    pub fn taildrop_inbox(&self, endpoint: &str) -> Live<Inbox> {
        self.core.taildrop_inbox(endpoint.to_owned())
    }

    pub fn download_taildrop_file(&self, endpoint: &str, name: &str, path: PathBuf) -> Live<Download> {
        self.core.download_taildrop_file(endpoint.to_owned(), name.to_owned(), path)
    }

    /// Where endpoint `tag` of the selected profile keeps received files, when the profile names
    /// the folder by absolute path.
    pub fn taildrop_folder(&self, endpoint: &str) -> Option<PathBuf> {
        let profile = self.profiles.read(self.settings.selected?).ok()?;
        app_state::core::tailscale::taildrop_folder(&profile, endpoint)
    }

    /// `stable_id`: empty for none.
    pub fn set_exit_node(&mut self, endpoint: &str, stable_id: &str, cx: &mut Context<Self>) {
        let call = self.core.set_exit_node(endpoint.to_owned(), stable_id.to_owned());
        self.report("切换出口节点", call, cx);
    }

    pub fn tailscale_logout(&mut self, endpoint: &str, cx: &mut Context<Self>) {
        let call = self.core.tailscale_logout(endpoint.to_owned());
        self.report("退出登录", call, cx);
    }

    pub fn set_force_relay(&mut self, on: bool, cx: &mut Context<Self>) {
        let call = self.core.set_force_relay(on);
        self.report(if on { "开启强制中继" } else { "关闭强制中继" }, call, cx);
    }

    pub fn mark_taildrop_read(&mut self, endpoint: &str, cx: &mut Context<Self>) {
        let call = self.core.mark_taildrop_read(endpoint.to_owned());
        self.report("标记已读", call, cx);
    }

    pub fn delete_taildrop_files(&mut self, endpoint: &str, names: Vec<String>, cx: &mut Context<Self>) {
        for name in names {
            let call = self.core.delete_taildrop_file(endpoint.to_owned(), name.clone());
            self.report(format!("删除 {name}"), call, cx);
        }
    }

    pub fn cancel_taildrop_receiving(&mut self, endpoint: &str, sender_id: &str, name: &str, cx: &mut Context<Self>) {
        let call = self.core.cancel_taildrop_receiving(endpoint.to_owned(), sender_id.to_owned(), name.to_owned());
        self.report(format!("取消接收 {name}"), call, cx);
    }

    /// Sends the regular files among `paths` to `peer`; returns whether there was one.
    pub fn send_taildrop_files(&mut self, endpoint: &str, peer: &Peer, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> bool {
        let sent = self.core.send_files(endpoint.to_owned(), peer.stable_id.clone(), peer.name().to_owned(), paths);
        if !sent {
            self.show_error(format!("发送到 {}", peer.name()), "没有可发送的文件", cx);
        }
        sent
    }

    /// Stops a send if it runs and takes it off the list.
    pub fn close_taildrop_send(&mut self, id: u64) {
        self.core.close_send(id);
    }
}
