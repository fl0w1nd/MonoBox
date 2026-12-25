use app_state::core::tools::{Accuracy, Nat, NetworkQuality, QUALITY_CONFIG_URL, QUALITY_RUNTIMES, QualityPhase, STUN_SERVER, Stun};
use app_state::core::{Item, SessionId};
use app_state::{Error, format};
use gpui_kit::component::input::InputState;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Div, Entity, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use super::Followed;
use super::agent::AgentView;
use super::diagnostics::DiagnosticsView;
use super::drawer;
use super::probes::{LookupView, PingView};
use super::picker::{Picker, PickerItem};
use super::widgets::{Pressable as _, RaisedButton as _};
use super::widgets::{
    CONTROL_HEIGHT, CONTROL_RADIUS, Recessed, Segmented, TILE_RADIUS, TactileSwitch, action_button, card,
    control_border, control_border_hover, control_hover, control_press, copy_button, delay_ink, down_color,
    failure, flag_text, good_color, grade_color, hairline, icon_well, inset_background, metric, middle_text, node_background,
    primary_button, quiet_ink, raised_background, raised_hover, raised_shadow, secondary_ink, tabular, tag,
    text_input, up_color,
};
use crate::assets::AppIcon;
use crate::model::Model;

const ENTRY_HEIGHT: f32 = 52.;
const ENTRY_ICON: f32 = 30.;
const SEPARATOR_INSET: f32 = 12. + ENTRY_ICON + 12.;
const PICKER_GAP: f32 = 10.;
pub(super) const RUN_BUTTON_WIDTH: f32 = 104.;
const CORE_REQUIRED: &str = "测试需要运行中的核心";

#[derive(Clone, Copy)]
enum Tool {
    Diagnostics,
    Lookup,
    Ping,
    Quality,
    Stun,
    Agent,
}

impl Tool {
    const ALL: [Self; 6] = [Self::Diagnostics, Self::Lookup, Self::Ping, Self::Quality, Self::Stun, Self::Agent];

    fn title(self) -> &'static str {
        match self {
            Self::Diagnostics => "网络诊断",
            Self::Lookup => "DNS 查询",
            Self::Ping => "Ping",
            Self::Quality => "网络质量",
            Self::Stun => "STUN",
            Self::Agent => "Agent",
        }
    }

    fn icon(self) -> AppIcon {
        match self {
            Self::Diagnostics => AppIcon::Stethoscope,
            Self::Lookup => AppIcon::Globe,
            Self::Ping => AppIcon::Pulse,
            Self::Quality => AppIcon::Gauge,
            Self::Stun => AppIcon::ArrowsLeftRight,
            Self::Agent => AppIcon::Robot,
        }
    }

    fn entry(self) -> &'static str {
        match self {
            Self::Diagnostics => "open-network-diagnostics",
            Self::Lookup => "open-dns-lookup",
            Self::Ping => "open-ping",
            Self::Quality => "open-network-quality",
            Self::Stun => "open-stun",
            Self::Agent => "open-agent",
        }
    }
}

pub struct ToolsView {
    model: Entity<Model>,
    session: Option<SessionId>,
    pub(super) diagnostics: Entity<DiagnosticsView>,
    pub(super) lookup: Entity<LookupView>,
    pub(super) ping: Entity<PingView>,
    pub(super) agent: Entity<AgentView>,
    quality_url: Entity<InputState>,
    quality_outbound: String,
    runtime: usize,
    serial: bool,
    http3: bool,
    quality: Option<Followed<NetworkQuality>>,
    stun_server: Entity<InputState>,
    stun_outbound: String,
    stun: Option<Followed<Stun>>,
}

