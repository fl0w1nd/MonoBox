//! The profiles page: imported sing-box configs, which one is used, import and remove.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::widgets::{card, card_title, endpoint, tag};
use crate::model::Model;

pub fn profiles(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &gpui_kit::App) -> AnyElement {
    let muted = theme.muted_foreground;
    let selected = m.settings.selected.clone();
    let running = m.running();

    let model_ = model.clone();
    let import = super::widgets::quiet_button("import", cx)
        .icon(IconName::Plus)
        .label("导入…")
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.import(cx)));
    let model_ = model.clone();
    let apply = Button::new("apply")
        .small()
        .primary()
        .label(if running { "应用所选配置" } else { "启动" })
        .loading(m.busy)
        .disabled(!m.connected() || m.busy || selected.is_none())
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.start(cx)));

    let rows: Vec<AnyElement> = m
        .list
        .iter()
        .enumerate()
        .map(|(i, profile)| {
            let is_selected = selected.as_deref() == Some(profile.name.as_str());
            let name: SharedString = profile.name.clone().into();
            let subtitle = match &profile.proxy_inbound {
                Some(inbound) => endpoint(inbound, false, theme).into_any_element(),
                None => div().text_xs().text_color(muted).child("没有 mixed/http/socks 入站，不能设系统代理").into_any_element(),
            };
            let (select_model, remove_model) = (model.clone(), model.clone());
            let (select_name, remove_name) = (name.clone(), name.clone());
            h_flex()
                .id(("profile", i))
                .role(Role::ListItem)
                .aria_label(name.clone())
                .px_3()
                .py_2p5()
                .gap_3()
                .rounded_lg()
                .cursor_pointer()
                .when(is_selected, |el| el.bg(theme.list_active))
                .when(!is_selected, |el| el.hover(|s| s.bg(theme.list_hover)))
                .on_click(move |_, _, cx| select_model.update(cx, |m, cx| m.select(&select_name, cx)))
                .child(radio(is_selected, theme))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().font_weight(FontWeight::MEDIUM).truncate().child(name))
                                .when(profile.builtin, |el| el.child(tag("内置", muted))),
                        )
                        .child(h_flex().child(subtitle)),
                )
                .when(!profile.builtin, |el| el.child(
                    super::widgets::quiet_button(("remove", i), cx)
                        .xsmall()
                        .label("删除")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            remove_model.update(cx, |m, cx| m.remove(&remove_name, cx))
                        }),
                ))
                .into_any_element()
        })
        .collect();
    let empty = rows
        .is_empty()
        .then(|| div().p_3().text_sm().text_color(muted).child("还没有配置。点“导入…”选择 sing-box JSON 文件。"));

    card(theme)
        .child(
            h_flex()
                .gap_2()
                .child(card_title("配置", theme))
                .child(div().flex_1().text_xs().text_color(muted).child("选中的配置在下次启动或“应用所选配置”时生效"))
                .child(import)
                .child(apply),
        )
        .child(v_flex().id("profiles").role(Role::List).aria_label("配置列表").gap_1().children(rows).children(empty))
        .into_any_element()
}

fn radio(on: bool, theme: &Theme) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .size(px(16.))
        .rounded_full()
        .border_1()
        .border_color(if on { theme.primary } else { theme.border })
        .flex()
        .items_center()
        .justify_center()
        .when(on, |el| el.child(div().size(px(8.)).rounded_full().bg(theme.primary)))
}
