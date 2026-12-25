use app_state::agent::{Access, instructions};
use app_state::dashboard::shown_lan_address;
use app_state::paths::InterfaceAddress;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::drawer;
use super::network::{parse_port, rejected_text};
use super::picker::{self, Picker, PickerItem};
use super::tools::{option_group, option_row, stacked_field};
use super::widgets::RaisedButton as _;
use super::widgets::{
    ALERT_HEIGHT, CONTROL_HEIGHT, CONTROL_RADIUS, Recessed, Segmented, TactileSwitch, action_button, centered_top, copy, copy_action_button, copy_icon, primary_button, text_input,
};
use crate::assets::AppIcon;
use crate::model::Model;

const PORT_WIDTH: f32 = 96.;
const FIELD_GAP: f32 = 6.;
const START_HEIGHT: f32 = 316.;
const START_WARNINGS: [&str; 3] = [
    "第三方 Agent 可读取配置文件、节点凭据、订阅地址、连接记录、DNS 查询记录及日志等敏感信息，并可发起网络诊断与测速。这些数据可能被发送至第三方服务或云端模型。",
    "开启完全控制后，Agent 还可修改配置及应用选项、控制核心运行，相关操作可能导致网络中断或配置丢失。",
    "请仅向可信的 Agent 提供访问密钥，并自行评估第三方服务的数据处理方式及相关风险。",
];
const COPY_INSTRUCTIONS: &str = "agent-copy-instructions";
const ACCESS: [(Access, &str); 2] = [(Access::ReadOnly, "只读"), (Access::Full, "完全控制")];

pub struct AgentView {
    model: Entity<Model>,
    port: Entity<InputState>,
    port_error: Option<&'static str>,
    key: Entity<InputState>,
    address: Option<SharedString>,
    never_ask: bool,
}

