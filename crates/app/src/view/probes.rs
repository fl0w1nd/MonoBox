use app_state::diagnostics::{LOOKUP_DOMAIN, LOOKUP_SERVERS, Lookup, PING_COUNT, PING_TARGET, Ping};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    Anchor, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};

use super::diagnostics::{FIGURE_NARROW, FIGURE_WIDE, NARROW, figure, figure_ink, rows};
use super::picker::{Picker, PickerItem};
use super::tools::{RUN_BUTTON_WIDTH, action_bar, drawer_divider, group, params_section, run_button, stacked_field};
use super::widgets::{LatencyBar, Pressable as _, bad_color, control_hover, failure, good_color, latency_bars, primary_button, text_input};
use super::{Followed, drawer};
use crate::assets::AppIcon;
use crate::model::Model;

const SYSTEM_DNS: &str = "系统 DNS";
const PRESETS_INSET: f32 = 10.;

fn text_or(input: &Entity<InputState>, default: &str, cx: &gpui_kit::App) -> String {
    let text = input.read(cx).value();
    let text = text.trim();
    if text.is_empty() { default.to_owned() } else { text.to_owned() }
}

fn field(value: &'static str, window: &mut Window, cx: &mut gpui_kit::App) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder(value).default_value(value))
}

pub struct LookupView {
    model: Entity<Model>,
    domain: Entity<InputState>,
    server: Entity<InputState>,
    lookup: Option<Followed<Lookup>>,
    _submit: [Subscription; 2],
}

impl LookupView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let domain = field(LOOKUP_DOMAIN, window, cx);
        let server = cx.new(|cx| InputState::new(window, cx).placeholder(SYSTEM_DNS));
        let submit = [&domain, &server].map(|input| {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.start(cx);
                }
            })
        });
        Self { model, domain, server, lookup: None, _submit: submit }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let (domain, server) = (text_or(&self.domain, LOOKUP_DOMAIN, cx), text_or(&self.server, "", cx));
        let live = self.model.read(cx).look_up(domain, server);
        self.lookup = Some(Followed::new(live, cx));
        cx.notify();
    }

    fn presets(&self, window: &Window, cx: &Context<Self>) -> Picker {
        let server = self.server.clone();
        let presets = LOOKUP_SERVERS.into_iter().enumerate().map(|(index, (protocol, server))| {
            let item = PickerItem::new(server).trailing(protocol, None);
            if index == 0 { item.apart() } else { item }
        });
        Picker::new(
            "lookup-servers",
            |open, cx| {
                let theme = cx.theme();
                h_flex()
                    .id("lookup-servers-trigger")
                    .test_support()
                    .role(Role::Button)
                    .aria_label("选择 DNS 服务器")
                    .size(px(22.))
                    .justify_center()
                    .rounded(px(6.))
                    .text_color(theme.muted_foreground)
                    .pressable(theme)
                    .cursor_pointer()
                    .when(open, |el| el.bg(control_hover(theme)))
                    .hover(|s| s.bg(control_hover(theme)))
                    .child(Icon::new(AppIcon::CaretUpDown).size(px(13.)))
                    .into_any_element()
            },
            move |value: &SharedString, window, cx| server.update(cx, |server, cx| server.set_value(value.clone(), window, cx)),
        )
        .anchor(Anchor::TopRight)
        .width(px(drawer::content_width(window) - 2. * PRESETS_INSET))
        .selected(Some(self.server.read(cx).value().trim().to_owned()))
        .items(std::iter::once(PickerItem::new("").label(SYSTEM_DNS)).chain(presets))
    }
}

impl Render for LookupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let lookup = self.lookup.as_ref().map(|live| live.get().clone()).unwrap_or_default();
        let button = primary_button("lookup-run")
            .flex_shrink_0()
            .w(px(RUN_BUTTON_WIDTH))
            .icon(Icon::new(AppIcon::Search))
            .label("查询")
            .loading(lookup.running)
            .on_click(cx.listener(|this, _, _, cx| this.start(cx)));
        let mono = |input: &Entity<InputState>| text_input(input, cx).font_family(theme.mono_font_family.clone()).text_xs();
        v_flex()
            .id("dns-lookup")
            .child(action_bar(mono(&self.domain).aria_label("域名"), button))
            .child(match &lookup.error {
                Some(error) => failure("查询失败", error, theme).into_any_element(),
                None => rows("lookup", &lookup.rows(), false, window, cx).into_any_element(),
            })
            .child(drawer_divider(theme).mt_4())
            .child(params_section(theme).child(stacked_field("服务器", mono(&self.server).suffix(div().font_family(theme.font_family.clone()).child(self.presets(window, cx))).pr_1().aria_label("DNS 服务器"), theme)))
    }
}

pub struct PingView {
    model: Entity<Model>,
    target: Entity<InputState>,
    ping: Option<Followed<Ping>>,
    _submit: Subscription,
}

