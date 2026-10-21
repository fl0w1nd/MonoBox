//! The proxy groups page: one card per group, its members as tiles with their delay.

use app_state::core::{Group, Item, Snapshot};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::widgets::{card, node_background};
use crate::model::Model;

/// The official clients' thresholds: under 800 ms good, under 1500 ms medium.
fn delay_color(delay: u32, theme: &Theme) -> Hsla {
    match delay {
        0..800 => theme.success,
        800..1500 => theme.warning,
        _ => theme.danger,
    }
}

pub fn groups(model: &Entity<Model>, runtime: &Snapshot, theme: &Theme) -> AnyElement {
    if runtime.groups.is_empty() {
        let text = if runtime.traffic.is_some() { "这个配置没有代理组。" } else { "核心运行后显示代理组。" };
        return card(theme).child(div().text_sm().text_color(theme.muted_foreground).child(text)).into_any_element();
    }
    v_flex()
        .id("groups")
        .role(Role::List)
        .aria_label("代理组")
        .gap_4()
        .children(runtime.groups.iter().enumerate().map(|(i, g)| group(model, i, g, runtime, theme)))
        .into_any_element()
}

fn group(model: &Entity<Model>, i: usize, g: &Group, runtime: &Snapshot, theme: &Theme) -> impl IntoElement {
    let testing = runtime.testing.contains(&g.tag);
    let (toggle_model, test_model) = (model.clone(), model.clone());
    let (toggle_tag, test_tag) = (g.tag.clone(), g.tag.clone());
    let selected_delay = g.items.iter().find(|item| item.tag == g.selected).and_then(|item| item.delay);
    let header = h_flex()
        .id(("group-header", i))
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{} {}", if g.expanded { "收起" } else { "展开" }, g.tag)))
        .gap_2()
        .cursor_pointer()
        .on_click(move |_, _, cx| toggle_model.update(cx, |m, cx| m.toggle_group(&toggle_tag, cx)))
        .child(div().text_color(theme.muted_foreground).child(if g.expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        }))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(g.tag.clone()))
        .child(
            div()
                .px_1p5()
                .rounded_sm()
                .bg(theme.secondary)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(g.kind.clone()),
        )
        .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{} 个", g.items.len())))
        .child(div().flex_1())
        .child(div().max_w(px(220.)).truncate().text_sm().child(g.selected.clone()))
        .children(selected_delay.map(|d| delay_text(d, theme)))
        .child(
            Button::new(("url-test", i))
                .ghost()
                .xsmall()
                .icon(IconName::RefreshCw)
                .label("测速")
                .loading(testing)
                .disabled(testing)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    test_model.update(cx, |m, cx| m.url_test(&test_tag, cx))
                }),
        );
    card(theme)
        .id(("group", i))
        .role(Role::ListItem)
        .aria_label(SharedString::from(g.tag.clone()))
        .child(header)
        .when(g.expanded, |el| {
            el.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(g.items.iter().enumerate().map(|(j, item)| group_item(model, (i, j), g, item, theme))),
            )
        })
}

fn delay_text(delay: u32, theme: &Theme) -> impl IntoElement {
    div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(delay_color(delay, theme)).child(format!("{delay} ms"))
}

fn group_item(model: &Entity<Model>, id: (usize, usize), g: &Group, item: &Item, theme: &Theme) -> impl IntoElement {
    let selected = item.tag == g.selected;
    let clickable = g.selectable && !selected;
    let (model, group_tag, item_tag) = (model.clone(), g.tag.clone(), item.tag.clone());
    v_flex()
        .id(SharedString::from(format!("item-{}-{}", id.0, id.1)))
        .role(Role::Button)
        .aria_label(SharedString::from(item.tag.clone()))
        .w(px(168.))
        .gap_1()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(if selected { theme.primary } else { theme.border })
        .bg(if selected { theme.list_active } else { node_background(theme) })
        .when(clickable, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, _, cx: &mut App| model.update(cx, |m, cx| m.select_outbound(&group_tag, &item_tag, cx)))
        })
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(item.tag.clone()))
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .child(div().text_color(theme.muted_foreground).child(item.kind.clone()))
                .children(item.delay.map(|d| delay_text(d, theme))),
        )
}