impl AgentView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = &model.read(cx).settings.agent;
        let (port, key) = (saved.port.to_string(), saved.key.expose().to_owned());
        let port = cx.new(|cx| InputState::new(window, cx).default_value(port).validate(|text, _| text.chars().all(|c| c.is_ascii_digit())));
        let key = cx.new(|cx| InputState::new(window, cx).masked(true).default_value(key));
        cx.subscribe_in(&port, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                this.port_error = None;
                cx.notify();
            }
            InputEvent::Blur | InputEvent::PressEnter { .. } => this.commit_port(window, cx),
            InputEvent::Focus => {}
        })
        .detach();
        cx.observe_in(&model, window, |this, _, window, cx| {
            this.show_key(window, cx);
            cx.notify();
        })
        .detach();
        Self { model, port, port_error: None, key, address: None, never_ask: false }
    }

    pub fn show_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_port(window, cx);
        self.show_key(window, cx);
        self.key.update(cx, |key, cx| key.set_masked(true, window, cx));
    }

    pub fn save_draft(&self, cx: &mut App) {
        if let Ok(port) = parse_port(&self.port.read(cx).value()) {
            self.model.update(cx, |m, cx| m.set_agent_preferences(|agent| agent.port = port, cx));
        }
    }

    fn commit_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.port_error = parse_port(&self.port.read(cx).value()).err();
        if self.port_error.is_none() {
            self.save_draft(cx);
            self.show_port(window, cx);
        }
        cx.notify();
    }

    fn show_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.port_error = None;
        let saved = self.model.read(cx).settings.agent.port.to_string();
        show(&self.port, saved, window, cx);
    }

    fn show_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.model.read(cx).settings.agent.key.expose().to_owned();
        show(&self.key, saved, window, cx);
    }

    fn confirm_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.never_ask = false;
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, window, cx| {
            let never_ask = {
                let view = view.clone();
                Checkbox::new("agent-never-ask").label("不再提示").checked(view.read(cx).never_ask).on_click(move |on: &bool, window, cx| {
                    view.update(cx, |this, _| this.never_ask = *on);
                    window.refresh();
                })
            };
            let view = view.clone();
            alert
                .confirm()
                .margin_top(centered_top(window, START_HEIGHT))
                .entrance(DialogEntrance::FadeSlide)
                .title("开启 Agent 服务？")
                .description(v_flex().gap_3().children(START_WARNINGS).child(never_ask))
                .ok_text("开启服务")
                .cancel_text("取消")
                .on_ok(move |_, _, cx| {
                    view.update(cx, |this, cx| this.start(cx));
                    true
                })
        });
    }

    fn start(&self, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            m.set_agent_on(true, cx);
            if self.never_ask {
                m.set_agent_preferences(|agent| agent.confirm_start = false, cx);
            }
        });
    }

    fn settings(&self, cx: &Context<Self>) -> impl IntoElement {
        let (m, theme) = (self.model.read(cx), cx.theme());
        let saved = &m.settings.agent;
        let service = {
            let toggle = cx.listener(|this, on: &bool, window, cx| {
                if *on && this.model.read(cx).settings.agent.confirm_start {
                    this.confirm_start(window, cx);
                } else {
                    this.model.update(cx, |m, cx| m.set_agent_on(*on, cx));
                }
            });
            TactileSwitch::new("agent-service").checked(m.agent_on()).accessibility_label("Agent 服务").on_click(toggle)
        };
        let lan = {
            let model = self.model.clone();
            TactileSwitch::new("agent-lan").checked(saved.allow_lan).accessibility_label("Agent 服务允许局域网连接").on_click(move |on: &bool, _, cx| {
                model.update(cx, |m, cx| m.set_agent_preferences(|agent| agent.allow_lan = *on, cx));
            })
        };
        let port = v_flex()
            .items_end()
            .gap_1()
            .child(div().w(px(PORT_WIDTH)).child(text_input(&self.port, cx).aria_label("监听端口").font_family(theme.mono_font_family.clone()).text_xs()))
            .children(self.port_error.map(|reason| div().text_xs().text_color(theme.danger).child(rejected_text(reason, &saved.port.to_string()))));
        let access = {
            let model = self.model.clone();
            let selected = ACCESS.iter().position(|(access, _)| *access == saved.access).unwrap_or_default();
            Segmented::new("agent-access", ACCESS.map(|(_, label)| label), selected, move |index: &usize, _, cx| {
                let access = ACCESS[*index].0;
                model.update(cx, |m, cx| m.set_agent_preferences(|agent| agent.access = access, cx));
            })
        };
        option_group(theme)
            .child(option_row("Agent 服务", service, false, theme))
            .child(option_row("允许局域网连接", lan, true, theme))
            .child(option_row("监听端口", port, true, theme))
            .child(option_row("访问权限", access, true, theme))
    }

    fn address(&self, addresses: &[InterfaceAddress], shown: &InterfaceAddress, width: f32, cx: &Context<Self>) -> AnyElement {
        let (m, theme) = (self.model.read(cx), cx.theme());
        let url = m.agent_url(shown);
        if addresses.len() == 1 {
            return h_flex()
                .id("agent-address")
                .h(px(CONTROL_HEIGHT))
                .px_2p5()
                .rounded(px(CONTROL_RADIUS))
                .recessed(theme)
                .child(div().flex_1().min_w_0().truncate().text_xs().font_family(theme.mono_font_family.clone()).child(url))
                .into_any_element();
        }
        let view = cx.entity();
        Picker::new(
            "agent-address-picker",
            move |open, cx| picker::field("服务地址", AppIcon::Link, url, open, cx).into_any_element(),
            move |ip, _, cx| {
                view.update(cx, |this, cx| {
                    this.address = Some(ip.clone());
                    cx.notify();
                })
            },
        )
        .width(px(width))
        .selected(Some(shown.ip.to_string()))
        .items(addresses.iter().map(|address| PickerItem::new(address.ip.to_string()).label(m.agent_url(address)).detail(address.name.clone())))
        .into_any_element()
    }
}