impl ToolsView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, _, cx| {
            this.follow_session(cx);
            this.drop_missing_outbounds(cx);
            cx.notify();
        })
        .detach();
        let session = model.read(cx).runtime.session;
        Self {
            diagnostics: cx.new(|_| DiagnosticsView::new(model.clone())),
            lookup: cx.new(|cx| LookupView::new(model.clone(), window, cx)),
            ping: cx.new(|cx| PingView::new(model.clone(), window, cx)),
            agent: cx.new(|cx| AgentView::new(model.clone(), window, cx)),
            model,
            session,
            quality_url: cx.new(|cx| InputState::new(window, cx).placeholder(QUALITY_CONFIG_URL).default_value(QUALITY_CONFIG_URL)),
            quality_outbound: String::new(),
            runtime: 0,
            serial: false,
            http3: false,
            quality: None,
            stun_server: cx.new(|cx| InputState::new(window, cx).placeholder(STUN_SERVER).default_value(STUN_SERVER)),
            stun_outbound: String::new(),
            stun: None,
        }
    }

    fn follow_session(&mut self, cx: &mut Context<Self>) {
        let session = self.model.read(cx).runtime.session;
        if self.session != session {
            self.session = session;
            self.quality = None;
            self.stun = None;
        }
    }

    fn drop_missing_outbounds(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        if self.session.is_none() || m.runtime.session != self.session {
            return;
        }
        let outbounds = &m.runtime.outbounds;
        if !self.quality.as_ref().is_some_and(|t| t.get().running) && missing_outbound(&self.quality_outbound, outbounds) {
            self.quality_outbound.clear();
        }
        if !self.stun.as_ref().is_some_and(|t| t.get().running) && missing_outbound(&self.stun_outbound, outbounds) {
            self.stun_outbound.clear();
        }
    }

    fn blocked(&self) -> Option<&'static str> {
        self.session.is_none().then_some(CORE_REQUIRED)
    }

    fn start_quality(&mut self, cx: &mut Context<Self>) {
        let url = self.quality_url.read(cx).value().trim().to_owned();
        let url = if url.is_empty() { QUALITY_CONFIG_URL.to_owned() } else { url };
        let live = self.model.read(cx).network_quality(self.session, url, self.quality_outbound.clone(), QUALITY_RUNTIMES[self.runtime], self.serial, self.http3);
        self.quality = Some(Followed::with(live, cx, Self::drop_missing_outbounds));
        cx.notify();
    }

    fn start_stun(&mut self, cx: &mut Context<Self>) {
        let server = self.stun_server.read(cx).value().trim().to_owned();
        let server = if server.is_empty() { STUN_SERVER.to_owned() } else { server };
        let live = self.model.read(cx).stun(self.session, server, self.stun_outbound.clone());
        self.stun = Some(Followed::with(live, cx, Self::drop_missing_outbounds));
        cx.notify();
    }

    fn quality(&self, width: f32, cx: &Context<Self>) -> Div {
        let (m, theme) = (self.model.read(cx), cx.theme());
        let test = self.quality.as_ref().map(|f| f.get().clone());
        let running = test.as_ref().is_some_and(|t| t.running);
        let button = run_button("quality-run", Tool::Quality.title(), running, self.blocked(), cx, |this: &mut Self, cx| {
            match &this.quality {
                Some(test) if test.get().running => test.stop(),
                _ => this.start_quality(cx),
            }
            cx.notify();
        });
        let outbound = outbound_picker("quality-outbound", &self.quality_outbound, &m.runtime.outbounds, picker_width(width), running, cx, |this, tag| {
            this.quality_outbound = tag
        });
        let runtimes = Segmented::new(
            "quality-runtime",
            QUALITY_RUNTIMES.map(|s| format!("{s} 秒")),
            self.runtime,
            cx.listener(|this, index: &usize, _, cx| {
                this.runtime = *index;
                cx.notify();
            }),
        )
        .disabled(running);
        let switch = |id: &'static str, label: &'static str, on: bool, set: fn(&mut Self, bool)| {
            let view = cx.entity();
            TactileSwitch::new(id).checked(on).disabled(running).accessibility_label(label).on_click(move |on: &bool, _, cx| {
                let on = *on;
                view.update(cx, |this, cx| {
                    set(this, on);
                    cx.notify();
                });
            })
        };
        let options = option_group(theme)
            .child(option_row("最长时间", runtimes, false, theme))
            .child(option_row("串行", switch("quality-serial", "串行", self.serial, |this, on| this.serial = on), true, theme))
            .child(option_row("HTTP/3", switch("quality-http3", "HTTP/3", self.http3, |this, on| this.http3 = on), true, theme));
        v_flex()
            .child(action_bar(outbound, button))
            .when_some(self.blocked(), |el, reason| el.child(div().text_xs().text_color(theme.muted_foreground).pb_3().child(reason)))
            .child(quality_results(test.as_ref(), theme))
            .child(drawer_divider(theme))
            .child(
                params_section(theme)
                    .child(stacked_field("配置地址", text_input(&self.quality_url, cx).aria_label("配置地址").disabled(running).font_family(theme.mono_font_family.clone()).text_xs(), theme))
                    .child(options),
            )
    }

    fn stun(&self, width: f32, cx: &Context<Self>) -> Div {
        let (m, theme) = (self.model.read(cx), cx.theme());
        let test = self.stun.as_ref().map(|f| f.get().clone());
        let running = test.as_ref().is_some_and(|t| t.running);
        let button = run_button("stun-run", Tool::Stun.title(), running, self.blocked(), cx, |this: &mut Self, cx| {
            match &this.stun {
                Some(test) if test.get().running => test.stop(),
                _ => this.start_stun(cx),
            }
            cx.notify();
        });
        let outbound = outbound_picker("stun-outbound", &self.stun_outbound, &m.runtime.outbounds, picker_width(width), running, cx, |this, tag| {
            this.stun_outbound = tag
        });
        v_flex()
            .child(action_bar(outbound, button))
            .when_some(self.blocked(), |el, reason| el.child(div().text_xs().text_color(theme.muted_foreground).pb_3().child(reason)))
            .child(stun_results(test.as_ref(), theme, cx))
            .child(drawer_divider(theme))
            .child(
                params_section(theme)
                    .child(stacked_field("服务器", text_input(&self.stun_server, cx).aria_label("STUN 服务器").disabled(running).font_family(theme.mono_font_family.clone()).text_xs(), theme)),
            )
    }

    fn entry(&self, tool: Tool, index: usize, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let tools = cx.entity();
        let on = matches!(tool, Tool::Agent) && self.model.read(cx).agent_on();
        let row = h_flex()
            .id(tool.entry())
            .test_support()
            .role(Role::Button)
            .aria_label(tool.title())
            .h(px(ENTRY_HEIGHT))
            .px_3()
            .gap_3()
            .rounded(px(TILE_RADIUS))
            .pressable_row(theme)
            .cursor_pointer()
            .hover(|s| s.bg(control_hover(theme)))
            .active(|s| s.bg(control_press(theme)))
            .on_click(move |_, window, cx| open(&tools, tool, window, cx))
            .child(icon_well(tool.icon(), ENTRY_ICON, theme))
            .child(div().flex_1().min_w_0().text_size(px(14.)).font_weight(FontWeight::MEDIUM).truncate().child(tool.title()))
            .when(on, |el| el.child(tag("已开启", good_color(), theme)))
            .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::CaretRight).size(px(14.))));
        v_flex()
            .when(index > 0, |el| el.child(div().h(px(1.)).ml(px(SEPARATOR_INSET)).mr_3().bg(hairline(theme))))
            .child(row)
    }
}

