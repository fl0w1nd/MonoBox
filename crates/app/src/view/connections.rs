//! The connections tab: the core's connection table, filtered and searchable, with a detail pane
//! for the selected connection.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use app_state::core::connections::{self as table, Connection, SortBy};
use app_state::format;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, HighlightStyle, StyledText, AppContext, Context, Div, ElementId, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Role, ScrollStrategy, SharedString, SpringAnimation,
    StatefulInteractiveElement, Styled, Task, UniformListScrollHandle, Window, canvas, div, point, px, uniform_list,
};

use super::picker::{Picker, PickerItem};
use super::widgets::{self, AnyIcon};
use crate::model::Model;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Active,
    Closed,
    All,
}

const FILTERS: [(Filter, &str); 3] = [(Filter::Active, "活跃"), (Filter::Closed, "已关闭"), (Filter::All, "全部")];

/// Orders, their names and what each puts first.
const SORTS: [(SortBy, &str, &str); 3] = [
    (SortBy::Date, "时间", "时间降序"),
    (SortBy::Rate, "速率", "实时速率降序"),
    (SortBy::Total, "总流量", "累计流量降序"),
];

const ROW_HEIGHT: f32 = 32.;

/// Column titles and widths. The host takes the rest; the outbound narrows first when room runs out.
const COLUMNS: [(&str, f32); 6] =
    [("主机", 0.), ("出站", 184.), ("协议", 68.), ("上传", 64.), ("下载", 64.), ("时长", 60.)];
const PROTOCOL: usize = 2;
const HOST_MIN_WIDTH: f32 = 160.;
const OUTBOUND_MIN_WIDTH: f32 = 120.;

/// Room for the status dot and the close button at the row's ends.
const DOT_WIDTH: f32 = 12.;
const CLOSE_WIDTH: f32 = 20.;
/// A row's side padding and the gap between its cells.
const ROW_PADDING: f32 = 12.;
const ROW_GAP: f32 = 12.;

/// The card's narrowest width that keeps the protocol column with host and outbound at their minimum.
fn fits_protocol(card_width: f32) -> bool {
    let fixed: f32 = COLUMNS[PROTOCOL..].iter().map(|(_, width)| width).sum();
    // The dot, six columns and the close button.
    let gaps = 7. * ROW_GAP;
    card_width >= 2. * ROW_PADDING + DOT_WIDTH + HOST_MIN_WIDTH + OUTBOUND_MIN_WIDTH + fixed + CLOSE_WIDTH + gaps
}

/// Sizes a header or row cell to its column.
fn column(cell: Div, index: usize) -> Div {
    match index {
        0 => cell.flex_1().min_w(px(HOST_MIN_WIDTH)),
        1 => cell.flex_basis(px(COLUMNS[1].1)).flex_shrink(1.).min_w(px(OUTBOUND_MIN_WIDTH)),
        _ => cell.w(px(COLUMNS[index].1)).flex_shrink_0(),
    }
}

/// The detail pane grows to its content up to this height, then scrolls.
const DETAILS_MAX_HEIGHT: f32 = 360.;

/// Rows newer than this fade in.
const FRESH_MS: i64 = 1500;

pub struct ConnectionsView {
    model: Entity<Model>,
    filter: Filter,
    sort: SortBy,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    selected: Option<String>,
    /// The connection the detail pane last showed, kept so it can fold away with its content
    /// after the selection is cleared or the connection is pruned.
    shown: Option<Connection>,
    /// The filtered rows and what they were built from: (table version, filter, order, query).
    rows: Rc<Vec<Connection>>,
    rows_key: Option<(u64, Filter, SortBy, SharedString)>,
    /// The detail content's natural height, measured as it is laid out; the pane springs to it.
    details_height: Rc<Cell<f32>>,
    /// The card is wide enough for the protocol column.
    show_protocol: bool,
    /// Drops [`Self::shown`] once the pane has folded away.
    fold: Option<Task<()>>,
    /// Redraws on every whole second of the clock, so running durations step together.
    _tick: Task<()>,
}

