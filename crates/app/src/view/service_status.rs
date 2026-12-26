use std::time::Duration;

use app_state::format;
use app_state::dashboard::{CARD_HEADER, lamp_columns};
use app_state::service_status::{Check, Service, Status};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::motion::{Spring, spring};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, BoxShadow, Context, Corners, Div, ElementId, Entity, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, RenderOnce, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, img, px,
};
use isocountry::CountryCode;

use super::look::LOOK;
use super::menu::MenuItem;
use super::drawer::{self, PADDING_X};
use super::dashboard;
use super::press::PressButton;
use super::widgets::{
    FRAMED_BOARD, Pressable, TILE_RADIUS, TactileSwitch, accent_color, accent_ink, bad_color, board, control_press, fair_color, good_color,
    icon_well, plate_hover, plate_light, quiet_button, tabular, tile_corners, tile_plate, tint_ink, tooltip,
};
use crate::assets::{AppIcon, Flag, flag_image};
use crate::model::Model;

const TITLE: &str = "服务状态";
const CHECK_ALL: &str = "全部检测";
const MANAGE: &str = "管理服务";
const PENDING: &str = "待检测";
const LOADING: &str = "加载中…";
const CHECKING: &str = "检测中";
const ROW_HEIGHT: f32 = 58.;
const FLAG: f32 = 14.;
const LAMP_GAP: f32 = if FRAMED_BOARD { 1. } else { 5. };
const LAMP_EDGE: f32 = if FRAMED_BOARD { 1. } else { 0.25 };
const LIGHT: Duration = Duration::from_millis(140);
const DIM: Duration = Duration::from_millis(520);

fn icon(service: Service) -> AppIcon {
    match service {
        Service::Youtube => AppIcon::ServiceYoutube,
        Service::Chatgpt => AppIcon::ServiceChatgpt,
        Service::Claude => AppIcon::ServiceClaude,
        Service::Gemini => AppIcon::ServiceGemini,
        Service::Netflix => AppIcon::ServiceNetflix,
        Service::DisneyPlus => AppIcon::ServiceDisneyPlus,
        Service::PrimeVideo => AppIcon::ServicePrimeVideo,
        Service::Spotify => AppIcon::ServiceSpotify,
        Service::Tiktok => AppIcon::ServiceTiktok,
        Service::Discord => AppIcon::ServiceDiscord,
        Service::Bilibili => AppIcon::ServiceBilibili,
    }
}

fn tone(status: Status) -> Hsla {
    match status {
        Status::Available => good_color(),
        Status::Unavailable | Status::Timeout | Status::Failed => bad_color(),
        Status::Restricted | Status::DisallowedIsp | Status::Blocked | Status::UnsupportedRegion
        | Status::OriginalsOnly | Status::ComingSoon => fair_color(),
    }
}

fn glyph(service: Service, status: Option<Status>, size: f32, theme: &Theme) -> Div {
    icon_well(icon(service), size, theme)
        .bg(theme.background).rounded_full()
        .flex_shrink_0()
        .relative()
        .children(status.map(|status| {
            div().absolute().right_0().bottom_0().size(px(9.)).rounded_full()
                .border(px(1.5)).border_color(theme.background).bg(tone(status))
        }))
}

fn readout(m: &Model, service: Service, theme: &Theme) -> (String, Hsla, Option<Status>) {
    if let Some(check) = m.service_check(service) {
        let label = check.latency.map_or_else(|| check.status.label().to_owned(), |duration| format!("{} ms", duration.as_millis()));
        let ink = if check.status == Status::Available { super::widgets::secondary_ink(theme) } else { tint_ink(tone(check.status), theme) };
        (label, ink, Some(check.status))
    } else {
        let label = if m.checking_service(service) { LOADING } else { PENDING };
        (label.into(), theme.muted_foreground, None)
    }
}

fn check_all(id: &'static str, model: &Entity<Model>, m: &Model, targets: Vec<Service>, labeled: bool, cx: &App) -> PressButton {
    let loading = targets.iter().any(|&service| m.checking_service(service));
    let model = model.clone();
    quiet_button(id, cx)
        .icon(AppIcon::Lightning)
        .loading(loading)
        .when(labeled, |button| button.label(CHECK_ALL))
        .accessibility_label(CHECK_ALL)
        .tooltip(CHECK_ALL)
        .disabled(!m.can_check_services())
        .on_click(move |_, _, cx| model.update(cx, |m, cx| m.check_services(targets.clone(), true, cx)))
}

