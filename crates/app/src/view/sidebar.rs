use std::rc::Rc;
use std::time::Duration;

use app_state::helper::{Connection, Health};
use app_state::launch::Phase;
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::Spring;
use gpui_kit::base::motion::spring;
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, AnyWindowHandle, App, BoxShadow, Context, Entity, FontWeight, Global, Hsla, InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, MouseMoveEvent, ParentElement, Pixels,
    RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, point, px,
};
use helper_api::proto::CoreState;

use super::widgets::{Pressable, keep_in_view};
use super::{CONTENT_TOP_PADDING, Entry, MainView, Page, TITLE_BAR_HEIGHT, events, widgets};
use crate::assets::AppIcon;
use crate::model::Model;

gpui_kit::actions!(sidebar, [ToggleSidebar]);

pub(super) const NAV: [(&str, &[Page]); 3] = [
    ("活动", &[Page::Overview, Page::Connections, Page::Dns, Page::Logs]),
    ("代理", &[Page::Proxies, Page::Network, Page::Profiles]),
    ("设置", &[Page::Core, Page::System, Page::Tools, Page::About]),
];

const ROW: f32 = if cfg!(windows) { 36. } else { 32. };
const ROW_GAP: f32 = if cfg!(windows) { 4. } else { 0. };
const INSET: f32 = if cfg!(windows) { 4. } else { 10. };
const ICON_BOX: f32 = if cfg!(windows) { 40. } else { 34. };
pub(super) const ICON: f32 = if cfg!(windows) { 18. } else { 16. };
const TEXT: f32 = if cfg!(windows) { 14. } else { 13. };
pub(super) const RADIUS: f32 = if cfg!(windows) { 4. } else { 8. };
const RAIL: f32 = if cfg!(windows) { 48. } else { 0. };
const CAPTION: f32 = if cfg!(windows) { 28. } else { 32. };
const SEPARATOR: f32 = 13.;
const ROOMY: f32 = 1008.;
const FOOT: f32 = 40.;
const MARK_HEIGHT: f32 = 16.;
const TOP: f32 = if cfg!(windows) { 8. } else { 52. };
const FLOAT_TOP: f32 = 8.;
const LEAVE: f32 = 24.;
pub(super) const OPEN: f32 = 204.;

pub(super) struct Sidebar {
    model: WeakEntity<Model>,
    window: AnyWindowHandle,
    width: f32,
    peek: bool,
    tight: bool,
    entering: bool,
}

impl Global for Sidebar {}

impl Sidebar {
    fn docked(cx: &App) -> bool {
        let this = cx.global::<Self>();
        !this.tight && !this.model.upgrade().is_some_and(|model| model.read(cx).settings.sidebar_collapsed)
    }

    pub(super) fn width(cx: &App) -> f32 {
        cx.global::<Self>().width
    }

    fn peek(on: bool, cx: &mut App) {
        if cx.global::<Self>().peek != on {
            cx.global_mut::<Self>().peek = on;
            cx.refresh_windows();
        }
    }
}

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(if cfg!(windows) { "ctrl-b" } else { "ctrl-cmd-s" }, ToggleSidebar, None)]);
    cx.on_action(|_: &ToggleSidebar, cx| {
        if cx.try_global::<Sidebar>().is_some_and(|this| cx.active_window() == Some(this.window)) {
            toggle(cx);
        }
    });
}

pub(super) fn install(model: &Entity<Model>, window: &Window, cx: &mut App) {
    cx.set_global(Sidebar { model: model.downgrade(), window: window.window_handle(), width: OPEN, peek: false, tight: false, entering: false });
}

fn toggle(cx: &mut App) {
    let Sidebar { model, peek, tight, .. } = cx.global::<Sidebar>();
    let (model, peek, tight) = (model.clone(), *peek, *tight);
    if tight {
        cx.global_mut::<Sidebar>().entering = !peek;
        return Sidebar::peek(!peek, cx);
    }
    let _ = model.update(cx, |m, cx| m.set_sidebar_collapsed(!m.settings.sidebar_collapsed, cx));
    Sidebar::peek(false, cx);
}

