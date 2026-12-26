use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use app_state::columns::{Columns, Table};
use app_state::core::SessionId;
use app_state::core::Connections;
use app_state::core::connections::{self as table, Connection, SortBy};
use app_state::format;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Theme, h_flex, v_flex};
use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, HighlightStyle, StyledText, AppContext, Context, Div, ElementId, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Role, ScrollStrategy, SharedString, SpringAnimation,
    StatefulInteractiveElement, Styled, Subscription, Task, UniformListScrollHandle, Window, div, point, px, uniform_list,
};

use super::look::LOOK;
use super::columns::{self, Layout, ResizesColumns};
use super::picker::{Picker, PickerItem};
use super::{motion, widgets};
use crate::assets::AppIcon;
use crate::model::Model;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Filter {
    #[default]
    Active,
    Closed,
    All,
}

const FILTERS: [(Filter, &str); 3] = [(Filter::Active, "活跃"), (Filter::Closed, "已关闭"), (Filter::All, "全部")];

const SORTS: [(SortBy, &str, &str); 3] = [
    (SortBy::Date, "时间", "时间降序"),
    (SortBy::Rate, "速率", "实时速率降序"),
    (SortBy::Total, "总流量", "累计流量降序"),
];

const ROW_HEIGHT: f32 = 32.;

const TITLES: [&str; 6] = ["主机", "出站", "协议", "上传", "下载", "时长"];
const PROTOCOL: usize = 2;

const DOT_WIDTH: f32 = 12.;
const CLOSE_WIDTH: f32 = 20.;
const ROW_PADDING: f32 = 12.;
const ROW_GAP: f32 = 12.;

const COLUMNS_START: f32 = ROW_PADDING + DOT_WIDTH + ROW_GAP;

fn layout(columns: &Columns, card_width: f32) -> Layout {
    let room = card_width - COLUMNS_START - ROW_GAP - CLOSE_WIDTH - ROW_PADDING;
    let protocol = room >= Table::Connections.least_width() + ROW_GAP * (TITLES.len() - 1) as f32;
    Layout::new(columns, Table::Connections, (0..TITLES.len()).filter(|&column| column != PROTOCOL || protocol), COLUMNS_START, ROW_GAP, room)
}

const DETAILS_MAX_HEIGHT: f32 = 360.;
const FRESH_MS: i64 = 1500;

pub(super) struct Carry {
    filter: Filter,
    sort: SortBy,
    search: Entity<InputState>,
}

pub struct ConnectionsView {
    model: Entity<Model>,
    session: Option<SessionId>,
    filter: Filter,
    sort: SortBy,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    selected: Option<String>,
    shown: Option<Connection>,
    rows: Rc<Vec<Connection>>,
    rows_key: Option<(u64, Filter, SortBy, SharedString)>,
    details_height: Rc<Cell<f32>>,
    following: Rc<Cell<bool>>,
    layout: Layout,
    dragged_columns: Option<Columns>,
    fold: Option<Task<()>>,
    _tick: Task<()>,
    _watch: Task<()>,
    _search_changes: Subscription,
}

impl ResizesColumns for ConnectionsView {
    fn model(&self) -> &Entity<Model> {
        &self.model
    }

    fn dragged_columns(&mut self) -> &mut Option<Columns> {
        &mut self.dragged_columns
    }
}

