//! The main window: helperd and core status, start/stop, the system proxy switch, and profiles.

use app_state::helper::Connection;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use helper_api::proto::{self, CoreState};

use crate::model::Model;

pub struct MainView {
    model: Entity<Model>,
}

impl MainView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self { model }
    }
}

fn state_text(status: &proto::Status) -> String {
    match status.state() {
        CoreState::Stopped => "已停止".into(),
        CoreState::Checking => "检查配置…".into(),
        CoreState::Starting => "启动中…".into(),
        CoreState::Started => "运行中".into(),
        CoreState::Replacing => "切换配置…".into(),
        CoreState::Stopping => "停止中…".into(),
        CoreState::Backoff => {
            format!("已崩溃，{} 秒后第 {} 次重启", status.retry_in_ms.div_ceil(1000), status.backoff_attempt)
        }
        CoreState::Fatal => "已失败".into(),
    }
}

fn connection_text(connection: &Connection) -> String {
    match connection {
        Connection::Connecting => "正在连接 helperd…".into(),
        Connection::NotInstalled => "helperd 未安装".into(),
        Connection::Unreachable(error) => format!("连不上 helperd：{error}"),
        Connection::Connected { version, .. } => format!("helperd {version}"),
    }
}

impl Render for MainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let status = match &m.connection {
            Connection::Connected { status, .. } => Some(status.clone()),
            _ => None,
        };

        // helperd missing, unreachable or older than the bundle.
        let helper_notice: Option<(&str, &str)> = match &m.connection {
            Connection::NotInstalled => {
                Some(("需要先安装 helperd：它以 root 运行，负责启停 sing-box 和设置系统代理。", "安装 helperd"))
            }
            Connection::Unreachable(_) => Some(("连不上 helperd，可以重新安装试试。", "重新安装 helperd")),
            Connection::Connected { .. } if m.outdated => {
                Some(("已安装的 helperd 或 sing-box 与本 app 内置的不同。", "更新 helperd"))
            }
            _ => None,
        };
        let helper_notice = helper_notice.map(|(text, action)| {
            let model = self.model.clone();
            h_flex()
                .id("helper-notice")
                .role(Role::Group)
                .aria_label("helperd")
                .gap_3()
                .p_3()
                .rounded_md()
                .bg(theme.secondary)
                .child(div().flex_1().min_w_0().text_sm().child(text))
                .child(
                    Button::new("install-helper")
                        .flex_shrink_0()
                        .primary()
                        .small()
                        .label(action)
                        .loading(m.installing)
                        .disabled(m.installing || m.bundled.is_none())
                        .on_click(move |_, _, cx| model.update(cx, |m, cx| m.install_helper(cx))),
                )
        });

        // Core status.
        let mut core = v_flex().gap_1().id("core").role(Role::Group).aria_label("核心状态");
        match &status {
            Some(status) => {
                core = core.child(
                    div()
                        .id("core-state")
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .role(Role::Label)
                        .aria_label(state_text(status))
                        .child(state_text(status)),
                );
                if let Some(api) = &status.api {
                    core = core.child(div().text_sm().text_color(muted).child(format!(
                        "sing-box {} · pid {} · API 127.0.0.1:{}",
                        status.core_version, status.pid, api.port
                    )));
                }
                if !status.last_error.is_empty() {
                    core = core.child(div().text_sm().text_color(danger).child(status.last_error.clone()));
                }
                let crashed = matches!(status.state(), CoreState::Fatal | CoreState::Backoff);
                if let (true, Some(exit)) = (crashed, &status.last_exit)
                    && !exit.stderr_tail.is_empty()
                {
                    core = core.child(
                        div()
                            .text_xs()
                            .font_family("Menlo")
                            .text_color(muted)
                            .whitespace_normal()
                            .child(exit.stderr_tail.clone()),
                    );
                }
                for rewrite in &status.rewrites {
                    core = core.child(div().text_xs().text_color(muted).child(format!("配置改写：{rewrite}")));
                }
            }
            None => core = core.child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("—")),
        }

        // Controls.
        let can_act = m.connected() && !m.busy;
        let running = m.running();
        let selected = m.settings.selected.clone();
        let start_label = if running { "应用所选配置" } else { "启动" };
        let model = self.model.clone();
        let start = Button::new("start")
            .primary()
            .label(start_label)
            .loading(m.busy)
            .disabled(!can_act || selected.is_none())
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.start(cx)));
        let model = self.model.clone();
        let restart = Button::new("restart")
            .label("重启")
            .disabled(!can_act || !running)
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.restart(cx)));
        let model = self.model.clone();
        let stop = Button::new("stop")
            .danger()
            .label("停止")
            .disabled(!can_act || !running)
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.stop(cx)));

        let model = self.model.clone();
        let proxy_switch = Switch::new("system-proxy")
            .label("系统代理")
            .checked(m.settings.system_proxy)
            .on_click(move |on, _, cx| model.update(cx, |m, cx| m.set_system_proxy(*on, cx)));
        let proxy_detail: Option<(String, bool)> = match (m.settings.system_proxy, &m.proxy) {
            (false, _) => None,
            (true, None) => Some(("等待 helperd…".into(), false)),
            (true, Some(state)) if !state.error.is_empty() => Some((state.error.clone(), true)),
            (true, Some(state)) if !state.applied.is_empty() => Some((format!("已设置：{}", state.applied.join("、")), false)),
            (true, Some(_)) => Some(("核心运行后生效".into(), false)),
        };
        let proxy = v_flex()
            .gap_1()
            .child(proxy_switch)
            .children(proxy_detail.map(|(text, error)| {
                div().text_sm().text_color(if error { danger } else { muted }).child(text)
            }));

        let message = m.message.clone().map(|msg| {
            div()
                .id("message")
                .text_sm()
                .text_color(if msg.error { danger } else { muted })
                .role(Role::Status)
                .aria_label(msg.text.clone())
                .child(msg.text)
        });

        // Profiles.
        let model = self.model.clone();
        let import = Button::new("import")
            .small()
            .label("导入…")
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.import(cx)));
        let rows: Vec<AnyElement> = m
            .list
            .iter()
            .enumerate()
            .map(|(i, profile)| {
                let is_selected = selected.as_deref() == Some(profile.name.as_str());
                let name: SharedString = profile.name.clone().into();
                let subtitle = profile.proxy_inbound.clone().unwrap_or_else(|| "没有 mixed/http/socks 入站，不能设系统代理".into());
                let (select_model, remove_model) = (self.model.clone(), self.model.clone());
                let (select_name, remove_name) = (name.clone(), name.clone());
                h_flex()
                    .id(("profile", i))
                    .role(Role::ListItem)
                    .aria_label(name.clone())
                    .px_3()
                    .py_2()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when_selected(is_selected, theme.list_active)
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(move |_, _, cx| select_model.update(cx, |m, cx| m.select(&select_name, cx)))
                    .child(
                        v_flex()
                            .flex_1()
                            .child(div().font_weight(FontWeight::MEDIUM).child(name))
                            .child(div().text_xs().text_color(muted).child(subtitle)),
                    )
                    .child(
                        Button::new(("remove", i))
                            .ghost()
                            .xsmall()
                            .label("删除")
                            .on_click(move |_, _, cx| remove_model.update(cx, |m, cx| m.remove(&remove_name, cx))),
                    )
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty().then(|| div().text_sm().text_color(muted).child("还没有配置。点“导入…”选择 sing-box JSON 文件。"));

        v_flex()
            .id("main")
            .role(Role::Application)
            .aria_label("gpui-box")
            .size_full()
            .p_5()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_xl().font_weight(FontWeight::BOLD).child("gpui-box"))
                    .child(div().text_sm().text_color(muted).child(connection_text(&m.connection))),
            )
            .children(helper_notice)
            .child(core)
            .child(h_flex().gap_2().child(start).child(restart).child(stop))
            .child(proxy)
            .children(message)
            .child(div().h_px().bg(theme.border))
            .child(
                h_flex()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("配置"))
                    .child(import),
            )
            .child(
                v_flex()
                    .id("profiles")
                    .role(Role::List)
                    .aria_label("配置列表")
                    .flex_1()
                    .overflow_y_scroll()
                    .gap_1()
                    .children(rows)
                    .children(empty),
            )
    }
}

trait WhenSelected: Styled + Sized {
    fn when_selected(self, selected: bool, color: gpui_kit::Hsla) -> Self {
        if selected { self.bg(color) } else { self }
    }
}

impl<T: Styled> WhenSelected for T {}