pub(super) fn follow(window: &mut Window, cx: &mut App) -> f32 {
    cx.global_mut::<Sidebar>().tight = cfg!(windows) && f32::from(window.viewport_size().width) < ROOMY;
    let docked = Sidebar::docked(cx);
    if docked {
        cx.global_mut::<Sidebar>().peek = false;
    }
    let peek = cx.global::<Sidebar>().peek;
    let width = spring("sidebar-width", if docked { OPEN } else { RAIL }, Spring::new(Duration::from_millis(280)), window, cx).clamp(RAIL, OPEN);
    let float = spring("sidebar-float", if peek { 1_f32 } else { 0. }, Spring::new(Duration::from_millis(240)), window, cx);
    cx.global_mut::<Sidebar>().width = width;
    if docked { 0. } else { float.clamp(0., 1.) }
}

pub(super) fn entered(cx: &mut App) -> bool {
    std::mem::take(&mut cx.global_mut::<Sidebar>().entering)
}

pub(super) fn covers(shown: f32) -> bool {
    shown > 0.99
}

pub(super) fn escape(event: &KeyDownEvent, _: &mut Window, cx: &mut App) {
    if event.keystroke.key == "escape" && cx.global::<Sidebar>().peek {
        Sidebar::peek(false, cx);
        cx.stop_propagation();
    }
}

pub(super) fn hover_fill(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.06) } else { gpui_kit::black().opacity(0.04) }
}

pub(super) fn press_fill(theme: &Theme) -> Hsla {
    if theme.is_dark() { gpui_kit::white().opacity(0.04) } else { gpui_kit::black().opacity(0.065) }
}

fn selection_fill(theme: &Theme) -> Hsla {
    match (cfg!(windows), theme.is_dark()) {
        (true, true) => gpui_kit::white().opacity(0.075),
        (true, false) => gpui_kit::black().opacity(0.05),
        (false, true) => gpui_kit::white().opacity(0.10),
        (false, false) => gpui_kit::black().opacity(0.075),
    }
}

fn between(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

#[derive(IntoElement)]
struct NavMark {
    id: &'static str,
    y: f32,
    color: Hsla,
}

impl RenderOnce for NavMark {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut follow = |edge: &'static str, ms: u64| spring((self.id, edge), self.y, Spring::new(Duration::from_millis(ms)), window, cx);
        let (lead, trail) = (follow("lead", 190), follow("trail", 250));
        div().absolute().left(px(INSET)).top(px(lead.min(trail))).w(px(3.)).h(px((lead - trail).abs() + MARK_HEIGHT)).rounded(px(2.)).bg(self.color)
    }
}

pub(super) fn fold_button(theme: &Theme, solid: bool, cx: &App) -> impl IntoElement + use<> {
    let (hover, press) = (hover_fill(theme), press_fill(theme));
    let fill = ((Sidebar::width(cx) - RAIL) / (OPEN - RAIL)).clamp(0., 1.);
    let (left, top, width, height) = if cfg!(windows) { (4., 2., 40., TITLE_BAR_HEIGHT - 4.) } else { (if solid { 12. } else { 84. }, 11., 32., 28.) };
    let Sidebar { peek, tight, .. } = cx.global::<Sidebar>();
    let name = if Sidebar::docked(cx) || *peek && *tight { "收起侧栏" } else { "展开侧栏" };
    let layer = |icon: AppIcon| div().absolute().inset_0().flex().items_center().justify_center().child(Icon::new(icon).size(px(ICON)));
    div()
        .id("sidebar-fold")
        .test_support()
        .role(Role::Button)
        .aria_label(name)
        .occlude()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(height))
        .rounded(px(RADIUS))
        .pressable(theme)
        .cursor_pointer()
        .text_color(nav_colors(theme).1)
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(press))
        .tooltip(widgets::tooltip(format!("显示或隐藏侧栏  {}", if cfg!(windows) { "Ctrl+B" } else { "⌃⌘S" })))
        .on_hover(|on, _, cx| if *on && !cfg!(windows) && !Sidebar::docked(cx) { Sidebar::peek(true, cx) })
        .on_click(|_, _, cx| toggle(cx))
        .child(layer(AppIcon::Sidebar))
        .child(layer(AppIcon::SidebarPane).opacity(0.55 * fill))
}