impl Render for ToolsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        card(theme)
            .id("tools-list")
            .role(Role::Group)
            .aria_label("工具")
            .p_1p5()
            .gap_0()
            .children(Tool::ALL.into_iter().enumerate().map(|(index, tool)| self.entry(tool, index, theme, cx)))
    }
}

fn open(tools: &Entity<ToolsView>, tool: Tool, window: &mut Window, cx: &mut App) {
    match tool {
        Tool::Diagnostics => tools.read(cx).diagnostics.clone().update(cx, DiagnosticsView::refresh),
        Tool::Lookup => tools.read(cx).lookup.clone().update(cx, LookupView::choose_source),
        Tool::Agent => tools.read(cx).agent.clone().update(cx, |agent, cx| agent.show_saved(window, cx)),
        Tool::Ping | Tool::Quality | Tool::Stun => {}
    }
    let view = cx.new(|cx| ToolDrawer::new(tools.clone(), tool, cx));
    drawer::open(tool.title(), view, window, cx);
    if let Tool::Agent = tool {
        let agent = tools.read(cx).agent.clone();
        drawer::on_close(move |cx| agent.update(cx, |agent, cx| agent.save_draft(cx)), cx);
    }
}

pub(super) fn open_dns_lookup(tools: &Entity<ToolsView>, window: &mut Window, cx: &mut App) {
    open(tools, Tool::Lookup, window, cx);
}

