use app_state::dashboard::{ServiceGrid, service_grid};
use app_state::service_status::{Service, Status};
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Context, Div, ElementId, Entity, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, img, px,
};
use isocountry::CountryCode;

use super::drawer::{self, PADDING_X};
use super::dashboard;
use super::widgets::{
    Pressable, TILE_RADIUS, TactileSwitch, accent_color, bad_color, control_press, fair_color, good_color,
    icon_ink, icon_well, quiet_button, tabular, text_width, tile, tint, tint_ink,
};
use crate::assets::{AppIcon, Flag, flag_image};
use crate::model::Model;

const TITLE: &str = "服务状态";
const CHECK_ALL: &str = "全部检测";
const MANAGE: &str = "管理服务";
const PENDING: &str = "待检测";
const LOADING: &str = "加载中…";
const ROW_HEIGHT: f32 = 58.;
const FLAG: f32 = 14.;
const CELL_GAP: f32 = 8.;
const CELL_ICON: f32 = 26.;

fn grid(m: &Model, width: f32) -> ServiceGrid {
    let traffic = m.current_metrics().and_then(|metrics| metrics.traffic);
    service_grid(&m.runtime, traffic.as_ref(), m.card_profile().is_some(), width)
}

pub fn shown(m: &Model, width: f32) -> Vec<Service> {
    let ServiceGrid { columns, rows, .. } = grid(m, width);
    m.settings.services.enabled().into_iter().take(columns * rows).collect()
}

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

fn check_all(id: &'static str, model: &Entity<Model>, m: &Model, targets: Vec<Service>, labeled: bool, cx: &App) -> Button {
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

pub fn card(model: &Entity<Model>, m: &Model, width: f32, theme: &Theme, window: &Window, cx: &App) -> Stateful<Div> {
    let targets = shown(m, width);
    let ServiceGrid { columns, width, .. } = grid(m, width);
    let paired = columns > 1;
    let completed = targets.iter().filter_map(|&service| m.service_check(service));
    let problems = completed.clone().filter(|check| check.status != Status::Available).count();
    let verdict = if problems > 0 {
        Some((format!("{problems} 项异常"), fair_color()))
    } else if completed.count() == targets.len() {
        Some(("全部可用".into(), good_color()))
    } else {
        None
    };
    let summary = verdict.map(|(text, color)| {
        div().flex_shrink_0().rounded_full().px_2().py_0p5().text_xs()
            .bg(tint(color, theme)).text_color(tint_ink(color, theme)).child(text)
    });
    let check = check_all("service-card-check", model, m, targets.clone(), false, cx).xsmall();
    let model = model.clone();
    let open = quiet_button("service-card-open", cx)
        .xsmall()
        .mr(px(-4.))
        .icon(AppIcon::CaretRight)
        .accessibility_label(TITLE)
        .tooltip(TITLE)
        .on_click(move |_, window, cx| {
            let view = cx.new(|cx| ServiceDrawer::new(model.clone(), cx));
            drawer::open(TITLE, view, window, cx);
        });
    let cell_width = (width - 2. * dashboard::PAD - CELL_GAP * (columns - 1) as f32) / columns as f32;
    let named = targets.iter().all(|&service| {
        let status = text_width(&readout(m, service, theme).0, 12., FontWeight::NORMAL, window).max(text_width("9999 ms", 12., FontWeight::NORMAL, window));
        2. * CELL_GAP + CELL_ICON + 2. * CELL_GAP + text_width(service.name(), 12., FontWeight::MEDIUM, window) + status < cell_width
    });
    let grid = v_flex().flex_1().min_h_0().gap_2().children(targets.chunks(columns).map(|row| {
        h_flex().flex_1().min_h_0().gap_2()
            .children(row.iter().map(|&service| cell(m, service, named, theme)))
            .children((row.len()..columns).map(|_| div().flex_1()))
    }));

    super::widgets::card(theme)
        .id("service-status")
        .role(Role::Group)
        .aria_label(TITLE)
        .px(px(dashboard::PAD))
        .py(px(dashboard::PAD))
        .gap(px(dashboard::HEADER_GAP))
        .child(
            h_flex().h(px(dashboard::HEADER)).flex_shrink_0().gap_2()
                .child(dashboard::glyph(AppIcon::ListChecks, 15., icon_ink(theme)))
                .child(dashboard::title(TITLE, theme))
                .when(paired, |el| el.children(summary))
                .child(div().flex_1())
                .when(paired, |el| el.child(check))
                .child(open),
        )
        .child(grid)
}

fn cell(m: &Model, service: Service, named: bool, theme: &Theme) -> Stateful<Div> {
    let (status, ink, dot) = readout(m, service, theme);
    let label: SharedString = format!("{} · {status}", service.name()).into();
    tile(theme)
        .id(("service-cell", service as usize))
        .role(Role::Group)
        .aria_label(label.clone())
        .flex_1().min_w_0().h_full().px_2().flex().items_center().gap_2()
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .child(glyph(service, dot, CELL_ICON, theme))
        .when(named, |el| el.child(div().flex_1().min_w_0().truncate().text_xs().font_weight(FontWeight::MEDIUM).child(service.name())))
        .child(div().min_w_0().truncate().text_xs().font_features(tabular()).text_color(ink).child(status))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            let marked = shown(m, f32::from(super::content_width(window)));
            let order = m.settings.services.ordered();
            body.id("service-manage-list").overflow_y_scroll().children(order.iter().enumerate().map(|(index, &service)| {
                let on = enabled.contains(&service);
                let toggle = Toggle { on, locked: on && enabled.len() == 1, shown: marked.contains(&service) };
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
        .when(active, |el| el.role(Role::Button).pressable_row(theme).cursor_pointer()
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

#[cfg(test)]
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
    shown: bool,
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
        .dropdown_menu(move |menu, _, _| {
            [("上移", AppIcon::ArrowUp, up, false), ("下移", AppIcon::ArrowDown, down, true)]
                .into_iter().fold(menu, |menu, (label, icon, anchor, after)| {
                    let model = menu_model.clone();
                    menu.item(PopupMenuItem::new(label).icon(Icon::new(icon)).disabled(anchor.is_none())
                        .on_click(move |_, _, cx| {
                            if let Some(anchor) = anchor {
                                model.update(cx, |m, cx| m.reorder_service(service, anchor, after, cx));
                            }
                        }))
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
            .child(row_title(service, toggle.shown.then(|| (None, "显示在概览".into())), theme)))
        .child(menu)
        .child(switch)
}
