//! The summary strip: how much the current profile holds, by kind. A tile opens that kind's page
//! of the preview, a second click closes it.

use app_state::outline::Summary;
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString, SpringAnimation,
    StatefulInteractiveElement, Styled, div, px,
};

use super::preview::{PreviewView, green_color, grey_color};
use crate::assets::AppIcon;
use super::widgets::{Pressable, amber_color, metric, sky_color, tabular, teal_color, ui_spring, up_color};

/// The narrowest a tile gets before the strip wraps.
const TILE_MIN: f32 = 112.;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tile {
    Outbounds,
    Providers,
    Inbounds,
    Route,
    Dns,
    Other,
}

impl Tile {
    /// The preview page it opens.
    pub fn page(self) -> &'static str {
        match self {
            Tile::Outbounds | Tile::Providers => "outbound",
            Tile::Inbounds => "inbound",
            Tile::Route => "route",
            Tile::Dns => "dns",
            Tile::Other => "other",
        }
    }
}

/// The tiles in a row separated by short floating vertical hairlines.
pub fn strip(summary: &Summary, selected: Option<Tile>, preview: &Entity<PreviewView>, theme: &Theme) -> AnyElement {
    let rules = |n: usize| format!("{n} 条规则");
    let tiles = [
        summary.outbounds.map(|n| (Tile::Outbounds, "出站", sky_color(), n.to_string())),
        summary.providers.map(|n| (Tile::Providers, "订阅源", teal_color(), n.to_string())),
        summary.inbounds.map(|n| (Tile::Inbounds, "入站", green_color(), n.to_string())),
        summary.route.map(|n| (Tile::Route, "路由", amber_color(), rules(n))),
        summary.dns.map(|n| (Tile::Dns, "DNS", up_color(), rules(n))),
        (summary.other > 0).then(|| (Tile::Other, "其他", grey_color(), summary.other.to_string())),
    ];
    let line = super::widgets::hairline(theme);
    let mut elements: Vec<AnyElement> = Vec::new();
    for (index, (tile, label, color, value)) in tiles.into_iter().flatten().enumerate() {
        if index > 0 {
            elements.push(div().w(px(1.)).h(px(28.)).flex_shrink_0().bg(line).into_any_element());
        }
        let selected = selected == Some(tile);
        let preview = preview.clone();
        let (number, _) = value.split_once(' ').unwrap_or((&value, ""));
        let cell = v_flex()
            .id(("summary-tile", tile as usize))
            .role(Role::Button)
            .aria_label(SharedString::from(format!("{label} {number}")))
            .aria_selected(selected)
            .flex_1()
            .flex_basis(px(TILE_MIN))
            .min_w(px(TILE_MIN))
            .mx_1()
            .my_1()
            .px_3p5()
            .py_2p5()
            .gap_1()
            .rounded(px(super::widgets::TILE_RADIUS))
            .pressable(theme)
            .cursor_pointer()
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .on_click(move |_, window, cx| preview.update(cx, |p, cx| p.toggle(tile, window, cx)))
            .child(
                h_flex()
                    .gap_1p5()
                    .child(div().flex_shrink_0().size(px(6.)).rounded(px(2.)).bg(color))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD).text_color(color))
                            .when(!selected, |el| el.font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground))
                            .child(label),
                    ),
            )
            .child(metric(&value, 21., theme.foreground, theme).font_features(tabular()))
            .with_spring(("summary-selection", tile as usize), SpringAnimation::new(ui_spring()).to(if selected { 1_f32 } else { 0. }), move |el, v| {
                el.bg(color.opacity(0.09 * v.clamp(0., 1.)))
            })
            .into_any_element();
        elements.push(cell);
    }
    h_flex().w_full().items_center().px_0p5().py_0p5().children(elements).into_any_element()
}

/// Whether the bundled core is still checking the profile or rejected it; nothing once it passes.
pub fn check_capsule(check: Option<&Result<(), app_state::Error>>, theme: &Theme) -> Option<AnyElement> {
    let (icon, label, color): (Icon, &'static str, Hsla) = match check {
        None => (Icon::new(AppIcon::Clock), "校验中", grey_color()),
        Some(Ok(())) => return None,
        Some(Err(_)) => (Icon::new(AppIcon::XCircle), "校验失败", theme.danger),
    };
    let capsule = h_flex()
        .flex_shrink_0()
        .h(px(24.))
        .px_2p5()
        .gap_1p5()
        .rounded_full()
        .bg(super::widgets::word_fill(color))
        .text_color(super::widgets::tint_ink(color, theme))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(icon.size(px(13.)))
        .child(label)
        .into_any_element();
    Some(capsule)
}