struct ToolDrawer {
    tools: Entity<ToolsView>,
    tool: Tool,
}

impl ToolDrawer {
    fn new(tools: Entity<ToolsView>, tool: Tool, cx: &mut Context<Self>) -> Self {
        cx.observe(&tools, |_, _, cx| cx.notify()).detach();
        if let Tool::Agent = tool {
            let agent = tools.read(cx).agent.clone();
            cx.on_release(move |_, cx| agent.update(cx, |agent, cx| agent.save_draft(cx))).detach();
        }
        Self { tools, tool }
    }
}

impl Render for ToolDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tool = self.tool;
        let width = drawer::content_width(window);
        let body = self.tools.update(cx, |tools, cx| match tool {
            Tool::Diagnostics => div().child(tools.diagnostics.clone()),
            Tool::Lookup => div().child(tools.lookup.clone()),
            Tool::Ping => div().child(tools.ping.clone()),
            Tool::Quality => tools.quality(width, cx),
            Tool::Stun => tools.stun(width, cx),
            Tool::Agent => div().child(tools.agent.clone()),
        });
        div().id("tool-drawer").size_full().overflow_y_scroll().child(body.px(px(drawer::PADDING_X)).pb(px(drawer::PADDING_X)))
    }
}

fn picker_width(content_width: f32) -> f32 {
    (content_width - RUN_BUTTON_WIDTH - PICKER_GAP).max(200.)
}

pub(super) fn action_bar(field: impl IntoElement, button: impl IntoElement) -> Div {
    h_flex()
        .pt_1()
        .pb_4()
        .gap(px(PICKER_GAP))
        .child(div().flex_1().min_w_0().child(field))
        .child(button)
}

pub(super) fn drawer_divider(theme: &Theme) -> Div {
    div().mx(px(-drawer::PADDING_X)).h(px(1.)).flex_shrink_0().bg(hairline(theme))
}

pub(super) fn params_section(theme: &Theme) -> Div {
    v_flex()
        .pt_4()
        .gap_3p5()
        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(quiet_ink(theme)).child("参数"))
}

pub(super) fn stacked_field(label: &'static str, input: impl IntoElement, theme: &Theme) -> Div {
    v_flex()
        .gap_1p5()
        .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(secondary_ink(theme)).child(label))
        .child(input)
}

pub(super) fn group(theme: &Theme) -> Div {
    let fill = if theme.is_dark() { gpui_kit::white().opacity(0.03) } else { gpui_kit::rgb(0xf9f9fa).into() };
    v_flex()
        .rounded(px(TILE_RADIUS))
        .bg(fill)
        .border_1()
        .border_color(hairline(theme))
}

pub(super) fn option_group(theme: &Theme) -> Div {
    group(theme).px_3p5()
}

pub(super) fn option_row(label: &'static str, value: impl IntoElement, separated: bool, theme: &Theme) -> Div {
    h_flex()
        .min_h(px(44.))
        .py_2()
        .gap_3()
        .when(separated, |el| el.border_t_1().border_color(hairline(theme)))
        .child(div().flex_1().text_size(px(13.)).child(label))
        .child(value)
}

