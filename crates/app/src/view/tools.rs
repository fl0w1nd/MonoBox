//! The tools page: network quality (capacity and responsiveness) and STUN (the external address
//! and the NAT's behavior), both run through the running core.

use app_state::core::tools::{Nat, NetworkQuality, QUALITY_CONFIG_URL, QUALITY_RUNTIMES, QualityPhase, STUN_SERVER, Stun};
use app_state::core::{Item, SessionId};
use app_state::format;
use gpui_kit::component::input::InputState;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, Div, Entity, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use super::Followed;
use super::picker::{self, Picker, PickerItem};
use super::widgets::RaisedButton as _;
use super::widgets::{
    Segmented, TactileSwitch, action_button, delay_color, failure, grade_color, hairline, primary_button, quiet_button,
    recessed_border, section_header, setting_card, setting_row, sky_color, tag, teal_color, text_input, tile,
};
use crate::assets::AppIcon;
use crate::model::Model;

const CONTROL_WIDTH: f32 = 256.;
const RESULT_HEIGHT: f32 = 58.;

/// What the user set on the page, kept when the page is made again for another core session.
pub(super) struct Carry {
    quality_url: Entity<InputState>,
    quality_outbound: String,
    runtime: usize,
    serial: bool,
    http3: bool,
    stun_server: Entity<InputState>,
    stun_outbound: String,
}

/// The tests of one core session: made again when the session changes, so that results and
/// tests underway stay with that session.
pub struct ToolsView {
    model: Entity<Model>,
    session: Option<SessionId>,
    quality_url: Entity<InputState>,
    quality_outbound: String,
    /// Index into [`QUALITY_RUNTIMES`].
    runtime: usize,
    serial: bool,
    http3: bool,
    quality: Option<Followed<NetworkQuality>>,
    stun_server: Entity<InputState>,
    stun_outbound: String,
    stun: Option<Followed<Stun>>,
}