pub(super) fn leave(event: &MouseMoveEvent, _: &mut Window, cx: &mut App) {
    if f32::from(event.position.x) > OPEN + LEAVE {
        Sidebar::peek(false, cx);
    }
}

fn tailscale_notice(m: &Model, tag: &str, theme: &Theme) -> Option<AnyElement> {
    let (text, color) = if m.tailscale.send_failed(tag) {
        ("!".to_owned(), widgets::bad_badge())
    } else {
        let unread = m.tailscale.endpoint(tag)?.unread_files;
        if unread == 0 {
            return None;
        }
        (unread.to_string(), theme.primary)
    };
    Some(
        div()
            .flex_shrink_0()
            .h(px(16.))
            .min_w(px(16.))
            .px(px(5.))
            .rounded_full()
            .bg(color)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.5))
            .font_weight(FontWeight::SEMIBOLD)
            .font_features(widgets::tabular())
            .text_color(gpui_kit::white())
            .child(text)
            .into_any_element(),
    )
}

pub(super) fn nav_colors(theme: &Theme) -> (Hsla, Hsla) {
    (if cfg!(windows) { theme.foreground } else { widgets::secondary_ink(theme) }, widgets::icon_ink(theme))
}

fn core_badge(connection: &Connection, theme: &Theme) -> (&'static str, Hsla, Option<Page>) {
    let (text, health) = app_state::helper::status_line(connection);
    let color = match health {
        Health::Running => widgets::running_color(),
        Health::Failed => theme.danger,
        Health::Idle if theme.is_dark() => theme.muted_foreground.opacity(0.5),
        Health::Idle => gpui_kit::rgb(0xb0b2b8).into(),
    };
    let link = matches!(connection, Connection::EndpointMissing | Connection::Unreachable(_) | Connection::Mismatch).then_some(Page::System);
    (text, color, link)
}

fn nav_sections(m: &Model) -> Vec<(&'static str, Vec<Entry>)> {
    NAV.iter()
        .map(|&(section, pages)| {
            let mut entries: Vec<Entry> = pages.iter().map(|&page| Entry { page, endpoint: None }).collect();
            if pages.contains(&Page::Proxies) {
                entries.extend(m.tailscale.endpoints.iter().map(|e| Entry { page: Page::Tailscale, endpoint: Some(e.tag.clone().into()) }));
            }
            (section, entries)
        })
        .collect()
}

impl MainView {
    pub(super) fn focus_nav(&self, window: &mut Window, cx: &mut Context<Self>) {
        let all: Vec<Entry> = nav_sections(self.model.read(cx)).into_iter().flat_map(|(_, entries)| entries).collect();
        let current = self.current_entry(cx);
        let at = all.iter().position(|entry| *entry == current).unwrap_or(0);
        window.focus(&self.nav_focus.handles(all.len(), at, cx)[at], cx);
    }