pub fn card(model: &Entity<Model>, m: &Model, width: f32, theme: &Theme, cx: &App) -> Stateful<Div> {
    let services = m.settings.services.enabled();
    let check = check_all("service-card-check", model, m, services.clone(), false, cx).xsmall();
    let drawer_model = model.clone();
    let open = quiet_button("service-card-open", cx).xsmall().mr(px(-4.)).icon(AppIcon::CaretRight).accessibility_label(TITLE).tooltip(TITLE).on_click(move |_, window, cx| {
        let view = cx.new(|cx| ServiceDrawer::new(drawer_model.clone(), cx));
        drawer::open(TITLE, view, window, cx);
    });
    let columns = lamp_columns(services.len(), width);
    let lines = services.len().div_ceil(columns);
    let rows = (0..lines).map(|line| {
        let tiles = (0..columns).map(|column| {
            let corners = tile_corners([line == 0, column == columns - 1, line == lines - 1, column == 0]);
            match services.get(line * columns + column) {
                Some(&service) => Lamp::new(model, m, service, corners, lines < 3).into_any_element(),
                None if FRAMED_BOARD => plate(corners, theme).into_any_element(),
                None => div().flex_1().into_any_element(),
            }
        });
        h_flex().flex_1().min_h_0().gap(px(LAMP_GAP)).children(tiles)
    });
    dashboard::panel("service-status", TITLE, theme)
        .child(h_flex().h(px(CARD_HEADER)).flex_shrink_0().child(h_flex().flex_1().gap_2().child(dashboard::section(TITLE, theme)).children(m.services_checked_at().map(|at| dashboard::note(format::ago(format::now_ms() - at), theme)))).child(check).child(open))
        .child(board(theme).gap(px(LAMP_GAP)).children(rows))
}

fn rounded(el: Div, corners: Corners<Pixels>) -> Div {
    el.rounded_tl(corners.top_left).rounded_tr(corners.top_right).rounded_bl(corners.bottom_left).rounded_br(corners.bottom_right)
}

fn plate(corners: Corners<Pixels>, theme: &Theme) -> Div {
    rounded(div().relative().flex_1().min_w_0().h_full().bg(tile_plate(theme)).shadow(plate_light(theme)), corners)
}

#[derive(IntoElement)]
struct Lamp {
    model: Entity<Model>,
    service: Service,
    check: Option<Check>,
    checking: bool,
    enabled: bool,
    corners: Corners<Pixels>,
    named: bool,
}

impl Lamp {
    fn new(model: &Entity<Model>, m: &Model, service: Service, corners: Corners<Pixels>, named: bool) -> Self {
        Self { model: model.clone(), service, check: m.service_check(service).cloned(), checking: m.checking_service(service), enabled: m.can_check_services(), corners, named }
    }

    fn light(&self, name: &'static str, on: bool, window: &mut Window, cx: &mut App) -> f32 {
        let motion = Spring::new(if on { LIGHT } else { DIM });
        spring((ElementId::from(("service-lamp", self.service as usize)), name), if on { 1_f32 } else { 0. }, motion, window, cx).clamp(0., 1.)
    }
}

fn caption(check: &Check) -> String {
    match check.latency {
        Some(latency) if check.status == Status::Available => format!("{} ms", latency.as_millis()),
        _ => check.status.label().to_owned(),
    }
}