impl ToolsView {
    pub fn new(model: Entity<Model>, session: Option<SessionId>, carry: Option<Carry>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, _, cx| {
            this.drop_missing_outbounds(cx);
            cx.notify();
        })
        .detach();
        let carry = carry.unwrap_or_else(|| Carry {
            quality_url: cx.new(|cx| InputState::new(window, cx).placeholder(QUALITY_CONFIG_URL).default_value(QUALITY_CONFIG_URL)),
            quality_outbound: String::new(),
            runtime: 0,
            serial: false,
            http3: false,
            stun_server: cx.new(|cx| InputState::new(window, cx).placeholder(STUN_SERVER).default_value(STUN_SERVER)),
            stun_outbound: String::new(),
        });
        let mut view = Self {
            model,
            session,
            quality_url: carry.quality_url,
            quality_outbound: carry.quality_outbound,
            runtime: carry.runtime,
            serial: carry.serial,
            http3: carry.http3,
            quality: None,
            stun_server: carry.stun_server,
            stun_outbound: carry.stun_outbound,
            stun: None,
        };
        view.drop_missing_outbounds(cx);
        view
    }

    /// The core session the page tests through.
    pub fn session(&self) -> Option<SessionId> {
        self.session
    }

    pub(super) fn carry(&self) -> Carry {
        Carry {
            quality_url: self.quality_url.clone(),
            quality_outbound: self.quality_outbound.clone(),
            runtime: self.runtime,
            serial: self.serial,
            http3: self.http3,
            stun_server: self.stun_server.clone(),
            stun_outbound: self.stun_outbound.clone(),
        }
    }

    /// Puts each test whose chosen outbound the session no longer runs back on the default
    /// outbound, unless that test runs. Runs when the model changes and when a test does.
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

    fn quality_card(&self, m: &Model, session: bool, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let test = self.quality.as_ref().map(|f| f.get().clone());
        let running = test.as_ref().is_some_and(|t| t.running);
        let button = run_button("quality-run", "网络质量", running, session, cx, |this: &mut Self, cx| {
            match &this.quality {
                Some(test) if test.get().running => test.stop(),
                _ => this.start_quality(cx),
            }
            cx.notify();
        });
        let outbound = outbound_picker("quality-outbound", &self.quality_outbound, &m.runtime.outbounds, running, cx, |this, tag| {
            this.quality_outbound = tag
        });
        let runtimes = Segmented::new(
            "quality-runtime",
            QUALITY_RUNTIMES.map(|s| format!("{s} 秒")),
            self.runtime,
            // The keyboard still reaches it while the test runs.
            cx.listener(|this, index: &usize, _, cx| {
                if this.quality.as_ref().is_some_and(|q| q.get().running) {
                    return;
                }
                this.runtime = *index;
                cx.notify();
            }),
        )
        .squared();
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
        setting_card(theme)
            .id("network-quality")
            .role(Role::Group)
            .aria_label("网络质量")
            .child(section_header(AppIcon::Gauge, sky_color(), "网络质量", Some(button)))
            .child(setting_row("配置地址", control(text_input(&self.quality_url, cx).aria_label("配置地址").disabled(running).font_family(theme.mono_font_family.clone()).text_xs()), theme))
            .child(setting_row("出站", control(outbound), theme))
            .child(setting_row("最长时间", inert(runtimes, running), theme))
            .child(setting_row("串行", switch("quality-serial", "串行", self.serial, |this, on| this.serial = on), theme))
            .child(setting_row("HTTP/3", switch("quality-http3", "HTTP/3", self.http3, |this, on| this.http3 = on), theme))
            .children(test.map(|t| quality_results(&t, theme)))
    }

    fn stun_card(&self, m: &Model, session: bool, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let test = self.stun.as_ref().map(|f| f.get().clone());
        let running = test.as_ref().is_some_and(|t| t.running);
        let button = run_button("stun-run", "STUN", running, session, cx, |this: &mut Self, cx| {
            match &this.stun {
                Some(test) if test.get().running => test.stop(),
                _ => this.start_stun(cx),
            }
            cx.notify();
        });
        let outbound = outbound_picker("stun-outbound", &self.stun_outbound, &m.runtime.outbounds, running, cx, |this, tag| {
            this.stun_outbound = tag
        });
        setting_card(theme)
            .id("stun")
            .role(Role::Group)
            .aria_label("STUN")
            .child(section_header(AppIcon::ArrowsLeftRight, teal_color(), "STUN", Some(button)))
            .child(setting_row("服务器", control(text_input(&self.stun_server, cx).aria_label("STUN 服务器").disabled(running).font_family(theme.mono_font_family.clone()).text_xs()), theme))
            .child(setting_row("出站", control(outbound), theme))
            .children(test.map(|t| stun_results(&t, theme, cx)))
    }
}

impl Render for ToolsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        let session = self.session.is_some() && m.runtime.session == self.session;
        v_flex().gap_4().child(self.quality_card(m, session, theme, cx)).child(self.stun_card(m, session, theme, cx))
    }
}

fn control(element: impl IntoElement) -> Div {
    div().w(px(CONTROL_WIDTH)).child(element)
}

/// `element` faded, and closed to the pointer while `inert`.
fn inert(element: impl IntoElement, inert: bool) -> Div {
    div()
        .relative()
        .when(inert, |el| el.opacity(0.5))
        .child(element)
        .when(inert, |el| el.child(div().absolute().inset_0().occlude()))
}

/// Starts the test, or stops it while it runs.
fn run_button(
    id: &'static str,
    name: &'static str,
    running: bool,
    session: bool,
    cx: &Context<ToolsView>,
    toggle: fn(&mut ToolsView, &mut Context<ToolsView>),
) -> AnyElement {
    let click = cx.listener(move |this, _, _, cx| toggle(this, cx));
    if running {
        action_button(id, cx)
            .icon(Icon::new(AppIcon::Stop))
            .label("停止")
            .accessibility_label(SharedString::from(format!("停止 {name}")))
            .on_click(click)
            .into_any_element()
    } else {
        primary_button(id)
            .icon(Icon::new(AppIcon::Play))
            .label("开始测试")
            .accessibility_label(SharedString::from(format!("开始 {name}")))
            .disabled_raised(!session)
            .on_click(click)
            .into_any_element()
    }
}

