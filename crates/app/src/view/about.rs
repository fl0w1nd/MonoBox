//! The about page: the app's name and version, and the core it runs. A placeholder until there
//! is a real icon, a repository and the rest.

use gpui_kit::component::{Theme, h_flex, v_flex};
use gpui_kit::{AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, div, px};

use super::widgets::{AnyIcon, card, sky_color, tile_icon};
use crate::model::Model;

pub fn about(m: &Model, theme: &Theme) -> AnyElement {
    let muted = theme.muted_foreground;
    let row = |label: &'static str, value: String| {
        h_flex()
            .min_h(px(40.))
            .py_2()
            .gap_4()
            .border_t_1()
            .border_color(theme.border.opacity(0.6))
            .child(div().flex_1().text_sm().child(label))
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(value))
    };
    let core = m.core_version().or_else(|| m.bundled_core.clone()).unwrap_or_else(|| "—".into());

    card(theme)
        .id("about")
        .role(Role::Group)
        .aria_label("关于")
        .p_5()
        .gap_0()
        .child(
            v_flex()
                .items_center()
                .gap_1()
                .pt_4()
                .pb_6()
                .child(tile_icon(AnyIcon::Box, sky_color(), 64.).mb_2())
                .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("GPUI Box"))
                .child(div().text_sm().text_color(muted).child("sing-box 桌面客户端")),
        )
        .child(row("版本", env!("CARGO_PKG_VERSION").into()))
        .child(row("sing-box 内核", core))
        .into_any_element()
}