fn describe(service: Service, check: Option<&Check>, checking: bool) -> String {
    let status = match check {
        _ if checking => CHECKING.to_owned(),
        Some(check) => check.status.label().to_owned(),
        None => PENDING.to_owned(),
    };
    let latency = check.and_then(|check| check.latency).map(|latency| format!("{} ms", latency.as_millis()));
    let region = check.and_then(|check| check.region.clone());
    let ip = check.and_then(|check| check.ip).map(|ip| ip.to_string());
    [Some(service.name().to_owned()), Some(status), latency, region, ip].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

impl RenderOnce for Lamp {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let fault = self.check.as_ref().map(|check| check.status).filter(|status| *status != Status::Available).map(tone);
        let work = self.light("work", self.checking, window, cx);
        let alarm = self.light("alarm", fault.is_some() && !self.checking, window, cx);
        let Self { model, service, check, checking, enabled, corners, named } = self;
        let theme = cx.theme();
        let label: SharedString = describe(service, check.as_ref(), checking).into();
        let glow = |color: Hsla, strength: f32| {
            let dark = theme.is_dark();
            rounded(div().absolute().inset_0(), corners)
                .bg(color.opacity(strength * if dark { 0.22 } else { 0.14 }))
                .shadow(vec![BoxShadow::new(px(0.), px(0.), color.opacity(strength * LAMP_EDGE * if dark { 0.7 } else { 0.42 })).blur_radius(px(14.)).inset()])
        };
        let ink = fault.filter(|_| !checking).map_or(theme.foreground, |fault| tint_ink(fault, theme));
        let faded = if check.is_none() && !checking { 0.35 } else { 1. };
        let busy = checking || !enabled;
        let mark = if named { 20. } else { 16. };
        plate(corners, theme)
            .id(("service-lamp", service as usize))
            .test_support()
            .role(Role::Button)
            .aria_label(label.clone())
            .tooltip(tooltip(label))
            .when(!busy, |el| {
                el.pressable(theme)
                    .cursor(LOOK.control_cursor)
                    .group("service-lamp")
                    .child(rounded(div().absolute().inset_0(), corners).opacity(0.).bg(plate_hover(theme)).group_hover("service-lamp", |s| s.opacity(1.)))
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.check_services(vec![service], true, cx)))
            })
            .when(work > 0., |el| el.child(glow(accent_ink(theme), work * 0.6)))
            .when_some(fault.filter(|_| alarm > 0.), |el, fault| el.child(glow(fault, alarm)))
            .child(
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap(px(3.))
                    .child(
                        h_flex().h(px(mark)).justify_center().opacity(faded).text_color(ink).child(Icon::new(icon(service)).flex_shrink_0().size(px(if service == Service::PrimeVideo { mark * 2. } else { mark }))),
                    )
                    .when(named, |el| el.child(div().max_w_full().px(px(4.)).truncate().text_size(px(12.)).line_height(px(15.)).font_weight(FontWeight::MEDIUM).text_color(ink).child(service.name())))
                    .child(
                        h_flex()
                            .h(px(13.))
                            .when(checking, |el| el.opacity(0.))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .line_height(px(13.))
                                    .whitespace_nowrap()
                                    .font_features(tabular())
                                    .text_color(if fault.is_some() { ink } else { theme.muted_foreground })
                                    .child(check.as_ref().map_or(PENDING.to_owned(), caption)),
                            ),
                    ),
            )
    }
}

struct ServiceDrawer {
    model: Entity<Model>,
    managing: bool,
}

impl ServiceDrawer {
    fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self { model, managing: false }
    }
}

impl Render for ServiceDrawer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let m = self.model.read(cx);
        let enabled = m.settings.services.enabled();
        let mut toolbar = h_flex().flex_shrink_0().justify_between().gap_2().px(px(PADDING_X)).py_2();
        let body = v_flex().flex_1().min_h_0().px(px(PADDING_X)).pb_4().gap_1();
        let body = if self.managing {
            let back = quiet_button("service-back", cx).icon(AppIcon::CaretLeft).label(MANAGE)
                .accessibility_label("返回服务状态").tooltip("返回")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.managing = false;
                    cx.notify();
                }));
            toolbar = toolbar.child(back);
            let order = m.settings.services.ordered();
            body.id("service-manage-list").overflow_y_scroll().children(order.iter().enumerate().map(|(index, &service)| {
                let on = enabled.contains(&service);
                let toggle = Toggle { on, locked: on && enabled.len() == 1 };
                manage_row(&self.model, &order, index, toggle, theme, cx)
            }))
        } else {
            let manage = quiet_button("service-manage", cx).icon(AppIcon::Sliders).label(MANAGE)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.managing = true;
                    cx.notify();
                }));
            toolbar = toolbar.child(check_all("service-drawer-check", &self.model, m, enabled.clone(), true, cx)).child(manage);
            body.id("service-list").overflow_y_scroll().children(enabled.into_iter().map(|service| {
                check_row(&self.model, m, service, theme)
            }))
        };
        v_flex().h_full().min_h_0().child(toolbar).child(body)
    }
}

