//! The connections tab: the core's connection table, filtered and searchable, with a detail pane
//! for the selected connection.

use std::rc::Rc;

use app_state::core::connections::Connection;
use app_state::format;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, div, px, uniform_list,
};

use super::widgets;
use crate::model::Model;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Active,
    Closed,
    All,
}

const ROW_HEIGHT: f32 = 32.;

/// Column titles and widths; the first (host) takes the rest.
const COLUMNS: [(&str, f32); 6] =
    [("主机", 0.), ("出站", 180.), ("协议", 72.), ("上传", 76.), ("下载", 76.), ("时长", 64.)];

const FILTERS: [(Filter, &str); 3] = [(Filter::Active, "活跃"), (Filter::Closed, "已关闭"), (Filter::All, "全部")];

pub struct ConnectionsView {
    model: Entity<Model>,
    filter: Filter,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    selected: Option<String>,
    /// The filtered rows and what they were built from: (table version, filter, query).
    rows: Rc<Vec<Connection>>,
    rows_key: Option<(u64, Filter, SharedString)>,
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
        Self {
            model,
            filter: Filter::Active,
            search,
            scroll: UniformListScrollHandle::new(),
            selected: None,
            rows: Rc::default(),
            rows_key: None,
        }
    }

    /// Rebuilds the rows when the table, the filter or the query changed.
    fn refresh_rows(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        let table = self.model.read(cx).connections.borrow();
        let key = (table.version, self.filter, query.clone());
        if self.rows_key.as_ref() == Some(&key) {
            return;
        }
        let query = query.trim().to_lowercase();
        let rows: Vec<Connection> = table
            .iter()
            .filter(|c| match self.filter {
                Filter::Active => c.is_active(),
                Filter::Closed => !c.is_active(),
                Filter::All => true,
            })
            .filter(|c| query.is_empty() || matches(c, &query))
            .cloned()
            .collect();
        drop(table);
        self.rows = Rc::new(rows);
        self.rows_key = Some(key);
    }

    fn row(&self, ix: usize, c: &Connection, now: i64, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected.as_deref() == Some(c.id.as_str());
        let active = c.is_active();
        let id = c.id.clone();
        let close = active.then(|| {
            let (model, id) = (self.model.clone(), c.id.clone());
            Button::new(("close", ix))
                .ghost()
                .xsmall()
                .icon(IconName::Close)
                .tooltip("断开")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    model.update(cx, |m, cx| m.close_connection(&id, cx));
                })
        });
        let (up, down) = if active {
            (format::rate(c.up), format::rate(c.down))
        } else {
            (format::bytes(c.up_total), format::bytes(c.down_total))
        };
        let muted = theme.muted_foreground;
        let process = c.process_name().map(|p| div().text_xs().text_color(muted).flex_shrink_0().child(p.to_owned()));

        h_flex()
            .id(("connection", ix))
            .role(Role::ListItem)
            .aria_label(SharedString::from(c.host().to_owned()))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_3()
            .gap_3()
            .text_sm()
            .cursor_pointer()
            .when(ix % 2 == 1, |el| el.bg(theme.secondary.opacity(0.4)))
            .when(selected, |el| el.bg(theme.list_active))
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .when(!active, |el| el.text_color(muted))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = if this.selected.as_ref() == Some(&id) { None } else { Some(id.clone()) };
                cx.notify();
            }))
            .child(widgets::dot(if active { theme.success } else { theme.border }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(c.host().to_owned()))
                    .children(process),
            )
            .child(div().w(px(COLUMNS[1].1)).flex_shrink_0().truncate().child(route(c)))
            .child(div().w(px(COLUMNS[2].1)).flex_shrink_0().truncate().text_xs().child(protocol(c)))
            .child(div().w(px(COLUMNS[3].1)).flex_shrink_0().text_right().text_xs().child(up))
            .child(div().w(px(COLUMNS[4].1)).flex_shrink_0().text_right().text_xs().child(down))
            .child(
                div()
                    .w(px(COLUMNS[5].1))
                    .flex_shrink_0()
                    .text_right()
                    .text_xs()
                    .child(format::duration(c.closed_at.unwrap_or(now) - c.created_at)),
            )
            .child(div().w(px(24.)).flex_shrink_0().children(close))
            .into_any_element()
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

/// The outbound chain (`节点选择 → 自动 → 香港 01`), or the outbound alone.
fn route(c: &Connection) -> String {
    if c.chain.is_empty() { c.outbound.clone() } else { c.chain.join(" → ") }
}