/// Whether a test can go through outbound `o`: any that carries traffic.
fn selectable(o: &Item) -> bool {
    !matches!(o.kind.as_str(), "dns" | "block")
}

/// Whether `current` names an outbound missing from `outbounds`: false for the default outbound
/// (empty) and while `outbounds` is empty, before the core has listed them.
fn missing_outbound(current: &str, outbounds: &[Item]) -> bool {
    !current.is_empty() && !outbounds.is_empty() && !outbounds.iter().any(|o| selectable(o) && o.tag == current)
}

/// The outbound a test goes through: the default one (empty), or any outbound of the core that
/// carries traffic.
fn outbound_picker(
    id: &'static str,
    current: &str,
    outbounds: &[Item],
    disabled: bool,
    cx: &Context<ToolsView>,
    set: fn(&mut ToolsView, String),
) -> AnyElement {
    let label = if current.is_empty() { "默认".to_owned() } else { current.to_owned() };
    if disabled {
        return inert(picker::field("出站", AppIcon::Route, label, false, cx), true).into_any_element();
    }
    let view = cx.entity();
    let field = move |open, cx: &App| picker::field("出站", AppIcon::Route, label, open, cx).into_any_element();
    Picker::new(id, field, move |value, _, cx| {
        let tag = value.to_string();
        view.update(cx, |this, cx| {
            set(this, tag);
            cx.notify();
        })
    })
    .title("出站")
    .width(px(CONTROL_WIDTH))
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
                        Some(ms) => item.trailing(format!("{ms}ms"), Some(delay_color(ms))),
                        None => item,
                    };
                    if i == 0 { item.apart() } else { item }
                }),
        ),
    )
    .into_any_element()
}

/// A result: its name over the value, and beside the name what qualifies it or a spinner while
/// it is being measured.
fn result(label: &'static str, value: AnyElement, aside: Option<AnyElement>, pending: bool, theme: &Theme) -> Div {
    let aside = if pending { Some(Spinner::new().color(theme.muted_foreground).with_size(px(11.)).into_any_element()) } else { aside };
    tile(theme)
        .border_1()
        .border_color(recessed_border(theme))
        .min_w_0()
        .h(px(RESULT_HEIGHT))
        .px_3()
        .py(px(9.))
        .flex()
        .flex_col()
        .justify_between()
        .child(
            h_flex()
                .h(px(16.))
                .gap_1p5()
                .child(div().flex_1().min_w_0().text_size(px(11.)).text_color(theme.muted_foreground).truncate().child(label))
                .children(aside),
        )
        .child(value)
}

/// A figure with its unit, or a dash before it is known.
fn figure(text: Option<String>, theme: &Theme) -> AnyElement {
    match text {
        Some(text) => super::widgets::metric(&text, 16., theme.foreground, theme).into_any_element(),
        None => dash(theme),
    }
}

fn dash(theme: &Theme) -> AnyElement {
    div().text_size(px(16.)).line_height(px(18.4)).font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground.opacity(0.6)).child("—").into_any_element()
}

/// Words on a tile in place of a figure.
fn words(text: impl Into<SharedString>, color: Hsla) -> AnyElement {
    div().text_size(px(13.)).line_height(px(18.4)).font_weight(FontWeight::SEMIBOLD).text_color(color).truncate().child(text.into()).into_any_element()
}

/// The results under a test's settings: a line while the test sets up, the figures as they come,
/// and why it failed.
fn results(waiting: Option<&'static str>, figures: Option<Div>, error: Option<&app_state::Error>, theme: &Theme) -> Div {
    v_flex()
        .mt_1()
        .pt_3()
        .pb_2p5()
        .gap_2()
        .border_t_1()
        .border_color(hairline(theme))
        .children(waiting.map(|text| {
            h_flex()
                .h(px(RESULT_HEIGHT))
                .gap_2()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().color(theme.muted_foreground).with_size(px(13.)))
                .child(text)
        }))
        .children(figures)
        .children(error.map(|error| failure("测试失败", error, theme)))
}