pub(super) fn run_button<V: 'static>(
    id: &'static str,
    title: &'static str,
    running: bool,
    blocked: Option<&'static str>,
    cx: &Context<V>,
    toggle: fn(&mut V, &mut Context<V>),
) -> AnyElement {
    let click = cx.listener(move |this, _, _, cx| toggle(this, cx));
    if running {
        action_button(id, cx)
            .flex_shrink_0()
            .icon(Icon::new(AppIcon::Stop))
            .label("停止")
            .accessibility_label(SharedString::from(format!("停止 {title}")))
            .on_click(click)
            .into_any_element()
    } else {
        primary_button(id)
            .flex_shrink_0()
            .icon(Icon::new(AppIcon::Play))
            .label("开始测试")
            .accessibility_label(SharedString::from(format!("开始 {title}")))
            .disabled_raised(blocked.is_some())
            .when_some(blocked, |el, reason| el.accessibility_label(SharedString::from(format!("开始 {title}，{reason}"))))
            .on_click(click)
            .into_any_element()
    }
}

fn selectable(o: &Item) -> bool {
    !matches!(o.kind.as_str(), "dns" | "block")
}

fn missing_outbound(current: &str, outbounds: &[Item]) -> bool {
    !current.is_empty() && !outbounds.is_empty() && !outbounds.iter().any(|o| selectable(o) && o.tag == current)
}

fn outbound_field(label: String, open: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let dark = theme.is_dark();
    let (rest_bg, rest_border, shadow): (gpui_kit::Background, _, _) = if dark {
        (raised_background(theme), control_border(theme), raised_shadow(theme))
    } else {
        (node_background(theme).into(), gpui_kit::transparent_black(), Vec::new())
    };
    let hover_bg: Hsla = if dark { raised_hover(theme) } else { gpui_kit::rgb(0xe7e8ea).into() };
    let hover_border = if dark { control_border_hover(theme) } else { rest_border };
    h_flex()
        .id("picker-field")
        .role(Role::ComboBox)
        .aria_label("出站")
        .w_full()
        .h(px(CONTROL_HEIGHT))
        .px_2p5()
        .gap_2()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(if open { theme.ring } else { rest_border })
        .bg(rest_bg)
        .shadow(shadow)
        .pressable(theme)
        .cursor_pointer()
        .when(!open, |el| el.hover(move |s| s.bg(hover_bg).border_color(hover_border)))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::Route).size(px(14.))))
        .child(div().flex_shrink_0().text_xs().text_color(theme.muted_foreground).child("出站"))
        .child(div().flex_1().min_w_0().text_size(px(13.)).font_weight(FontWeight::MEDIUM).truncate().child(flag_text(&label)))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::CaretUpDown).size(px(13.))))
        .into_any_element()
}

fn outbound_picker(
    id: &'static str,
    current: &str,
    outbounds: &[Item],
    width: f32,
    disabled: bool,
    cx: &Context<ToolsView>,
    set: fn(&mut ToolsView, String),
) -> AnyElement {
    let label = if current.is_empty() { "默认".to_owned() } else { current.to_owned() };
    let view = cx.entity();
    let field = move |open, cx: &App| outbound_field(label, open, cx);
    Picker::new(id, field, move |value, _, cx| {
        let tag = value.to_string();
        view.update(cx, |this, cx| {
            set(this, tag);
            cx.notify();
        })
    })
    .disabled(disabled)
    .width(px(width))
    .selected(Some(current.to_owned()))
    .items(
        std::iter::once(PickerItem::new("").label("默认")).chain(
            outbounds
                .iter()
                .filter(|o| selectable(o))
                .enumerate()
                .map(|(i, o)| {
                    let item = PickerItem::new(o.tag.clone()).detail(format::outbound_kind(&o.kind));
                    let item = match o.delay {
                        Some(ms) => item.trailing(format::delay(ms), Some(delay_ink(ms, cx.theme()))),
                        None => item,
                    };
                    if i == 0 { item.apart() } else { item }
                }),
        ),
    )
    .into_any_element()
}

fn dash(size: f32, theme: &Theme) -> AnyElement {
    div()
        .text_size(px(size))
        .line_height(px(size * 1.15))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted_foreground.opacity(0.55))
        .child("—")
        .into_any_element()
}