fn check_row(model: &Entity<Model>, m: &Model, service: Service, theme: &Theme) -> Stateful<Div> {
    let (status, ink, dot) = readout(m, service, theme);
    let outlet = m.service_check(service).map_or_else(|| "—".into(), |check| {
        match (check.region.as_deref(), check.ip) {
            (Some(region), Some(ip)) => format!("{region} · {ip}"),
            (Some(region), None) => region.to_owned(),
            (None, Some(ip)) => ip.to_string(),
            (None, None) => "—".into(),
        }
    });
    let flag = m.service_check(service).and_then(|check| region_flag(check.region.as_deref()?));
    let active = m.can_check_services() && !m.checking_service(service);
    let model = model.clone();
    let label: SharedString = format!("{} · {status} · {outlet}", service.name()).into();
    row(("service-check-row", service as usize))
        .aria_label(label.clone())
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .when(active, |el| el.role(Role::Button).pressable_row(theme).cursor(LOOK.control_cursor)
            .hover(|style| style.bg(theme.list_hover))
            .active(|style| style.bg(control_press(theme)))
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.check_services(vec![service], true, cx))))
        .child(glyph(service, dot, 34., theme))
        .child(row_title(service, Some((flag, outlet)), theme))
        .child(div().flex_shrink_0().text_xs().font_features(tabular()).text_color(ink).child(status))
}

fn region_flag(region: &str) -> Option<Flag> {
    Flag::new(match region {
        "AC" | "CP" | "DG" | "EA" | "EU" | "IC" | "TA" | "UN" | "XK" => region,
        _ => CountryCode::for_alpha2(region).or_else(|_| CountryCode::for_alpha3(region)).ok()?.alpha2(),
    })
}

fn row(id: impl Into<ElementId>) -> Stateful<Div> {
    h_flex().id(id).h(px(ROW_HEIGHT)).flex_shrink_0().gap_2p5().px_2().rounded(px(TILE_RADIUS))
}

fn row_title(service: Service, detail: Option<(Option<Flag>, String)>, theme: &Theme) -> Div {
    v_flex().flex_1().min_w_0()
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(service.name()))
        .children(detail.map(|(flag, detail)| {
            h_flex().gap_1().text_xs().text_color(theme.muted_foreground)
                .children(flag.map(|flag| img(flag_image(flag, FLAG)).size(px(FLAG)).flex_shrink_0()))
                .child(div().min_w_0().truncate().child(detail))
        }))
}

struct Toggle {
    on: bool,
    locked: bool,
}

#[derive(Clone)]
struct DraggedService {
    service: Service,
    index: usize,
}

struct DragPreview(Service);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex().h(px(42.)).px_3().gap_2p5().rounded(px(TILE_RADIUS))
            .bg(theme.popover.opacity(0.95)).shadow(super::widgets::popover_shadow(theme))
            .child(icon_well(icon(self.0), 26., theme))
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.popover_foreground).child(self.0.name()))
    }
}