fn matches(c: &Connection, query: &str) -> bool {
    let fields = [&c.domain, &c.destination, &c.source, &c.outbound, &c.rule, &c.inbound, &c.protocol];
    fields.iter().any(|f| f.to_lowercase().contains(query))
        || c.chain.iter().any(|f| f.to_lowercase().contains(query))
        || c.process.as_ref().is_some_and(|p| p.to_lowercase().contains(query))
}

fn details(c: &Connection, now: i64, theme: &Theme) -> AnyElement {
    let mut fields: Vec<(&str, String)> = vec![
        ("目标", c.destination.clone()),
        ("域名", c.domain.clone()),
        ("来源", c.source.clone()),
        ("协议", protocol(c)),
        ("入站", c.inbound.clone()),
        ("规则", c.rule.clone()),
        ("出站", format!("{} ({})", route(c), c.outbound_type)),
        ("进程", c.process.clone().unwrap_or_default()),
        ("流量", format!("↑ {}  ↓ {}", format::bytes(c.up_total), format::bytes(c.down_total))),
        ("开始", format::clock(c.created_at)),
    ];
    match c.closed_at {
        Some(closed) => fields.push(("关闭", format!("{}（持续 {}）", format::clock(closed), format::duration(closed - c.created_at)))),
        None => fields.push(("持续", format::duration(now - c.created_at))),
    }
    v_flex()
        .id("connection-details")
        .role(Role::Group)
        .aria_label("连接详情")
        .flex_shrink_0()
        .max_h(px(220.))
        .overflow_y_scroll()
        .p_3()
        .gap_1()
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.secondary.opacity(0.6))
        .children(fields.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| {
            h_flex()
                .gap_3()
                .text_xs()
                .child(div().w(px(36.)).flex_shrink_0().text_color(theme.muted_foreground).child(k))
                .child(div().flex_1().min_w_0().whitespace_normal().child(v))
        }))
        .into_any_element()
}

impl Render for ConnectionsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_rows(cx);
        let now = format::now_ms();
        let m = self.model.read(cx);
        let running = m.runtime.traffic.is_some();
        let (total, active) = {
            let table = m.connections.borrow();
            (table.len(), table.active())
        };
        let selected = self.selected.as_ref().and_then(|id| m.connections.borrow().get(id).cloned());
        let theme = cx.theme().clone();

        let model = self.model.clone();
        let toolbar = h_flex()
            .gap_2()
            .child(
                TabBar::new("connection-filter")
                    .segmented()
                    .small()
                    .selected_index(FILTERS.iter().position(|(f, _)| *f == self.filter).unwrap_or(0))
                    .children(FILTERS.map(|(_, label)| Tab::new().label(label)))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.filter = FILTERS[*index].0;
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_w_0().child(Input::new(&self.search).small().cleanable(true)))
            .child(
                Button::new("close-all")
                    .small()
                    .label("全部断开")
                    .disabled(!running || active == 0)
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.close_all_connections(cx))),
            );
        let summary = div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!("活跃 {active} · 已关闭 {} · 显示 {}", total - active, self.rows.len()));

        let list = if self.rows.is_empty() {
            let text = if !running {
                "核心运行后显示连接。"
            } else if total == 0 {
                "还没有连接。"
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
            let list = div().relative().size_full().child(list).vertical_scrollbar(&self.scroll);
            div().id("connection-list").role(Role::List).aria_label("连接列表").flex_1().min_h_0().child(list).into_any_element()
        };

        let header = h_flex()
            .h(px(28.))
            .px_3()
            .gap_3()
            .flex_shrink_0()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .border_b_1()
            .border_color(theme.border)
            .child(div().w(px(8.)))
            .children(COLUMNS.iter().enumerate().map(|(i, (title, width))| {
                let cell = div().child(*title);
                match i {
                    0 => cell.flex_1(),
                    1 | 2 => cell.w(px(*width)).flex_shrink_0(),
                    _ => cell.w(px(*width)).flex_shrink_0().text_right(),
                }
            }))
            .child(div().w(px(24.)));

        v_flex()
            .size_full()
            .gap_3()
            .child(toolbar)
            .child(
                widgets::card(&theme)
                    .p_0()
                    .gap_0()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(header)
                    .child(list)
                    .children(selected.map(|c| details(&c, now, &theme)))
                    .child(
                        div()
                            .px_3()
                            .py_1p5()
                            .flex_shrink_0()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(summary),
                    ),
            )
    }
}