impl ConnectionsView {
    pub fn new(model: Entity<Model>, session: Option<SessionId>, carry: Option<Carry>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let Carry { filter, sort, search } = carry.unwrap_or_else(|| Carry {
            filter: Filter::default(),
            sort: SortBy::Date,
            search: cx.new(|cx| InputState::new(window, cx).placeholder("搜索域名、地址、出站、规则、进程").clean_on_escape()),
        });
        let search_changes = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut changes = model.read(cx).connections.clone();
        let watch = cx.spawn(async move |this, cx| {
            while changes.changed().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        let tick = cx.spawn(async move |this, cx| {
            loop {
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
        let layout = layout(&Columns::default(), super::content_width(window, cx).into());
        Self {
            model,
            session,
            filter,
            sort,
            search,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            selected: None,
            shown: None,
            rows: Rc::default(),
            rows_key: None,
            details_height: Rc::default(),
            following: Rc::default(),
            layout,
            dragged_columns: None,
            fold: None,
            _tick: tick,
            _watch: watch,
            _search_changes: search_changes,
        }
    }

    pub fn session(&self) -> Option<SessionId> {
        self.session
    }

    pub(super) fn carry(&self) -> Carry {
        Carry { filter: self.filter, sort: self.sort, search: self.search.clone() }
    }

    fn table<'a>(&self, m: &'a Model) -> Option<tokio::sync::watch::Ref<'a, Connections>> {
        Some(m.connections.borrow()).filter(|t| t.session == self.session)
    }

    fn reset_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter = Filter::default();
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn refresh_rows(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        let Some(table) = self.table(self.model.read(cx)) else {
            self.rows = Rc::default();
            self.rows_key = None;
            return;
        };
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
            .filter(|c| terms.iter().all(|t| c.matches(t)))
            .cloned()
            .collect();
        drop(table);
        table::sort(&mut rows, self.sort);
        let same_view = self.rows_key.as_ref().is_some_and(|(_, filter, sort, q)| *filter == self.filter && *sort == self.sort && *q == query);
        if same_view && self.sort == SortBy::Date {
            self.keep_anchor(&rows);
        }
        self.rows = Rc::new(rows);
        self.rows_key = Some(key);
    }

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

    fn sort_picker(&self, cx: &mut Context<Self>) -> Picker {
        let current = SORTS.iter().find(|(s, ..)| *s == self.sort).map_or("时间", |(_, name, _)| *name);
        let view = cx.entity().downgrade();
        Picker::new(
            "connection-sort",
            move |open, cx| widgets::menu_trigger("sort-trigger", "排序", AppIcon::Sort, current, open, cx).into_any_element(),
            move |name, _, cx| {
                let Some(&(sort, ..)) = SORTS.iter().find(|(_, n, _)| *n == name.as_ref()) else { return };
                view.update(cx, |this, cx| {
                    this.sort = sort;
                    cx.notify();
                })
                .ok();
            },
        )
        .width(px(200.))
        .selected(Some(current))
        .items(SORTS.iter().map(|(_, name, detail)| PickerItem::new(*name).detail(*detail)))
    }

    pub(super) fn reveal(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_rows(cx);
        let kept = self.table(self.model.read(cx)).is_some_and(|table| table.get(&id).is_some());
        if kept && !self.rows.iter().any(|c| c.id == id) {
            self.filter = Filter::All;
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
            self.refresh_rows(cx);
        }
        self.select(Some(id), cx);
    }

    fn select(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.fold = None;
        if id.is_none() {
            self.fold_later(cx);
        }
        self.following.set(id.is_some());
        self.selected = id;
        cx.notify();
    }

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
        self.select(Some(self.rows[next].id.clone()), cx);
        cx.stop_propagation();
    }

    fn row(&self, ix: usize, c: &Connection, now: i64, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected.as_deref() == Some(c.id.as_str());
        let active = c.is_active();
        let muted = theme.muted_foreground;
        let id = c.id.clone();
        let close = active.then(|| {
            let (model, session, id) = (self.model.clone(), self.session, c.id.clone());
            widgets::quiet_button("close", cx)
                .accessibility_label("断开")
                .xsmall()
                .icon(AppIcon::Close)
                .tooltip("断开")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    model.update(cx, |m, cx| m.close_connection(session, &id, cx));
                })
        });
        let status = match (active, c.is_transferring()) {
            (true, true) => widgets::halo_dot(theme.success),
            (true, false) => widgets::dot(theme.success),
            (false, _) => widgets::dot(theme.border),
        };
        let process = c.process_name().map(|p| div().flex_1().min_w_0().pl_2().truncate().text_xs().text_color(muted).child(p.to_owned()));
        let fresh = active && now - c.created_at < FRESH_MS;
        let selection = widgets::row_selection(theme);

        let row = h_flex()
            .id(ElementId::Name(c.id.clone().into()))
            .test_support()
            .role(Role::ListItem)
            .aria_label(SharedString::from(c.host().to_owned()))
            .aria_selected(selected)
            .gap(px(ROW_GAP))
            .text_sm();
        let row = widgets::table_row(row, ix, ROW_HEIGHT, ROW_PADDING, selected, theme)
            .when(!active, |el| el.text_color(muted))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                let again = this.selected.as_ref() == Some(&id);
                this.select((!again).then(|| id.clone()), cx);
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(LOOK.list.radius))
                    .bg(selection)
                    .children(widgets::edge_bar(widgets::accent_ink(theme)))
                    .with_spring("selection", SpringAnimation::new(motion::ui_spring()).to(if selected { 1.0_f32 } else { 0. }), |el, v| {
                        el.opacity(v.clamp(0., 1.))
                    }),
            )
            .child(h_flex().w(px(DOT_WIDTH)).flex_shrink_0().justify_center().child(status))
            .child(
                self.layout
                    .cell(0)
                    .flex()
                    .items_center()
                    .child(host_label(c, theme).flex_shrink_0().max_w_full())
                    .children(process),
            )
            .child(self.layout.cell(1).child(widgets::flag_text(&format::route(c))))
            .when(self.layout.shows(PROTOCOL), |el| el.child(self.layout.cell(PROTOCOL).text_xs().child(format::protocol(c))))
            .child(number(self.layout.cell(3)).child(format::bytes(c.up_total)))
            .child(number(self.layout.cell(4)).child(format::bytes(c.down_total)))
            .child(number(self.layout.cell(5)).child(format::age(c, now)))
            .child(div().w(px(CLOSE_WIDTH)).flex_shrink_0().children(close))
            .with_animation(
                "enter",
                motion::enter(),
                move |el, t| if fresh { el.opacity(t) } else { el },
            );
        widgets::inset_row(row).into_any_element()
    }

    fn details(&self, c: &Connection, now: i64, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let muted = theme.muted_foreground;
        let active = c.is_active();
        let (model, session) = (self.model.clone(), self.session);
        let id = c.id.clone();

        let subtitle = [c.process_name().unwrap_or_default(), c.inbound.as_str(), c.source.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let header = h_flex()
            .gap_3()
            .child(widgets::icon_well(AppIcon::Network, 32., theme))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(host_label(c, theme).text_base())
                    .child(div().text_xs().text_color(muted).truncate().child(subtitle)),
            )
            .child(if active { widgets::tag("活跃", theme.success, theme) } else { widgets::tag("已关闭", muted, theme) })
            .when(active, |el| {
                el.child(widgets::danger_button("details-close-connection", cx).label("断开").on_click(move |_, _, cx| {
                    model.update(cx, |m, cx| m.close_connection(session, &id, cx));
                }))
            })
            .child(
                widgets::quiet_button("details-hide", cx)
                    .accessibility_label("收起")
                    .icon(AppIcon::CaretDown)
                    .tooltip("收起")
                    .on_click(cx.listener(|this, _, _, cx| this.select(None, cx))),
            );

        let span = match c.closed_at {
            Some(closed) => format!("{} – {}", format::clock(c.created_at), format::clock(closed)),
            None => format!("{} 起", format::clock(c.created_at)),
        };
        let tiles = h_flex()
            .items_stretch()
            .gap_2()
            .child(tile("上传", theme).child(widgets::metric(&format::bytes(c.up_total), 16., widgets::up_color(theme), theme)))
            .child(tile("下载", theme).child(widgets::metric(&format::bytes(c.down_total), 16., widgets::accent_ink(theme), theme)))
            .when(active, |el| {
                el.child(
                    tile("速率", theme).child(
                        h_flex()
                            .gap_3()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .font_features(widgets::tabular())
                            .child(div().text_color(widgets::up_color(theme)).child(format!("↑ {}", format::rate(c.up))))
                            .child(div().text_color(widgets::accent_ink(theme)).child(format!("↓ {}", format::rate(c.down)))),
                    ),
                )
            })
            .child(
                tile("时长", theme).child(
                    h_flex()
                        .items_baseline()
                        .gap_2()
                        .child(div().text_size(px(16.)).line_height(px(18.4)).font_weight(FontWeight::SEMIBOLD).font_features(widgets::tabular()).child(format::age(c, now)))
                        .child(div().text_xs().text_color(muted).font_features(widgets::tabular()).child(span)),
                ),
            );

        let routing = section("路由", [
            ("规则", if c.rule.is_empty() { "Final".into() } else { c.rule.clone() }),
            ("出站", format::labelled(&c.outbound, &c.outbound_type)),
            ("链路", if c.chain.len() > 1 { c.chain.join(" → ") } else { String::new() }),
            ("来自", c.from_outbound.clone()),
        ], theme);
        let target = section("目标", [
            ("域名", c.domain.clone()),
            ("地址", c.destination.clone()),
            ("协议", format::protocol_long(c)),
        ], theme);
        let process = c.process.as_ref();
        let source = section("来源", [
            ("入站", format::labelled(&c.inbound, &c.inbound_type)),
            ("地址", c.source.clone()),
            ("用户", c.user.clone()),
            ("进程", process.map(|p| {
                let name = p.name().unwrap_or_default();
                if p.pid > 0 { format!("{name} · PID {}", p.pid) } else { name.to_owned() }
            }).unwrap_or_default()),
            ("账户", process.filter(|p| !p.user_name.is_empty()).map(|p| format!("{}（{}）", p.user_name, p.uid)).unwrap_or_default()),
        ], theme);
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
            .child(widgets::measure(measured))
            .with_animation(
                ElementId::Name(format!("details-{}", c.id).into()),
                motion::enter(),
                |el, t| el.opacity(t).top(px(4. * (1. - t))),
            )
            .into_any_element()
    }
}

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