fn show(state: &Entity<InputState>, value: String, window: &mut Window, cx: &mut Context<AgentView>) {
    if state.read(cx).value() != value {
        state.update(cx, |state, cx| state.set_value(value, window, cx));
    }
}

fn confirm_reset_key(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, window, _| {
        let model = model.clone();
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title("重置访问密钥？")
            .description("当前密钥立即失效")
            .ok_text("重置")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.reset_agent_key(cx));
                true
            })
    });
}

impl Render for AgentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (m, theme) = (self.model.read(cx), cx.theme());
        let addresses = m.agent_addresses();
        let shown = shown_lan_address(&addresses, self.address.as_deref()).expect("the loopback address is always listed");
        let (url, key) = (m.agent_url(shown), m.settings.agent.key.clone());
        let field_width = drawer::content_width(window) - CONTROL_HEIGHT - FIELD_GAP;
        let address = h_flex()
            .gap(px(FIELD_GAP))
            .child(div().flex_1().min_w_0().child(self.address(&addresses, shown, field_width, cx)))
            .child(copy_action_button("agent-copy-address", url.clone(), cx).accessibility_label("复制服务地址").tooltip("复制服务地址"));
        let reset = {
            let model = self.model.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| confirm_reset_key(model.clone(), window, cx)
        };
        let secret = h_flex()
            .gap(px(FIELD_GAP))
            .child(div().flex_1().min_w_0().child(
                text_input(&self.key, cx).readonly(true).mask_toggle().aria_label("访问密钥").font_family(theme.mono_font_family.clone()).text_xs(),
            ))
            .child(copy_action_button("agent-copy-key", key.expose().to_owned(), cx).accessibility_label("复制访问密钥").tooltip("复制访问密钥").disabled_raised(key.is_empty()))
            .child(action_button("agent-reset-key", cx).icon(Icon::new(AppIcon::Refresh)).label("重置").accessibility_label("重置访问密钥").on_click(reset));
        v_flex()
            .id("agent")
            .role(Role::Group)
            .aria_label("Agent")
            .pt_1()
            .gap_4()
            .child(self.settings(cx))
            .child(stacked_field("服务地址", address, theme))
            .child(stacked_field("访问密钥", secret, theme))
            .child(
                primary_button(COPY_INSTRUCTIONS)
                    .w_full()
                    .icon(copy_icon(COPY_INSTRUCTIONS, cx))
                    .label("复制 Agent 指令")
                    .disabled_raised(!m.agent_on())
                    .on_click(move |_, _, cx| copy(COPY_INSTRUCTIONS, instructions(&url, &key), cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use app_state::ErrorKind;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Focusable, TestAppContext};

    use super::*;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    fn open(ui: &Ui, cx: &mut TestAppContext) -> Entity<AgentView> {
        ui.show(Page::Tools, cx);
        click(ui, "open-agent", cx);
        let tools = ui.view.read_with(cx, |view, _| view.tools.clone());
        tools.read_with(cx, |tools, _| tools.agent.clone())
    }

    fn click(ui: &Ui, id: &'static str, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
    }

    fn turn_on(ui: &Ui, cx: &mut TestAppContext) {
        click(ui, "agent-service", cx);
        click(ui, "ok", cx);
    }

    fn close(ui: &Ui, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| window.close_sheet(cx));
        ui.act(cx, |window, cx| window.render_frame(cx));
    }

    fn type_port(ui: &Ui, view: &Entity<AgentView>, text: &str, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| view.read(cx).port.focus_handle(cx).focus(window, cx));
        ui.press("secondary-a", cx);
        ui.input(text, cx);
    }

    fn copied(cx: &TestAppContext) -> String {
        cx.read_from_clipboard().and_then(|item| item.text()).unwrap()
    }

    #[gpui_kit::test]
    async fn a_new_installation_has_a_key_and_a_stopped_service(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let saved = ui.fixture.stored().agent;
        assert!(!saved.key.is_empty());
        assert_ne!(saved.key.expose(), ui.fixture.stored().overrides.api.secret);
        assert_eq!((saved.port, saved.allow_lan, saved.access), (18421, false, Access::ReadOnly));
        assert!(!ui.fixture.model.read_with(cx, |m, _| m.agent_on()));
    }

    #[gpui_kit::test]
    async fn the_switch_is_not_saved_and_the_other_settings_are(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, cx);
        let before = std::fs::read(ui.fixture.library().settings_path()).unwrap();
        turn_on(&ui, cx);
        assert!(ui.fixture.model.read_with(cx, |m, _| m.agent_on()));
        assert_eq!(std::fs::read(ui.fixture.library().settings_path()).unwrap(), before);
        click(&ui, "agent-lan", cx);
        assert!(ui.fixture.stored().agent.allow_lan);
        click(&ui, "agent-service", cx);
        assert!(!ui.fixture.model.read_with(cx, |m, _| m.agent_on()));
    }

    #[gpui_kit::test]
    async fn the_service_starts_only_after_the_warning_is_confirmed(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, cx);
        let on = |ui: &Ui, cx: &mut TestAppContext| ui.fixture.model.read_with(cx, |m, _| m.agent_on());
        click(&ui, "agent-service", cx);
        assert!(ui.has_dialog(cx) && !on(&ui, cx));
        click(&ui, "agent-never-ask", cx);
        click(&ui, "cancel", cx);
        assert!(!ui.has_dialog(cx) && !on(&ui, cx));
        assert!(ui.fixture.stored().agent.confirm_start);

        turn_on(&ui, cx);
        assert!(on(&ui, cx) && ui.fixture.stored().agent.confirm_start);
        click(&ui, "agent-service", cx);
        assert!(!ui.has_dialog(cx) && !on(&ui, cx));

        click(&ui, "agent-service", cx);
        click(&ui, "agent-never-ask", cx);
        assert!(ui.fixture.stored().agent.confirm_start);
        click(&ui, "ok", cx);
        assert!(on(&ui, cx) && !ui.fixture.stored().agent.confirm_start);
        click(&ui, "agent-service", cx);
        click(&ui, "agent-service", cx);
        assert!(!ui.has_dialog(cx) && on(&ui, cx));
    }

    #[gpui_kit::test]
    async fn permissions_change_without_a_warning(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, cx);
        for index in [1usize, 0] {
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                window.within("agent-access").click(index, cx);
            });
            assert!(!ui.has_dialog(cx));
            assert_eq!(ui.fixture.stored().agent.access, ACCESS[index].0);
        }
    }

    #[gpui_kit::test]
    async fn the_port_is_saved_on_enter_or_when_the_drawer_or_the_window_closes(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let view = open(&ui, cx);
        type_port(&ui, &view, "18500", cx);
        assert_eq!(ui.fixture.stored().agent.port, 18421);
        ui.press("enter", cx);
        assert_eq!(ui.fixture.stored().agent.port, 18500);
        type_port(&ui, &view, "18501", cx);
        close(&ui, cx);
        assert_eq!(ui.fixture.stored().agent.port, 18501);

        let view = open(&ui, cx);
        type_port(&ui, &view, "18502", cx);
        let Ui { window, view: main, fixture } = ui;
        drop((main, view));
        cx.update_window(window, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.stored().agent.port, 18502);
    }

    #[gpui_kit::test]
    async fn a_failure_is_shown_above_the_drawer(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, cx);
        ui.fixture.model.update(cx, |m, cx| m.show_error("开启 Agent 服务", ErrorKind::PortInUse(18421), cx));
        click(&ui, "toast-close", cx);
        assert!(ui.fixture.model.read_with(cx, |m, _| m.message.is_none()));
        assert!(ui.act(cx, |window, cx| window.has_active_sheet(cx)));
    }

    #[gpui_kit::test]
    async fn a_port_out_of_range_is_not_saved(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let view = open(&ui, cx);
        for refused in ["70000", "0"] {
            type_port(&ui, &view, refused, cx);
            ui.press("enter", cx);
            assert!(view.read_with(cx, |view, _| view.port_error.is_some()), "{refused}");
            assert_eq!(ui.fixture.stored().agent.port, 18421);
        }
        close(&ui, cx);
        let view = open(&ui, cx);
        assert_eq!(view.read_with(cx, |view, cx| view.port.read(cx).value().to_string()), "18421");
        assert!(view.read_with(cx, |view, _| view.port_error.is_none()));
    }

    #[gpui_kit::test]
    async fn the_key_changes_only_after_the_reset_is_confirmed(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let view = open(&ui, cx);
        let key = |ui: &Ui| ui.fixture.stored().agent.key;
        let before = key(&ui);
        click(&ui, "agent-reset-key", cx);
        assert!(ui.has_dialog(cx));
        assert_eq!(key(&ui), before);
        click(&ui, "ok", cx);
        assert!(!ui.has_dialog(cx));
        let after = key(&ui);
        assert_ne!(after, before);
        assert_eq!(view.read_with(cx, |view, cx| view.key.read(cx).value().to_string()), after.expose());
        click(&ui, "agent-copy-key", cx);
        assert_eq!(copied(cx), after.expose());
    }

    #[gpui_kit::test]
    async fn instructions_are_copied_only_while_the_service_is_on(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, cx);
        click(&ui, COPY_INSTRUCTIONS, cx);
        assert!(cx.read_from_clipboard().is_none());
        turn_on(&ui, cx);
        click(&ui, COPY_INSTRUCTIONS, cx);
        let (text, key) = (copied(cx), ui.fixture.stored().agent.key);
        assert_eq!(text, instructions("http://127.0.0.1:18421", &key));
        assert!(text.contains(&format!("http://127.0.0.1:18421/api/v1\nAuthorization: Bearer {}", key.expose())));
    }

    #[gpui_kit::test]
    async fn the_picked_address_is_copied_until_it_is_gone(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let view = open(&ui, cx);
        click(&ui, "agent-lan", cx);
        let Some(lan) = ui.fixture.model.read_with(cx, |m, _| m.agent_addresses().get(1).cloned()) else { return };
        view.update(cx, |view, cx| {
            view.address = Some(lan.ip.to_string().into());
            cx.notify();
        });
        click(&ui, "agent-copy-address", cx);
        assert_eq!(copied(cx), format!("http://{}:18421", lan.ip));
        click(&ui, "agent-lan", cx);
        click(&ui, "agent-copy-address", cx);
        assert_eq!(copied(cx), "http://127.0.0.1:18421");
    }

    #[gpui_kit::test]
    async fn a_failed_save_leaves_the_service_and_the_key_as_they_were(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let path = ui.fixture.library().settings_path();
        let before = ui.fixture.stored().agent;
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        ui.fixture.model.update(cx, |m, cx| {
            m.reset_agent_key(cx);
            m.set_agent_preferences(|agent| agent.port = 1, cx);
            assert_eq!(m.settings.agent, before);
            assert!(m.message.as_ref().is_some_and(|message| message.error.is_some()));
        });
    }

    #[gpui_kit::test]
    async fn malformed_settings_keep_the_service_off(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.fixture.model.update(cx, |m, cx| {
            m.settings = Default::default();
            m.settings_error = Some(app_state::ErrorKind::MalformedSettings.into());
            m.set_agent_on(true, cx);
            assert!(!m.agent_on());
            assert!(m.settings.agent.key.is_empty());
            assert_eq!(m.message.as_ref().and_then(|message| message.error.as_ref()).map(|error| error.kind().clone()), Some(app_state::ErrorKind::MalformedSettings));
        });
    }
}