fn hero_figure(text: Option<String>, theme: &Theme) -> AnyElement {
    match text {
        Some(text) => metric(&text, 24., theme.foreground, theme).into_any_element(),
        None => dash(24., theme),
    }
}

fn small_figure(text: Option<String>, theme: &Theme) -> AnyElement {
    match text {
        Some(text) => div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).text_color(theme.foreground).child(text).into_any_element(),
        None => div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground.opacity(0.55)).child("—").into_any_element(),
    }
}

fn waiting_bar(text: &'static str, theme: &Theme) -> Div {
    h_flex()
        .h(px(56.))
        .rounded(px(TILE_RADIUS))
        .recessed(theme)
        .gap_2()
        .justify_center()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(Spinner::new().color(theme.muted_foreground).with_size(px(13.)))
        .child(text)
}

fn results_container(body: Div, error: Option<&Error>, theme: &Theme) -> Div {
    v_flex()
        .pb_4()
        .gap_2p5()
        .child(body)
        .children(error.map(|error| failure("测试失败", error, theme)))
}

fn bitrate(bps: u64) -> String {
    let (value, unit) = format::bitrate(bps);
    format!("{value} {unit}")
}

fn accuracy_tag(accuracy: Option<Accuracy>, measured: bool, theme: &Theme) -> Option<AnyElement> {
    accuracy.filter(|_| measured).map(|a| tag(format!("精度{}", a.text()), grade_color(a.grade()), theme).into_any_element())
}

fn quality_hero_tile(
    icon: AppIcon,
    icon_color: Hsla,
    label: &'static str,
    speed: Option<String>,
    speed_accuracy: Option<AnyElement>,
    rpm: Option<String>,
    rpm_accuracy: Option<AnyElement>,
    measuring: bool,
    theme: &Theme,
) -> Div {
    let aside = if measuring { Some(Spinner::new().color(theme.muted_foreground).with_size(px(11.)).into_any_element()) } else { speed_accuracy };
    let surface = if theme.is_dark() { node_background(theme) } else { inset_background(theme) };
    v_flex()
        .min_w_0()
        .rounded(px(TILE_RADIUS))
        .bg(surface)
        .when(theme.is_dark(), |el| el.border_1().border_color(super::widgets::recessed_border(theme)))
        .px_3p5()
        .pt_3()
        .pb_2p5()
        .gap_2p5()
        .child(
            h_flex()
                .h(px(18.))
                .gap_1p5()
                .child(div().flex_shrink_0().text_color(icon_color).child(Icon::new(icon).size(px(12.))))
                .child(div().flex_1().min_w_0().text_xs().font_weight(FontWeight::MEDIUM).text_color(quiet_ink(theme)).truncate().child(label))
                .children(aside),
        )
        .child(hero_figure(speed, theme))
        .child(
            h_flex()
                .pt_2()
                .gap_1p5()
                .border_t_1()
                .border_color(hairline(theme))
                .child(div().flex_1().text_xs().text_color(theme.muted_foreground).child("RPM"))
                .children(rpm_accuracy)
                .child(match rpm {
                    Some(n) => div().text_xs().font_weight(FontWeight::SEMIBOLD).font_features(tabular()).text_color(secondary_ink(theme)).child(n).into_any_element(),
                    None => div().text_xs().text_color(theme.muted_foreground.opacity(0.55)).child("—").into_any_element(),
                }),
        )
}