impl ConnectionsView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索域名、地址、出站、规则、进程").clean_on_escape());
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let tick = cx.spawn(async move |this, cx| {
            loop {
                // A few milliseconds past the boundary, so the new second has surely begun.
                let wait = 1000 - format::now_ms().rem_euclid(1000) + 5;
                cx.background_executor().timer(Duration::from_millis(wait as u64)).await;
                let alive = this.update(cx, |this, cx| {
                    if this.rows.iter().any(Connection::is_active) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Self {
            model,
            filter: Filter::Active,
            sort: SortBy::Date,
            search,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            selected: None,
            shown: None,
            rows: Rc::default(),
            rows_key: None,
            details_height: Rc::default(),
            show_protocol: true,
            fold: None,
            _tick: tick,
        }
    }

    /// Rebuilds the rows when the table, the filter or the query changed.
    fn refresh_rows(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        let table = self.model.read(cx).connections.borrow();
        let key = (table.version, self.filter, self.sort, query.clone());
        if self.rows_key.as_ref() == Some(&key) {
            return;
        }
        let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut rows: Vec<Connection> = table
            .iter()
            .filter(|c| match self.filter {
                Filter::Active => c.is_active(),
                Filter::Closed => !c.is_active(),
                Filter::All => true,
            })
            .filter(|c| terms.iter().all(|t| matches(c, t)))
            .cloned()
            .collect();
        drop(table);
        table::sort(&mut rows, self.sort);
        // Only newest first adds rows above the ones in view; the other orders move rows
        // anyway, and chasing one of them would scroll on its own.
        let same_view = self.rows_key.as_ref().is_some_and(|(_, filter, sort, q)| *filter == self.filter && *sort == self.sort && *q == query);
        if same_view && self.sort == SortBy::Date {
            self.keep_anchor(&rows);
        }
        self.rows = Rc::new(rows);
        self.rows_key = Some(key);
    }

    /// New connections go on top. Scrolled away from the top, shift the offset by the rows that
    /// came in above, so the rows in view stay put.
    fn keep_anchor(&self, rows: &[Connection]) {
        let state = self.scroll.0.borrow();
        let offset = state.base_handle.offset();
        if offset.y >= px(0.) {
            return;
        }
        let top = (-offset.y / px(ROW_HEIGHT)).floor() as usize;
        let Some(anchor) = self.rows.get(top) else { return };
        let Some(now) = rows.iter().position(|c| c.id == anchor.id) else { return };
        if now != top {
            let shift = (now as f32 - top as f32) * ROW_HEIGHT;
            state.base_handle.set_offset(point(offset.x, offset.y - px(shift)));
        }
    }

    /// The order, as a quiet capsule that opens the list of orders.
    fn sort_picker(&self, cx: &mut Context<Self>) -> Picker {
        let current = SORTS.iter().find(|(s, ..)| *s == self.sort).map_or("时间", |(_, name, _)| *name);
        let view = cx.entity().downgrade();
        Picker::new(
            "connection-sort",
            move |open, cx| sort_trigger(current, open, cx).into_any_element(),
            move |name, _, cx| {
                let Some(&(sort, ..)) = SORTS.iter().find(|(_, n, _)| *n == name.as_ref()) else { return };
                view.update(cx, |this, cx| {
                    this.sort = sort;
                    cx.notify();
                })
                .ok();
            },
        )
        .title("排序")
        .width(px(200.))
        .selected(Some(current))
        .items(SORTS.iter().map(|(_, name, detail)| PickerItem::new(*name).detail(*detail)))
    }

    fn select(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.fold = None;
        if id.is_none() {
            self.fold_later(cx);
        }
        self.selected = id;
        cx.notify();
    }

    /// After the folding spring settles, forget the folded pane's connection, so its controls
    /// leave the tree too.
    fn fold_later(&mut self, cx: &mut Context<Self>) {
        self.fold = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(600)).await;
            this.update(cx, |this, cx| {
                if this.selected.is_none() {
                    this.shown = None;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// ↑ ↓ move the selection, Esc folds the details.
    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let current = self.selected.as_ref().and_then(|id| self.rows.iter().position(|c| &c.id == id));
        let next = match (event.keystroke.key.as_str(), current) {
            ("escape", Some(_)) => {
                self.select(None, cx);
                cx.stop_propagation();
                return;
            }
            ("down", Some(ix)) => (ix + 1).min(self.rows.len().saturating_sub(1)),
            ("up", Some(ix)) => ix.saturating_sub(1),
            ("down" | "up", None) if !self.rows.is_empty() => 0,
            _ => return,
        };
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        self.select(Some(self.rows[next].id.clone()), cx);
        cx.stop_propagation();
    }

    fn row(&self, ix: usize, c: &Connection, now: i64, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected.as_deref() == Some(c.id.as_str());
        let active = c.is_active();
        let muted = theme.muted_foreground;
        let id = c.id.clone();
        let close = active.then(|| {
            let (model, id) = (self.model.clone(), c.id.clone());
            widgets::quiet_button("close", cx)
                .accessibility_label("断开")
                .xsmall()
                .icon(IconName::Close)
                .tooltip("断开")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    model.update(cx, |m, cx| m.close_connection(&id, cx));
                })
        });
        let status = match (active, c.is_transferring()) {
            (true, true) => widgets::halo_dot(theme.success),
            (true, false) => widgets::dot(theme.success),
            (false, _) => widgets::dot(theme.border),
        };
        // The host keeps its width; the process takes what is left.
        let process = c.process_name().map(|p| div().flex_1().min_w_0().pl_2().truncate().text_xs().text_color(muted).child(p.to_owned()));
        let fresh = active && now - c.created_at < FRESH_MS;
        let selection = theme.primary.opacity(if theme.is_dark() { 0.22 } else { 0.1 });

        h_flex()
            .id(ElementId::Name(c.id.clone().into()))
            .role(Role::ListItem)
            .aria_label(SharedString::from(c.host().to_owned()))
            .aria_selected(selected)
            .relative()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(ROW_PADDING))
            .gap(px(ROW_GAP))
            .text_sm()
            .cursor_pointer()
            .when(ix % 2 == 1, |el| el.bg(theme.secondary.opacity(0.4)))
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .when(!active, |el| el.text_color(muted))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                let again = this.selected.as_ref() == Some(&id);
                this.select((!again).then(|| id.clone()), cx);
            }))
            // The selection tint, eased in and out like the sidebar's.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(selection)
                    .with_spring("selection", SpringAnimation::new(widgets::ui_spring()).to(if selected { 1.0_f32 } else { 0. }), |el, v| {
                        el.opacity(v.clamp(0., 1.))
                    }),
            )
            .child(h_flex().w(px(DOT_WIDTH)).flex_shrink_0().justify_center().child(status))
            .child(
                column(h_flex(), 0)
                    .overflow_hidden()
                    .child(host_label(c, theme).flex_shrink_0().max_w_full())
                    .children(process),
            )
            .child(column(div(), 1).truncate().child(route(c)))
            .when(self.show_protocol, |el| el.child(column(div(), PROTOCOL).truncate().text_xs().child(protocol(c))))
            .child(number(3).child(format::bytes(c.up_total)))
            .child(number(4).child(format::bytes(c.down_total)))
            .child(number(5).child(age(c, now)))
            .child(div().w(px(CLOSE_WIDTH)).flex_shrink_0().children(close))
            .with_animation(
                "enter",
                Animation::new(Duration::from_millis(220)).with_easing(|t: f32| 1. - (1. - t).powi(3)),
                move |el, t| if fresh { el.opacity(t) } else { el },
            )
            .into_any_element()
    }

    fn details(&self, c: &Connection, now: i64, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let muted = theme.muted_foreground;
        let active = c.is_active();
        let model = self.model.clone();
        let id = c.id.clone();

        let subtitle = [c.process_name().unwrap_or_default(), c.inbound.as_str(), c.source.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let header = h_flex()
            .gap_3()
            .child(widgets::avatar(c.process_name().unwrap_or(c.host_name()), 32.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(host_label(c, theme).text_base())
                    .child(div().text_xs().text_color(muted).truncate().child(subtitle)),
            )
            .child(if active { widgets::tag("活跃", theme.success) } else { widgets::tag("已关闭", muted) })
            .when(active, |el| {
                el.child(widgets::danger_button("details-close-connection").label("断开").on_click(move |_, _, cx| {
                    model.update(cx, |m, cx| m.close_connection(&id, cx));
                }))
            })
            .child(
                widgets::quiet_button("details-hide", cx)
                    .accessibility_label("收起")
                    .icon(IconName::ChevronDown)
                    .tooltip("收起")
                    .on_click(cx.listener(|this, _, _, cx| this.select(None, cx))),
            );

        let span = match c.closed_at {
            Some(closed) => format!("{} – {}", format::clock(c.created_at), format::clock(closed)),
            None => format!("{} 起", format::clock(c.created_at)),
        };
        let tiles = h_flex()
            .gap_2()
            .child(tile("上传", theme).child(widgets::metric(&format::bytes(c.up_total), 16., widgets::up_color(), theme)))
            .child(tile("下载", theme).child(widgets::metric(&format::bytes(c.down_total), 16., widgets::down_color(), theme)))
            .when(active, |el| {
                el.child(
                    tile("速率", theme).child(
                        h_flex()
                            .gap_3()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .font_features(widgets::tabular())
                            .child(div().text_color(widgets::up_color()).child(format!("↑ {}", format::rate(c.up))))
                            .child(div().text_color(widgets::down_color()).child(format!("↓ {}", format::rate(c.down)))),
                    ),
                )
            })
            .child(
                tile("时长", theme).child(
                    h_flex()
                        .items_baseline()
                        .gap_2()
                        .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).font_features(widgets::tabular()).child(age(c, now)))
                        .child(div().text_xs().text_color(muted).font_features(widgets::tabular()).child(span)),
                ),
            );

        let routing = section("路由", [
            ("规则", if c.rule.is_empty() { "Final".into() } else { c.rule.clone() }),
            ("出站", labelled(&c.outbound, &c.outbound_type)),
            ("链路", if c.chain.len() > 1 { c.chain.join(" → ") } else { String::new() }),
            ("来自", c.from_outbound.clone()),
        ], theme);
        let target = section("目标", [
            ("域名", c.domain.clone()),
            ("地址", c.destination.clone()),
            ("协议", protocol_long(c)),
        ], theme);
        let process = c.process.as_ref();
        let source = section("来源", [
            ("入站", labelled(&c.inbound, &c.inbound_type)),
            ("地址", c.source.clone()),
            ("用户", c.user.clone()),
            ("进程", process.map(|p| {
                let name = p.name().unwrap_or_default();
                if p.pid > 0 { format!("{name} · PID {}", p.pid) } else { name.to_owned() }
            }).unwrap_or_default()),
            ("账户", process.filter(|p| !p.user_name.is_empty()).map(|p| format!("{}（{}）", p.user_name, p.uid)).unwrap_or_default()),
        ], theme);
        // Paths are long: a line of their own across the pane rather than a narrow column.
        let wide = [
            ("路径", process.map(|p| p.path.clone()).unwrap_or_default()),
            ("包名", process.map(|p| p.packages.join(", ")).unwrap_or_default()),
        ]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| field(k, v, theme))
        .collect::<Vec<_>>();
        let measured = self.details_height.clone();

        v_flex()
            .id("connection-details-content")
            .relative()
            .w_full()
            .px_4()
            .py_3()
            .gap_3()
            .child(header)
            .child(tiles)
            .child(h_flex().items_start().gap_4().child(routing).child(target).child(source))
            .when(!wide.is_empty(), |el| el.child(v_flex().gap_1().children(wide)))
            .child(
                canvas(
                    move |bounds, window, _| {
                        let height = f32::from(bounds.size.height);
                        if (measured.get() - height).abs() > 0.5 {
                            measured.set(height);
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .with_animation(
                ElementId::Name(format!("details-{}", c.id).into()),
                Animation::new(Duration::from_millis(180)).with_easing(|t: f32| 1. - (1. - t).powi(3)),
                |el, t| el.opacity(t).top(px(4. * (1. - t))),
            )
            .into_any_element()
    }
}

/// The host in medium weight with its port quieter: `imap.gmail.com:993`. One text run, so it
/// truncates as a whole.
fn host_label(c: &Connection, theme: &Theme) -> Div {
    let host = c.host_name();
    let text = match c.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    let host_style = HighlightStyle { font_weight: Some(FontWeight::MEDIUM), ..Default::default() };
    let port_style = HighlightStyle { color: Some(theme.muted_foreground), ..Default::default() };
    let styled = StyledText::new(text.clone()).with_highlights([(0..host.len(), host_style), (host.len()..text.len(), port_style)]);
    div().min_w_0().truncate().child(styled)
}

/// The sort picker's face: a tactile white pill matching the toolbar search field.
fn sort_trigger(name: &'static str, open: bool, cx: &gpui_kit::App) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .id("sort-trigger")
        .role(Role::ComboBox)
        .aria_label("排序")
        .flex_shrink_0()
        .h(px(28.))
        .pl_2p5()
        .pr_2()
        .gap_1p5()
        .rounded_full()
        .border_1()
        .border_color(if open { theme.primary.opacity(0.6) } else { theme.border.opacity(0.7) })
        .bg(theme.background)
        .shadow_xs()
        .text_size(px(12.))
        .cursor_pointer()
        .hover(|s| s.border_color(theme.border))
        .child(div().text_color(theme.muted_foreground).child(Icon::new(AnyIcon::ArrowDownWideNarrow).size(px(13.))))
        .child(name)
        .child(div().text_color(theme.muted_foreground).child(Icon::new(IconName::ChevronDown).size(px(12.))))
}

/// A right-aligned figure column.
fn number(index: usize) -> Div {
    column(div(), index).text_right().text_xs().font_features(widgets::tabular())
}

/// How long it has been open: whole seconds while it runs, the real span once closed.
fn age(c: &Connection, now: i64) -> String {
    match c.closed_at {
        Some(closed) => format::duration(closed - c.created_at),
        None => format::elapsed(format::elapsed_seconds(c.created_at, now)),
    }
}

/// `TCP/TLS`, or just `TCP` when nothing was sniffed.
fn protocol(c: &Connection) -> String {
    let mut s = c.network.to_uppercase();
    if !c.protocol.is_empty() {
        s.push('/');
        s.push_str(&c.protocol.to_uppercase());
    }
    s
}

/// `TCP · TLS · IPv4`.
fn protocol_long(c: &Connection) -> String {
    let ip = (c.ip_version > 0).then(|| format!("IPv{}", c.ip_version));
    [Some(c.network.to_uppercase()), Some(c.protocol.to_uppercase()), ip]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A tag with its type: `香港 01 · VLESS`.
fn labelled(tag: &str, kind: &str) -> String {
    match (tag.is_empty(), kind.is_empty()) {
        (true, _) => String::new(),
        (false, true) => tag.to_owned(),
        (false, false) => format!("{tag} · {}", format::outbound_kind(kind)),
    }
}

/// The outbound chain (`节点选择 → 自动 → 香港 01`), or the outbound alone.
fn route(c: &Connection) -> String {
    if c.chain.is_empty() { c.outbound.clone() } else { c.chain.join(" → ") }
}

/// Any field contains `term` (lowercase).
fn matches(c: &Connection, term: &str) -> bool {
    let has = |f: &str| f.to_lowercase().contains(term);
    let fields = [
        &c.domain, &c.destination, &c.source, &c.inbound, &c.inbound_type, &c.outbound, &c.outbound_type, &c.rule, &c.network,
        &c.protocol, &c.user, &c.from_outbound,
    ];
    fields.iter().any(|f| has(f))
        || c.chain.iter().any(|f| has(f))
        || c.process.as_ref().is_some_and(|p| has(&p.path) || p.packages.iter().any(|n| has(n)) || p.pid.to_string() == term)
}

/// A figure block of the detail pane: a small quiet label over its value.
fn tile(label: &'static str, theme: &Theme) -> Div {
    v_flex()
        .min_w(px(112.))
        .px_3()
        .py_2()
        .gap_0p5()
        .rounded_lg()
        .bg(widgets::node_background(theme))
        .child(div().text_xs().text_color(theme.muted_foreground).child(label))
}

/// A titled column of label / value lines; empty values are left out.
fn section<const N: usize>(title: &'static str, fields: [(&'static str, String); N], theme: &Theme) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(div().pb_0p5().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(title))
        .children(fields.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| field(k, v, theme)))
}