impl PingView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let target = field(PING_TARGET, window, cx);
        let submit = cx.subscribe(&target, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.start(cx);
            }
        });
        Self { model, target, ping: None, _submit: submit }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let target = text_or(&self.target, PING_TARGET, cx);
        let live = self.model.read(cx).ping_host(target);
        self.ping = Some(Followed::new(live, cx));
        cx.notify();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        match &self.ping {
            Some(ping) if ping.get().running => ping.stop(),
            _ => self.start(cx),
        }
        cx.notify();
    }
}

impl Render for PingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ping = self.ping.as_ref().map(|live| live.get().clone()).unwrap_or_default();
        let button = run_button("ping-run", "Ping", ping.running, None, cx, Self::toggle);
        let target = text_input(&self.target, cx).aria_label("目标").disabled(ping.running).font_family(theme.mono_font_family.clone()).text_xs();
        let size = if drawer::content_width(window) < NARROW { FIGURE_NARROW } else { FIGURE_WIDE };
        let figures = ping.figures().into_iter().enumerate().map(|(index, row)| {
            let ink = figure_ink(row.grade, row.value != "—", theme);
            figure(row.label.into(), index > 0, size, theme, |value| value.text_color(ink).child(row.value))
        });
        let bars = ping.replies.iter().map(|reply| {
            let delay = reply.delay().map(|delay| delay.as_secs_f64());
            Some(LatencyBar { delay, color: if delay.is_some() { good_color() } else { bad_color() } })
        });
        let slots = bars.chain(std::iter::repeat_with(|| None)).take(PING_COUNT);
        v_flex()
            .id("ping")
            .child(action_bar(target, button))
            .child(match &ping.error {
                Some(error) => failure("Ping 失败", error, theme).into_any_element(),
                None => v_flex()
                    .gap_2p5()
                    .child(group(theme).py_2p5().child(h_flex().children(figures)))
                    .child(rows("ping", &ping.rows(), false, window, cx))
                    .when(!ping.replies.is_empty(), |el| el.child(group(theme).px_3p5().py_3().child(latency_bars(slots))))
                    .into_any_element(),
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::WindowExt;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Focusable, TestAppContext, point, px};

    use super::LOOKUP_SERVERS;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    fn open(ui: &Ui, entry: &'static str, cx: &mut TestAppContext) {
        ui.show(Page::Tools, cx);
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click(entry, cx);
        });
        ui.act(cx, |window, cx| window.render_frame(cx));
    }

    #[gpui_kit::test]
    async fn enter_starts_a_lookup_without_a_core(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, "open-dns-lookup", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        ui.act(cx, |window, cx| view.read(cx).domain.focus_handle(cx).focus(window, cx));
        ui.press("enter", cx);
        assert!(view.read_with(cx, |view, _| view.lookup.as_ref().is_some_and(|live| live.get().running)));
    }

    #[gpui_kit::test]
    async fn a_preset_fills_the_server_and_can_be_edited(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, "open-dns-lookup", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        let server = |cx: &mut TestAppContext| view.read_with(cx, |view, cx| view.server.read(cx).value().to_string());
        let pick = |index: usize, cx: &mut TestAppContext| {
            ui.act(cx, |window, cx| window.click("lookup-servers-trigger", cx));
            ui.act(cx, |window, cx| window.render_frame(cx));
            ui.act(cx, |window, cx| window.click(("pick", index), cx));
            ui.act(cx, |window, cx| window.render_frame(cx));
        };
        pick(4, cx);
        assert_eq!(server(cx), LOOKUP_SERVERS[3].1);
        ui.act(cx, |window, cx| view.read(cx).server.focus_handle(cx).focus(window, cx));
        ui.press("end", cx);
        ui.input(":5353", cx);
        assert_eq!(server(cx), format!("{}:5353", LOOKUP_SERVERS[3].1));
        pick(0, cx);
        assert_eq!(server(cx), "");
    }

    #[gpui_kit::test]
    async fn a_click_on_blank_space_leaves_the_field_and_escape_still_closes_the_drawer(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, "open-dns-lookup", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        let focused = |cx: &mut TestAppContext| ui.act(cx, |window, cx| view.read(cx).domain.focus_handle(cx).contains_focused(window, cx));
        for y in [14., 600.] {
            ui.act(cx, |window, cx| view.read(cx).domain.focus_handle(cx).focus(window, cx));
            assert!(focused(cx));
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                window.click_at("sheet-content", point(px(200.), px(y)), cx);
            });
            assert!(!focused(cx), "{y}");
        }
        ui.press("escape", cx);
        assert!(!ui.act(cx, |window, cx| window.has_active_sheet(cx)));
    }

    #[gpui_kit::test]
    async fn a_ping_goes_on_after_the_drawer_closes_until_it_is_stopped(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, "open-ping", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).ping.clone());
        let running = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.ping.as_ref().is_some_and(|live| live.get().running));
        ui.act(cx, |window, cx| window.click("ping-run", cx));
        assert!(running(cx));
        ui.act(cx, |window, cx| window.close_sheet(cx));
        assert!(running(cx));
        open(&ui, "open-ping", cx);
        ui.act(cx, |window, cx| window.click("ping-run", cx));
        assert!(!running(cx));
    }
}