    pub(super) fn docked_sidebar(&self, m: &Model, theme: &Theme, height: Pixels, solid: bool, covered: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let width = Sidebar::width(cx);
        let peeks = !cfg!(windows) && !Sidebar::docked(cx);
        div()
            .relative()
            .flex_shrink_0()
            .h_full()
            .w(px(width))
            .when(width > 0.5 && !covered, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(width))
                        .overflow_hidden()
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .map(|el| if cfg!(windows) { el.left_0().w(px(width)) } else { el.right_0().w(px(OPEN)) })
                                .when(!cfg!(windows), |el| el.bg(if solid { widgets::sidebar_background(theme) } else { widgets::sidebar_tint(theme) }))
                                .child(self.nav_pane("dock", if cfg!(windows) { width } else { OPEN }, TOP, true, m, theme, height, cx)),
                        ),
                )
            })
            .when(peeks, |el| el.child(div().id("sidebar-edge").absolute().left_0().top(px(CONTENT_TOP_PADDING)).bottom_0().w(px(8.)).on_hover(|on, _, cx| if *on { Sidebar::peek(true, cx) })))
    }

    pub(super) fn floating_sidebar(&self, m: &Model, theme: &Theme, height: Pixels, shown: f32, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        if shown < 0.01 {
            return None;
        }
        let dark = theme.is_dark();
        let (rest, top, bottom) = if cfg!(windows) { (0., TITLE_BAR_HEIGHT, 0.) } else { (8., 46., 8.) };
        let ground: Hsla = match (cfg!(windows), dark) {
            (true, false) => gpui_kit::rgb(0xf3f4f5).into(),
            (true, true) => gpui_kit::rgb(0x202124).into(),
            (false, false) => gpui_kit::rgb(0xf6f6f8).into(),
            (false, true) => gpui_kit::rgb(0x26272a).into(),
        };
        let black = gpui_kit::black();
        let shadow = vec![
            BoxShadow::new(px(0.), px(0.), black.opacity(if dark { 0.5 } else { 0.10 })).spread_radius(px(0.5)),
            BoxShadow::new(px(0.), px(8.), black.opacity(if dark { 0.45 } else { 0.16 })).blur_radius(px(28.)),
        ];
        Some(
            div()
                .absolute()
                .inset_0()
                .when(cfg!(windows), |el| el.child(div().id("sidebar-away").absolute().top(px(TITLE_BAR_HEIGHT)).left_0().right_0().bottom_0().occlude().on_click(|_, _, cx| Sidebar::peek(false, cx))))
                .child(
                    div()
                        .id("sidebar-floating")
                        .test_support()
                        .occlude()
                        .absolute()
                        .left(px(between(-(OPEN + 24.), rest, shown)))
                        .top(px(top))
                        .bottom(px(bottom))
                        .w(px(OPEN))
                        .map(|el| if cfg!(windows) { el.rounded_r(px(8.)) } else { el.rounded(px(14.)) })
                        .overflow_hidden()
                        .bg(ground)
                        .shadow(shadow)
                        .child(self.nav_pane("float", OPEN, FLOAT_TOP, covers(shown), m, theme, height, cx)),
                ),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn nav_pane(&self, id: &'static str, width: f32, top: f32, keys: bool, m: &Model, theme: &Theme, height: Pixels, cx: &Context<Self>) -> impl IntoElement + use<> {
        let fold = if cfg!(windows) { ((OPEN - width) / (OPEN - RAIL)).clamp(0., 1.) } else { 0. };
        let words = ((1. - fold - 0.4) / 0.6).clamp(0., 1.);
        let row_width = width - 2. * INSET;
        let short = height < px(if cfg!(windows) { 720. } else { 640. });
        let (row, row_gap) = if short { (ROW - 3., ROW_GAP / 2.) } else { (ROW, ROW_GAP) };
        let several = m.tailscale.endpoints.len() > 1;
        let sections = nav_sections(m);
        let current = self.current_entry(cx);
        let all: Rc<[Entry]> = sections.iter().flat_map(|(_, entries)| entries.iter().cloned()).collect();
        let focus = self.nav_focus.handles(all.len(), all.iter().position(|e| *e == current).unwrap_or(0), cx);
        let (ink, icon_ink) = nav_colors(theme);
        let (hover, press, selected, accent, ring) = (hover_fill(theme), press_fill(theme), selection_fill(theme), widgets::accent_ink(theme), theme.ring);
        let muted = theme.muted_foreground;

        let caption = |place: usize| between(CAPTION, if place == 0 { 0. } else { SEPARATOR }, fold) - if place == 0 && !cfg!(windows) { 13. } else { 0. };
        let mut tops: Vec<f32> = Vec::new();
        let mut y = 0.;
        for (place, (_, entries)) in sections.iter().enumerate() {
            y += caption(place);
            tops.extend((0..entries.len()).map(|i| y + i as f32 * (row + row_gap)));
            y += entries.len() as f32 * (row + row_gap);
        }
        let tops: Rc<[f32]> = tops.into();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mark = all.iter().position(|entry| *entry == current).map(|i| tops[i] + (row - MARK_HEIGHT) / 2.);
        for (place, (section, entries)) in sections.into_iter().enumerate() {
            rows.push(
                div()
                    .relative()
                    .flex_shrink_0()
                    .w(px(row_width))
                    .h(px(caption(place)))
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .left(px(if cfg!(windows) { 12. } else { 10. }))
                            .bottom(px(4.))
                            .whitespace_nowrap()
                            .text_size(px(if cfg!(windows) { 12. } else { 11. }))
                            .line_height(px(15.))
                            .font_weight(if cfg!(windows) { FontWeight::NORMAL } else { FontWeight::SEMIBOLD })
                            .text_color(muted.opacity(if cfg!(windows) { 1. } else { 0.85 }))
                            .opacity(words)
                            .child(section),
                    )
                    .when(place > 0 && fold > 0., |el| el.child(div().absolute().left(px(8.)).right(px(8.)).bottom(px(SEPARATOR / 2.)).h(px(1.)).bg(widgets::divider(theme)).opacity(fold)))
                    .into_any_element(),
            );
            for entry in entries {
                let page = entry.page;
                let active = entry == current;
                let index = all.iter().position(|e| *e == entry).unwrap_or(0);
                let (all, handles, tops, scroll) = (all.clone(), focus.clone(), tops.clone(), self.nav_scroll.clone());
                let (key, label): (SharedString, SharedString) = match &entry.endpoint {
                    Some(tag) => (format!("tailscale-{tag}").into(), if several { tag.clone() } else { page.title().into() }),
                    None => (page.title().into(), page.title().into()),
                };
                let named = entry.endpoint.is_some() && several;
                let notice = match &entry.endpoint {
                    Some(tag) => tailscale_notice(m, tag, theme),
                    None if page == Page::About && m.update_notice().is_some() => Some(widgets::dot(theme.primary).size(px(6.)).into_any_element()),
                    None => None,
                };
                rows.push(
                    h_flex()
                        .id(key)
                        .test_support()
                        .when(keys, |el| el.track_focus(&focus[index]))
                        .focus_visible(move |s| s.shadow(widgets::focus_ring(ring)))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            let Some(next) = widgets::tab_key(&event.keystroke.key, index, all.len(), true) else { return };
                            this.show_entry(&all[next], window, cx);
                            window.focus(&handles[next], cx);
                            let y = keep_in_view(scroll.offset().y.into(), scroll.bounds().size.height.into(), tops[next], tops[next] + row);
                            scroll.set_offset(point(px(0.), px(y)));
                            cx.stop_propagation();
                        }))
                        .role(Role::Tab)
                        .aria_label(label.clone())
                        .aria_selected(active)
                        .when(fold > 0.99 || named, |el| el.tooltip(widgets::tooltip(label.clone())))
                        .relative()
                        .overflow_hidden()
                        .flex_shrink_0()
                        .w(px(row_width))
                        .h(px(row))
                        .mb(px(row_gap))
                        .rounded(px(RADIUS))
                        .text_size(px(TEXT))
                        .cursor_pointer()
                        .when(active, |el| el.bg(selected))
                        .when(!active, |el| el.hover(|s| s.bg(hover)))
                        .active(|s| s.bg(press))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if cfg!(windows) {
                                Sidebar::peek(false, cx);
                            }
                            this.show_entry(&entry, window, cx)
                        }))
                        .child(h_flex().flex_shrink_0().w(px(ICON_BOX)).justify_center().text_color(if active { accent } else { icon_ink }).child(page.icon(active).size(px(ICON))))
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(OPEN - 2. * INSET - ICON_BOX - if named && notice.is_some() { 48. } else { 28. }))
                                .whitespace_nowrap()
                                .opacity(words)
                                .when(active && !cfg!(windows), |el| el.font_weight(FontWeight::SEMIBOLD))
                                .text_color(if active { theme.foreground } else { ink })
                                .child(widgets::middle_text(label)),
                        )
                        .children(notice.map(|notice| {
                            div().absolute().map(|el| if fold > 0.5 { el.top(px(2.)).right(px(2.)) } else { el.top_0().bottom_0().right(px(8.)).flex().items_center() }).child(notice)
                        }))
                        .into_any_element(),
                );
            }
        }

        let (state, color, link) = core_badge(&m.connection, theme);
        let uptime = m
            .runtime
            .started_at
            .filter(|_| m.core_state() == Some(CoreState::Running))
            .map(|at| app_state::format::uptime(app_state::format::now_ms() - at).into_any_element());
        let starting = m.launch_stage().filter(|s| matches!(s.phase, Phase::Checking | Phase::Starting)).map(|stage| {
            div()
                .with_animation(("launch-clock", stage.id as usize), Animation::new(Duration::from_secs(1)).repeat().with_max_fps(4.), move |el, _| {
                    el.child(app_state::format::uptime(stage.began.elapsed().as_millis() as i64))
                })
                .into_any_element()
        });
        let status = h_flex()
            .id("core-status")
            .role(Role::Status)
            .aria_label(state)
            .absolute()
            .left(px(INSET))
            .top(px(between(4., FOOT, fold)))
            .w(px(between(row_width - 36., row_width, fold)))
            .h(px(32.))
            .overflow_hidden()
            .rounded(px(RADIUS))
            .text_size(px(12.))
            .text_color(ink)
            .when(fold > 0.99, |el| el.tooltip(widgets::tooltip(state)))
            .child(h_flex().flex_shrink_0().w(px(ICON_BOX)).justify_center().child(widgets::dot(color).size(px(8.))))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .whitespace_nowrap()
                    .opacity(words)
                    .child(state)
                    .children(uptime.or(starting).map(|t| div().font_features(widgets::tabular()).text_color(muted).child(t))),
            )
            .when_some(link, |el, page| {
                el.pressable(theme).cursor_pointer().hover(move |s| s.bg(hover)).active(move |s| s.bg(press)).on_click(cx.listener(move |this, _, window, cx| this.show_page(page, window, cx)))
            });
        let bell = div()
            .absolute()
            .top(px(4.))
            .left(px(between(width - INSET - 32., INSET + (ICON_BOX - 32.) / 2., fold)))
            .child(events::bell(&self.model, m.events.list(), m.unread_events()));

        v_flex()
            .id(id)
            .role(Role::Navigation)
            .aria_label("导航")
            .size_full()
            .pt(px(top))
            .text_color(theme.sidebar_foreground)
            .child(
                div().id("sidebar-nav").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.nav_scroll).child(
                    v_flex()
                        .relative()
                        .pl(px(INSET))
                        .children(rows)
                        .when(cfg!(windows), |el| el.children(mark.map(|y| NavMark { id, y, color: accent }))),
                ),
            )
            .child(div().relative().flex_shrink_0().h(px(between(FOOT, 2. * FOOT, fold) + 4.)).child(status).child(bell))
    }
}