/// A quiet label and its value, wrapping under itself.
fn field(label: &'static str, value: String, theme: &Theme) -> Div {
    h_flex()
        .items_start()
        .gap_2()
        .text_xs()
        .child(div().w(px(26.)).flex_shrink_0().text_color(theme.muted_foreground).child(label))
        .child(div().flex_1().min_w_0().whitespace_normal().child(value))
}

impl Render for ConnectionsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_rows(cx);
        // The card's border takes a pixel each side.
        self.show_protocol = fits_protocol(f32::from(super::content_width(window)) - 2.);
        let now = format::now_ms();
        let m = self.model.read(cx);
        let running = m.runtime.traffic.is_some();
        let rate = m.runtime.traffic.map(|t| (t.up, t.down));
        let (total, active) = {
            let table = m.connections.borrow();
            (table.len(), table.active())
        };
        let current = self.selected.as_ref().and_then(|id| m.connections.borrow().get(id).cloned());
        if current.is_some() {
            self.shown = current.clone();
        } else if self.selected.take().is_some() {
            // Pruned, or the table was cleared when the core stopped.
            self.fold_later(cx);
        }
        let open = current.is_some();
        let theme = cx.theme().clone();

        let model = self.model.clone();
        let toolbar = h_flex()
            .gap_2()
            .child(widgets::Segmented::new(
                "connection-filter",
                FILTERS.map(|(_, label)| label),
                FILTERS.iter().position(|(f, _)| *f == self.filter).unwrap_or(0),
                cx.listener(|this, index: &usize, _, cx| {
                    this.filter = FILTERS[*index].0;
                    cx.notify();
                }),
            ))
            .child(self.sort_picker(cx))
            .child(div().flex_1().min_w_0().child(widgets::toolbar_search(&self.search, cx).aria_label("搜索")))
            .child(
                widgets::danger_button("close-all")
                    .rounded_full()
                    .px_3()
                    .label("全部断开")
                    .disabled(!running || active == 0)
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.close_all_connections(cx))),
            );

        let searching = !self.search.read(cx).value().trim().is_empty();
        let mut counts = format!("活跃 {active} · 已关闭 {}", total - active);
        if searching {
            counts.push_str(&format!(" · 显示 {}", self.rows.len()));
        }
        let footer = h_flex()
            .px_3()
            .py_1p5()
            .gap_3()
            .flex_shrink_0()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .font_features(widgets::tabular())
            .child(div().flex_1().child(counts))
            .children(rate.map(|(up, down)| {
                h_flex()
                    .gap_3()
                    .child(div().text_color(widgets::up_color()).child(format!("↑ {}", format::rate(up))))
                    .child(div().text_color(widgets::down_color()).child(format!("↓ {}", format::rate(down))))
            }));

        let list = if self.rows.is_empty() {
            let text = if !running {
                "核心未运行"
            } else if total == 0 {
                "暂无连接"
            } else {
                "没有符合条件的连接。"
            };
            div().flex_1().p_3().text_sm().text_color(theme.muted_foreground).child(text).into_any_element()
        } else {
            let list = uniform_list(
                "connections",
                self.rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let rows = this.rows.clone();
                    let theme = cx.theme().clone();
                    range.filter_map(|ix| rows.get(ix).map(|c| this.row(ix, c, now, &theme, cx))).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full();
            div().id("connection-list").role(Role::List).aria_label("连接列表").flex_1().min_h_0().child(list).into_any_element()
        };

        let header = h_flex()
            .h(px(28.))
            .px(px(ROW_PADDING))
            .gap(px(ROW_GAP))
            .flex_shrink_0()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .border_b_1()
            .border_color(theme.border)
            .child(div().w(px(DOT_WIDTH)).flex_shrink_0())
            .children(COLUMNS.iter().enumerate().filter(|&(i, _)| i != PROTOCOL || self.show_protocol).map(|(i, (title, _))| {
                column(div(), i).when(i > PROTOCOL, |el| el.text_right()).child(*title)
            }))
            .child(div().w(px(CLOSE_WIDTH)).flex_shrink_0());

        // Unfolds from the table's foot; keeps the last connection while it folds away.
        let height = self.details_height.get().min(DETAILS_MAX_HEIGHT);
        let details = self.shown.clone().map(|c| {
            div()
                .id("connection-details")
                .overflow_y_scroll()
                .role(Role::Group)
                .aria_label("连接详情")
                .flex_shrink_0()
                .overflow_x_hidden()
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.35))
                .child(self.details(&c, now, &theme, cx))
                .with_spring(
                    "details-open",
                    SpringAnimation::new(widgets::ui_spring()).to(if open { height } else { 0. }).from(0.).with_epsilon(0.5),
                    // No overshoot past the content: a pane that bulges and snaps back reads as a glitch.
                    move |el, v| {
                        let v = v.clamp(0., height.max(0.));
                        el.h(px(v)).when(v <= 0.5, |el| el.invisible().border_t_0())
                    },
                )
        });

        v_flex()
            .size_full()
            .gap_3()
            .child(toolbar)
            .child(
                widgets::card(&theme)
                    .id("connections-card")
                    .role(Role::Group)
                    .aria_label("连接")
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key))
                    .p_0()
                    .gap_0()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(header)
                    .child(list)
                    .children(details)
                    .child(footer),
            )
    }
}