fn quality_results(test: Option<&NetworkQuality>, theme: &Theme) -> Div {
    let error = test.and_then(|t| t.error.as_ref());
    if let Some(t) = test && t.running && !t.reported {
        return results_container(waiting_bar("正在获取配置", theme), error, theme);
    }
    let positive = |n: u64, text: fn(u64) -> String| (n > 0).then(|| text(n));
    let (dl, ul, dl_rpm, ul_rpm, idle, elapsed, dl_acc, ul_acc, dl_rpm_acc, ul_rpm_acc, dl_busy, ul_busy) = match test.filter(|t| t.reported) {
        Some(t) => {
            let a = t.accuracy;
            (
                positive(t.download, bitrate),
                positive(t.upload, bitrate),
                positive(t.download_rpm.into(), |n| n.to_string()),
                positive(t.upload_rpm.into(), |n| n.to_string()),
                (t.idle_latency_ms > 0).then(|| format::delay(t.idle_latency_ms)),
                positive(t.elapsed_ms, |ms| format!("{:.1} s", ms as f64 / 1000.)),
                accuracy_tag(a.map(|a| a.download), t.download > 0, theme),
                accuracy_tag(a.map(|a| a.upload), t.upload > 0, theme),
                accuracy_tag(a.map(|a| a.download_rpm), t.download_rpm > 0, theme),
                accuracy_tag(a.map(|a| a.upload_rpm), t.upload_rpm > 0, theme),
                t.measuring(QualityPhase::Download),
                t.measuring(QualityPhase::Upload),
            )
        }
        None => (None, None, None, None, None, None, None, None, None, None, false, false),
    };
    let surface = if theme.is_dark() { node_background(theme) } else { inset_background(theme) };
    let grid = div()
        .grid()
        .grid_cols(2)
        .gap_2p5()
        .child(quality_hero_tile(AppIcon::ArrowDown, down_color(), "下载", dl, dl_acc, dl_rpm, dl_rpm_acc, dl_busy, theme))
        .child(quality_hero_tile(AppIcon::ArrowUp, up_color(theme), "上传", ul, ul_acc, ul_rpm, ul_rpm_acc, ul_busy, theme));
    let facts = h_flex()
        .rounded(px(TILE_RADIUS))
        .bg(surface)
        .when(theme.is_dark(), |el| el.border_1().border_color(super::widgets::recessed_border(theme)))
        .px_3p5()
        .py_2p5()
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .pr_3p5()
                .border_r_1()
                .border_color(hairline(theme))
                .justify_between()
                .gap_2()
                .child(div().text_xs().text_color(theme.muted_foreground).child("空闲延迟"))
                .child(small_figure(idle, theme)),
        )
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .pl_3p5()
                .justify_between()
                .gap_2()
                .child(div().text_xs().text_color(theme.muted_foreground).child("用时"))
                .child(small_figure(elapsed, theme)),
        );
    results_container(v_flex().gap_2p5().child(grid).child(facts), error, theme)
}

fn kv_row(label: &'static str, value: AnyElement, separated: bool, theme: &Theme) -> Div {
    h_flex()
        .min_h(px(44.))
        .py_2()
        .gap_3()
        .when(separated, |el| el.border_t_1().border_color(hairline(theme)))
        .child(div().flex_1().text_size(px(13.)).text_color(quiet_ink(theme)).child(label))
        .child(value)
}