fn number(cell: Div) -> Div {
    cell.text_right().text_xs().font_features(widgets::tabular())
}

fn tile(label: &'static str, theme: &Theme) -> Div {
    v_flex()
        .min_w(px(112.))
        .px_3()
        .py_2()
        .gap_0p5()
        .rounded(px(widgets::TILE_RADIUS))
        .bg(widgets::node_background(theme))
        .child(div().text_xs().text_color(theme.muted_foreground).child(label))
}

fn section<const N: usize>(title: &'static str, fields: [(&'static str, String); N], theme: &Theme) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(div().pb_0p5().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(title))
        .children(fields.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| field(k, v, theme)))
}

fn field(label: &'static str, value: String, theme: &Theme) -> Div {
    h_flex()
        .items_start()
        .gap_2()
        .text_xs()
        .child(div().w(px(26.)).flex_shrink_0().text_color(theme.muted_foreground).child(label))
        .child(div().flex_1().min_w_0().whitespace_normal().child(widgets::flag_text(&value)))
}

impl Render for ConnectionsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_rows(cx);
        let columns = self.dragged_columns.as_ref().unwrap_or(&self.model.read(cx).settings.columns);
        self.layout = layout(columns, f32::from(super::content_width(window, cx)) - 2.);
        let now = format::now_ms();
        let m = self.model.read(cx);
        let running = m.runtime.sampled && m.runtime.session == self.session;
        let awaiting = m.awaiting_core();
        let rate = m.traffic().filter(|_| running).map(|t| (t.up, t.down));
        let (total, active, current) = match self.table(m) {
            Some(table) => (table.len(), table.active(), self.selected.as_ref().and_then(|id| table.get(id).cloned())),
            None => (0, 0, None),
        };
        if current.is_some() {
            self.shown = current.clone();
        } else if self.selected.take().is_some() {
            self.fold_later(cx);
        }
        let open = current.is_some();
        if self.following.get()
            && let Some(ix) = self.selected.as_ref().and_then(|id| self.rows.iter().position(|c| &c.id == id))
        {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        let theme = cx.theme().clone();

        let searching = !self.search.read(cx).value().trim().is_empty();
        let partial = searching || self.filter != Filter::Active;
        let (model, session) = (self.model.clone(), self.session);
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
                widgets::danger_button("close-all", cx)
                    .px_3()
                    .label(if partial && active > 0 { format!("断开全部 {active} 条活跃连接") } else { "全部断开".to_owned() })
                    .disabled(!running || active == 0)
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.close_all_connections(session, cx))),
            );

        let mut counts = format!("活跃 {active} · 已关闭 {}", total - active);
        if searching {
            counts.push_str(&format!(" · 显示 {}", self.rows.len()));
        }
        let footer = h_flex()
            .h(px(32.))
            .px_3()
            .gap_3()
            .flex_shrink_0()
            .border_t_1()
            .border_color(super::widgets::hairline(&theme))
            .text_xs()
            .text_color(theme.muted_foreground)
            .font_features(widgets::tabular())
            .child(div().flex_1().child(counts))
            .children(rate.map(|(up, down)| {
                h_flex()
                    .gap_3()
                    .child(div().text_color(widgets::up_color(&theme)).child(format!("↑ {}", format::rate(up))))
                    .child(div().text_color(widgets::accent_ink(&theme)).child(format!("↓ {}", format::rate(down))))
            }));

        let list = if self.rows.is_empty() {
            let (text, filtered) = if !running {
                (awaiting, false)
            } else if total == 0 {
                ("暂无连接", false)
            } else {
                ("没有符合条件的连接", searching || self.filter != Filter::default())
            };
            let on_clear = filtered.then(|| cx.listener(|this, _, window, cx| this.reset_filters(window, cx)));
            widgets::empty_list(text, on_clear, cx).into_any_element()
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
            .size_full()
            .pt(px(LOOK.list.inset));
            div().id("connection-list").role(Role::List).aria_label("连接列表").flex_1().min_h_0().child(list).into_any_element()
        };

        let titles = self.layout.shown().iter().map(|&column| self.layout.cell(column).when(column > PROTOCOL, |el| el.text_right()).child(TITLES[column]));
        let header = columns::head("connection-columns", 28., ROW_PADDING, ROW_GAP, &theme)
            .child(div().w(px(DOT_WIDTH)).flex_shrink_0())
            .children(titles)
            .child(div().w(px(CLOSE_WIDTH)).flex_shrink_0());
        let header = self.layout.resizable(header, &theme, cx);

        let height = self.details_height.get().min(DETAILS_MAX_HEIGHT);
        let following = self.following.clone();
        let details = self.shown.clone().map(|c| {
            div()
                .id("connection-details")
                .overflow_y_scroll()
                .role(Role::Group)
                .aria_label("连接详情")
                .flex_shrink_0()
                .overflow_x_hidden()
                .border_t_1()
                .border_color(widgets::hairline(&theme))
                .bg(theme.background)
                .child(self.details(&c, now, &theme, cx))
                .with_spring(
                    "details-open",
                    SpringAnimation::new(motion::ui_spring()).to(if open { height } else { 0. }).from(0.).with_epsilon(0.5),
                    move |el, v| {
                        let v = v.clamp(0., height.max(0.));
                        if height > 0. && height - v < 0.5 {
                            following.set(false);
                        }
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
                    .focus_visible(|s| s.border_color(theme.ring))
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
