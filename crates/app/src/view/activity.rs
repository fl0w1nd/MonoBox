use std::rc::Rc;

use app_state::core::dns::{Outcome, QueryLog, Storage};
use app_state::columns::{Columns, Table};
use app_state::dashboard::CARD_HEADER;
use app_state::format;
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{AnimationExt, Context, Div, Hsla, InteractiveElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px};

use super::dashboard::{FEED_GAP, feed, feed_head, feed_layout, feed_row, feed_rows, note, panel};
use super::motion::enter;
use super::widgets::{Pressable, Segmented, action_button, bad_ink, control_hover, middle_text, quiet_button};
use super::{MainView, Page};
use crate::assets::AppIcon;
use crate::model::Model;

const COUNT_FROM: f32 = 400.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Live,
    Recent,
    Dns,
}

const ACTIVITIES: [(Activity, &str); 3] = [(Activity::Live, "实时连接"), (Activity::Recent, "最近请求"), (Activity::Dns, "DNS 查询")];

type Open = Rc<dyn Fn(&mut MainView, &mut Window, &mut Context<MainView>)>;

struct ActivityRow {
    id: SharedString,
    label: SharedString,
    created: i64,
    name: SharedString,
    detail: (SharedString, Hsla),
    value: (SharedString, Hsla),
    open: Open,
}

fn connection_rows(m: &Model, which: Activity, count: usize, theme: &Theme) -> (usize, Vec<ActivityRow>) {
    let table = m.connections.borrow();
    if table.session != m.runtime.session {
        return (0, Vec::new());
    }
    let (ink, muted) = (theme.foreground, theme.muted_foreground);
    let rows = table
        .iter()
        .filter(|c| which == Activity::Recent || c.is_active())
        .take(count)
        .map(|c| {
            let rate = c.up + c.down;
            let value = match which {
                Activity::Live => (format::rate(rate).into(), if rate > 0 { ink } else { muted }),
                _ => (format::clock(c.created_at).into(), muted),
            };
            let id = c.id.clone();
            ActivityRow {
                id: format!("activity-{}", c.id).into(),
                label: c.host().to_owned().into(),
                created: c.created_at,
                name: c.host_name().to_owned().into(),
                detail: (c.outbound.clone().into(), muted),
                value,
                open: Rc::new(move |main, window, cx| main.show_connection(id.clone(), window, cx)),
            }
        })
        .collect();
    (if which == Activity::Live { table.active() } else { 0 }, rows)
}

fn dns_rows(log: Option<&QueryLog>, count: usize, theme: &Theme) -> Vec<ActivityRow> {
    let (ink, muted) = (theme.foreground, theme.muted_foreground);
    log.into_iter()
        .filter(|log| log.error.is_none())
        .flat_map(|log| log.entries.iter().take(count))
        .map(|entry| {
            let result = match entry.outcome() {
                Outcome::Answered => ink,
                Outcome::TimedOut | Outcome::Failed => bad_ink(theme),
                Outcome::NoRecords | Outcome::Rcode(_) | Outcome::Rejected => muted,
            };
            let clicked = entry.clone();
            ActivityRow {
                id: format!("activity-dns-{}", entry.id).into(),
                label: entry.domain.clone().into(),
                created: entry.time,
                name: entry.domain.clone().into(),
                detail: (super::dns_record::summary(entry).into(), result),
                value: (format::short_duration(entry.duration).into(), muted),
                open: Rc::new(move |main, window, cx| main.show_query(&clicked, window, cx)),
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn card(m: &Model, which: Activity, columns: &Columns, log: Option<&QueryLog>, width: f32, height: f32, theme: &Theme, cx: &Context<MainView>) -> Stateful<Div> {
    let (count, row_height) = feed_rows(height);
    let (active, rows) = match which {
        Activity::Dns => (0, dns_rows(log, count, theme)),
        _ => connection_rows(m, which, count, theme),
    };
    let label = ACTIVITIES.iter().find(|(a, _)| *a == which).map_or("", |(_, label)| label);
    let disabled = which == Activity::Dns && log.is_some_and(|log| log.storage == Some(Storage::Disabled));
    let empty = rows.is_empty().then(|| match which {
        Activity::Dns if disabled => "DNS 查询日志未启用",
        Activity::Dns if log.is_some_and(|log| log.error.is_some()) => if log.is_some_and(|log| log.loaded) { "连接中断" } else { "读取失败" },
        Activity::Dns if !log.is_some_and(|log| log.loaded) => "",
        Activity::Dns => "暂无记录",
        _ => "暂无连接",
    });
    let titles = match which {
        Activity::Live => ["主机", "出站", "速率"],
        Activity::Recent => ["主机", "出站", "时间"],
        Activity::Dns => ["域名", "结果", "耗时"],
    };
    let layout = feed_layout(columns, Table::Activity, width);
    let now = format::now_ms();
    let body = rows.into_iter().enumerate().map(|(i, row)| {
        let hover = control_hover(theme);
        let new = now - row.created < 1500;
        let open = row.open.clone();
        feed_row(row.id.clone(), i, row_height, theme)
            .test_support()
            .role(Role::Button)
            .aria_label(row.label)
            .pressable_row(theme)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |this, _, window, cx| open(this, window, cx)))
            .child(layout.cell(0).child(middle_text(row.name)))
            .child(layout.cell(1).text_color(row.detail.1).child(middle_text(row.detail.0)))
            .child(layout.cell(2).text_right().text_color(row.value.1).child(row.value.0))
            .with_animation(row.id, enter(), move |el, t| if new { el.opacity(t) } else { el })
    });
    panel("activity", "活动", theme)
        .gap(px(FEED_GAP))
        .child(
            h_flex()
                .h(px(CARD_HEADER))
                .flex_shrink_0()
                .justify_between()
                .child(Segmented::new(
                    "activity-tabs",
                    ACTIVITIES.map(|(_, label)| label),
                    ACTIVITIES.iter().position(|(a, _)| *a == which).unwrap_or(0),
                    cx.listener(|this, index: &usize, _, cx| this.set_activity(ACTIVITIES[*index].0, cx)),
                ))
                .child(div().flex_1())
                .when(which == Activity::Live && active > 0 && width >= COUNT_FROM, |el| el.child(note(format!("{active} 条"), theme).flex_shrink_0().mr(px(6.))))
                .child(
                    quiet_button("open-activity", cx)
                        .accessibility_label(if which == Activity::Dns { "打开 DNS" } else { "打开连接" })
                        .xsmall()
                        .mr(px(-4.))
                        .icon(Icon::new(AppIcon::CaretRight))
                        .on_click(cx.listener(move |this, _, window, cx| this.show_page(if which == Activity::Dns { Page::Dns } else { Page::Connections }, window, cx))),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .min_h_0()
                .child(feed_head("activity-columns", &layout, [layout.cell(0).child(titles[0]), layout.cell(1).child(titles[1]), layout.cell(2).text_right().child(titles[2])], theme, cx))
                .map(|el| match empty {
                    Some(text) => el.child(
                        v_flex().flex_1().min_h_0().items_center().justify_center().gap(px(10.)).child(note(text, theme)).when(disabled, |el| {
                            el.child(action_button("activity-dns-settings", cx).label("前往设置").on_click(cx.listener(|this, _, window, cx| this.show_network(super::network::Section::Experimental, window, cx))))
                        }),
                    ),
                    None => el.child(feed("activity-list", label).children(body)),
                }),
        )
}

