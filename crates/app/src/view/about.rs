//! The about page: the app icon, name, and version (the core's is on the core page).

use gpui_kit::component::{Theme, h_flex, v_flex};
use gpui_kit::{AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, div, img, px};

use super::widgets::card;
use crate::assets::logo;

const LOGO_SIDE: f32 = 72.;

pub fn about(theme: &Theme) -> AnyElement {
    let muted = theme.muted_foreground;
    let row = |label: &'static str, value: String| {
        h_flex()
            .min_h(px(40.))
            .py_2()
            .gap_4()
            .border_t_1()
            .border_color(super::widgets::hairline(theme))
            .child(div().flex_1().text_sm().child(label))
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(value))
    };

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
                .child(img(logo(theme.is_dark(), LOGO_SIDE)).size(px(LOGO_SIDE)).mb_2())
                .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("gpui-box"))
                .child(div().text_sm().text_color(muted).child("sing-box 桌面客户端")),
        )
        .child(row("版本", env!("CARGO_PKG_VERSION").into()))
        .into_any_element()
}