fn quality_results(t: &NetworkQuality, theme: &Theme) -> Div {
    let accuracy = |accuracy: Option<app_state::core::tools::Accuracy>, measured: bool| {
        accuracy.filter(|_| measured).map(|a| tag(format!("精度{}", a.text()), grade_color(a.grade()), theme).into_any_element())
    };
    let positive = |n: u64, text: fn(u64) -> String| (n > 0).then(|| text(n));
    let bitrate = |bps: u64| {
        let (value, unit) = format::bitrate(bps);
        format!("{value} {unit}")
    };
    let a = t.accuracy;
    let figures = t.reported.then(|| {
        div()
            .grid()
            .grid_cols(3)
            .gap_2()
            .child(result("下载", figure(positive(t.download, bitrate), theme), accuracy(a.map(|a| a.download), t.download > 0), t.measuring(QualityPhase::Download), theme))
            .child(result("上传", figure(positive(t.upload, bitrate), theme), accuracy(a.map(|a| a.upload), t.upload > 0), t.measuring(QualityPhase::Upload), theme))
            .child(result("空闲延迟", figure(positive(t.idle_latency_ms.into(), |ms| format!("{ms} ms")), theme), None, false, theme))
            .child(result("下载 RPM", figure(positive(t.download_rpm.into(), |n| n.to_string()), theme), accuracy(a.map(|a| a.download_rpm), t.download_rpm > 0), t.measuring(QualityPhase::Download), theme))
            .child(result("上传 RPM", figure(positive(t.upload_rpm.into(), |n| n.to_string()), theme), accuracy(a.map(|a| a.upload_rpm), t.upload_rpm > 0), t.measuring(QualityPhase::Upload), theme))
            .child(result("用时", figure(positive(t.elapsed_ms, |ms| format!("{:.1} s", ms as f64 / 1000.)), theme), None, false, theme))
    });
    let waiting = (t.running && !t.reported).then_some("正在获取配置");
    results(waiting, figures, t.error.as_ref(), theme)
}

fn stun_results(t: &Stun, theme: &Theme, cx: &App) -> Div {
    let nat = |nat: Option<Nat>| match nat {
        Some(nat) => {
            let color = nat.grade().map_or(theme.muted_foreground, grade_color);
            h_flex().child(tag(nat.text(), color, theme)).into_any_element()
        }
        None => dash(theme),
    };
    let copy = (!t.address.is_empty()).then(|| {
        let address = t.address.clone();
        quiet_button("stun-copy-address", cx)
            .xsmall()
            .tooltip("复制外部地址")
            .accessibility_label("复制外部地址")
            .icon(Icon::new(AppIcon::Copy))
            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(address.clone())))
            .into_any_element()
    });
    let address = if t.address.is_empty() {
        dash(theme)
    } else {
        div().text_size(px(13.)).line_height(px(18.4)).font_weight(FontWeight::SEMIBOLD).font_family(theme.mono_font_family.clone()).truncate().child(t.address.clone()).into_any_element()
    };
    let detecting = t.running && t.nat_detectable.is_none();
    let figures = t.reported.then(|| {
        let grid = div()
            .grid()
            .grid_cols(2)
            .gap_2()
            .child(result("外部地址", address, copy, false, theme))
            .child(result("延迟", figure((t.latency_ms > 0).then(|| format!("{} ms", t.latency_ms)), theme), None, false, theme));
        if t.nat_detectable == Some(false) {
            grid.child(result("NAT 类型", words("服务器不支持检测", theme.muted_foreground), None, false, theme).col_span(2))
        } else {
            grid.child(result("NAT 映射", nat(t.mapping), None, detecting && t.mapping.is_none(), theme))
                .child(result("NAT 过滤", nat(t.filtering), None, detecting && t.filtering.is_none(), theme))
        }
    });
    let waiting = (t.running && !t.reported).then_some("正在绑定");
    results(waiting, figures, t.error.as_ref(), theme)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