fn manage_row(model: &Entity<Model>, order: &[Service], index: usize, toggle: Toggle, theme: &Theme, cx: &App) -> Stateful<Div> {
    let service = order[index];
    let (toggle_model, drop_model, menu_model) = (model.clone(), model.clone(), model.clone());
    let switch = TactileSwitch::new(("service-toggle", service as usize))
        .checked(toggle.on)
        .disabled(toggle.locked)
        .accessibility_label(service.name())
        .on_click(move |&on, _, cx| toggle_model.update(cx, |m, cx| m.set_service_enabled(service, on, cx)));
    let up = index.checked_sub(1).map(|i| order[i]);
    let down = order.get(index + 1).copied();
    let menu = quiet_button(("service-reorder", service as usize), cx)
        .icon(AppIcon::DotsThree)
        .accessibility_label(format!("调整 {} 顺序", service.name()))
        .menu(gpui_kit::Anchor::TopLeft, move |menu, _| {
            [("上移", AppIcon::ArrowUp, up, false), ("下移", AppIcon::ArrowDown, down, true)]
                .into_iter().fold(menu, |menu, (label, icon, anchor, after)| {
                    let model = menu_model.clone();
                    let run = move |_: &mut Window, cx: &mut App| {
                        if let Some(anchor) = anchor {
                            model.update(cx, |m, cx| m.reorder_service(service, anchor, after, cx));
                        }
                    };
                    menu.item(MenuItem::new(label, run).icon(icon).disabled(anchor.is_none()))
                })
        });
    let dragged = DraggedService { service, index };
    row(("service-manage-row", service as usize))
        .role(Role::ListItem)
        .hover(|style| style.bg(theme.list_hover))
        .drag_over::<DraggedService>(move |style, dragged, _, _| {
            if dragged.index == index {
                style.opacity(0.5)
            } else if dragged.index > index {
                style.border_t_2().border_color(accent_color()).bg(accent_color().opacity(0.04))
            } else {
                style.border_b_2().border_color(accent_color()).bg(accent_color().opacity(0.04))
            }
        })
        .on_drop(move |dragged: &DraggedService, _, cx| {
            drop_model.update(cx, |m, cx| m.reorder_service(dragged.service, service, dragged.index < index, cx));
        })
        .child(h_flex().id(("service-drag", service as usize)).flex_1().h_full().min_w_0().gap_2p5()
            .cursor_grab()
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| DragPreview(dragged.service)))
            .child(glyph(service, None, 34., theme).when(!toggle.on, |el| el.opacity(0.55)))
            .child(row_title(service, None, theme)))
        .child(menu)
        .child(switch)
}

#[cfg(test)]
mod tests {
    use app_state::core::{SessionId, Snapshot};
    use app_state::helper::Connection;
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;
    use helper_api::proto::{ApiEndpoint, CoreState, Status as CoreStatus};

    use super::*;
    use crate::view::test_ui::Ui;

    #[test]
    fn flags_for_service_region_codes() {
        for (region, alpha2) in [("SG", "sg"), ("JPN", "jp"), ("HK", "hk"), ("XK", "xk")] {
            assert_eq!(region_flag(region), Some(Flag::new(alpha2).unwrap()), "{region}");
        }
        for country in isocountry::CountryCode::iter() {
            assert!(region_flag(country.alpha2()).is_some(), "{country}");
        }
        assert_eq!(region_flag("ZZ"), None);
    }

    #[test]
    fn a_lamp_says_what_was_found() {
        let check = Check { latency: Some(Duration::from_millis(90)), region: Some("US".into()), ..Check::new(Status::OriginalsOnly) };
        assert_eq!(caption(&check), "仅限自制内容");
        assert_eq!(caption(&Check { status: Status::Available, ..check.clone() }), "90 ms");
        assert_eq!(caption(&Check::new(Status::Available)), "可用");
        assert_eq!(describe(Service::Netflix, Some(&check), false), "Netflix · 仅限自制内容 · 90 ms · US");
        assert_eq!(describe(Service::Netflix, None, true), "Netflix · 检测中");
        assert_eq!(describe(Service::Netflix, None, false), "Netflix · 待检测");
    }

    fn lamps(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            Service::ALL.iter().filter_map(|&service| Some(window.try_find(("service-lamp", service as usize))?.label()?.to_string())).collect()
        })
    }

    #[gpui_kit::test]
    async fn the_overview_checks_every_enabled_service(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        ui.fixture.model.update(cx, |m, cx| {
            m.set_service_enabled(Service::Netflix, false, cx);
            let api = Some(ApiEndpoint { port: 1, ..Default::default() });
            m.connection = Connection::Connected { status: Box::new(CoreStatus { state: CoreState::Running.into(), api, ..Default::default() }) };
            cx.notify();
        });
        assert!(lamps(&ui, cx).iter().all(|label| label.ends_with("待检测")));
        ui.fixture.model.update(cx, |m, cx| {
            m.runtime = Snapshot { session: Some(SessionId::new(1, 1)), sampled: true, ..Default::default() };
            cx.notify();
        });
        lamps(&ui, cx);
        let labels = lamps(&ui, cx);
        assert_eq!(labels.len(), Service::ALL.len() - 1);
        assert!(labels.iter().all(|label| label.ends_with("检测中")), "{labels:?}");
    }
}