fn stun_results(test: Option<&Stun>, theme: &Theme, cx: &App) -> Div {
    let error = test.and_then(|t| t.error.as_ref());
    if let Some(t) = test && t.running && !t.reported {
        return results_container(waiting_bar("正在绑定", theme), error, theme);
    }
    let nat_value = |nat: Option<Nat>, pending: bool| -> AnyElement {
        if pending {
            Spinner::new().color(theme.muted_foreground).with_size(px(12.)).into_any_element()
        } else if let Some(nat) = nat {
            let color = nat.grade().map_or(theme.muted_foreground, grade_color);
            tag(nat.text(), color, theme).into_any_element()
        } else {
            small_figure(None, theme)
        }
    };
    let surface = if theme.is_dark() { node_background(theme) } else { inset_background(theme) };
    let reported = test.filter(|t| t.reported);
    let address_text = reported.map(|t| t.address.as_str()).filter(|s| !s.is_empty());
    let copy = address_text.map(|addr| {
        copy_button("stun-copy-address", addr.to_owned(), cx)
            .tooltip("复制外部地址")
            .accessibility_label("复制外部地址")
            .into_any_element()
    });
    let address_el = match address_text {
        Some(addr) => div()
            .text_size(px(18.))
            .line_height(px(22.))
            .font_weight(FontWeight::SEMIBOLD)
            .font_family(theme.mono_font_family.clone())
            .text_color(theme.foreground)
            .child(middle_text(addr.to_owned()))
            .into_any_element(),
        None => dash(20., theme),
    };
    let hero = v_flex()
        .rounded(px(TILE_RADIUS))
        .bg(surface)
        .when(theme.is_dark(), |el| el.border_1().border_color(super::widgets::recessed_border(theme)))
        .px_4()
        .py_3p5()
        .gap_1p5()
        .child(
            h_flex()
                .h(px(20.))
                .justify_between()
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child("外部地址"))
                .children(copy),
        )
        .child(address_el);
    let latency = reported.and_then(|t| (t.latency_ms > 0).then(|| format::delay(t.latency_ms)));
    let detecting = reported.is_some_and(|t| t.running && t.nat_detectable.is_none());
    let details = v_flex()
        .rounded(px(TILE_RADIUS))
        .bg(surface)
        .when(theme.is_dark(), |el| el.border_1().border_color(super::widgets::recessed_border(theme)))
        .px_4()
        .child(kv_row("延迟", small_figure(latency, theme), false, theme));
    let details = if reported.is_some_and(|t| t.nat_detectable == Some(false)) {
        details.child(kv_row("NAT 类型", div().text_xs().text_color(theme.muted_foreground).child("服务器不支持检测").into_any_element(), true, theme))
    } else {
        let (mapping, filtering) = reported.map_or((None, None), |t| (t.mapping, t.filtering));
        details
            .child(kv_row("NAT 映射", nat_value(mapping, detecting && mapping.is_none()), true, theme))
            .child(kv_row("NAT 过滤", nat_value(filtering, detecting && filtering.is_none()), true, theme))
    };
    results_container(v_flex().gap_2p5().child(hero).child(details), error, theme)
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Focusable, TestAppContext};

    use super::*;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    fn item(tag: &str, kind: &str) -> Item {
        Item { tag: tag.into(), kind: kind.into(), delay: None }
    }

    #[test]
    fn missing_outbound_once_listed() {
        let outbounds = [item("direct", "direct"), item("a", "vless"), item("dns-out", "dns")];
        assert!(!missing_outbound("", &outbounds));
        assert!(!missing_outbound("a", &outbounds));
        assert!(missing_outbound("b", &outbounds));
        assert!(missing_outbound("dns-out", &outbounds));
    }

    #[test]
    fn nothing_missing_before_the_core_lists_outbounds() {
        assert!(!missing_outbound("a", &[]));
    }

    #[gpui_kit::test]
    async fn closing_the_drawer_keeps_the_input_and_the_test(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.show(Page::Tools, cx);
        let tools = ui.view.read_with(cx, |view, _| view.tools.clone());
        let open = |entry: &'static str, cx: &mut TestAppContext| {
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                window.click(entry, cx);
            });
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                assert!(drawer::is_open(cx));
                (window.try_find("quality-run").is_some(), window.try_find("stun-run").is_some())
            })
        };
        assert_eq!(open("open-stun", cx), (false, true));
        ui.act(cx, |window, cx| tools.read(cx).stun_server.focus_handle(cx).focus(window, cx));
        ui.press("secondary-a", cx);
        ui.input("stun.example.com:3478", cx);
        tools.update(cx, |tools, cx| tools.start_stun(cx));
        ui.act(cx, drawer::close);
        assert!(!ui.act(cx, |_, cx| drawer::is_open(cx)));

        assert_eq!(open("open-network-quality", cx), (true, false));
        ui.act(cx, drawer::close);
        assert_eq!(open("open-stun", cx), (false, true));
        tools.read_with(cx, |tools, cx| {
            assert_eq!(tools.stun_server.read(cx).value(), "stun.example.com:3478");
            assert!(tools.stun.as_ref().is_some_and(|test| test.get().running));
            assert!(tools.quality.is_none());
        });
    }
}
