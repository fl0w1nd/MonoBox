//! The summary strip: how much the current profile holds, by kind. A tile opens that kind's page
//! of the preview, a second click closes it (design: docs/design/preview.md).

use app_state::outline::Summary;
use gpui_kit::component::{Icon, IconName, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString, SpringAnimation,
    StatefulInteractiveElement, Styled, div, px,
};

use super::preview::{PreviewView, green_color, grey_color};
use super::widgets::{AnyIcon, amber_color, metric, sky_color, tabular, teal_color, ui_spring, up_color};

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

/// The tiles in a row that wraps; hairlines between them, and between wrapped rows.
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
    let line = theme.border.opacity(0.6);
    let tiles = tiles.into_iter().flatten().map(|(tile, label, color, value)| {
        let selected = selected == Some(tile);
        let preview = preview.clone();
        let (number, _) = value.split_once(' ').unwrap_or((&value, ""));
        v_flex()
            .id(("summary-tile", tile as usize))
            .role(Role::Button)
            .aria_label(SharedString::from(format!("{label} {number}")))
            .aria_selected(selected)
            .flex_1()
            .flex_basis(px(TILE_MIN))
            .min_w(px(TILE_MIN))
            .px_4()
            .py_3()
            .gap_1()
            // Every tile draws its left and top hairline; the row is pulled a pixel up and left,
            // so the ones on the strip's edges fall outside it.
            .border_l_1()
            .border_t_1()
            .border_color(line)
            .cursor_pointer()
            .when(!selected, |el| el.hover(|s| s.bg(theme.foreground.opacity(0.03))))
            .on_click(move |_, window, cx| preview.update(cx, |p, cx| p.toggle(tile, window, cx)))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_shrink_0().size(px(7.)).rounded(px(2.)).bg(color))
                    .child(
                        div()
                            .text_sm()
                            .when(selected, |el| el.font_weight(FontWeight::MEDIUM).text_color(color))
                            .when(!selected, |el| el.text_color(theme.muted_foreground))
                            .child(label),
                    ),
            )
            .child(metric(&value, 22., theme.foreground, theme).font_features(tabular()))
            .with_spring(("summary-selection", tile as usize), SpringAnimation::new(ui_spring()).to(if selected { 1_f32 } else { 0. }), move |el, v| {
                el.bg(color.opacity(0.08 * v.clamp(0., 1.)))
            })
    });
    div().overflow_hidden().child(h_flex().flex_wrap().ml(px(-1.)).mt(px(-1.)).children(tiles)).into_any_element()
}

/// Whether the bundled core accepts the profile: checking, passed or failed.
pub fn check_capsule(check: Option<&Result<(), String>>, theme: &Theme) -> AnyElement {
    let (icon, label, color): (Icon, &'static str, Hsla) = match check {
        None => (Icon::new(AnyIcon::Clock), "校验中", grey_color()),
        Some(Ok(())) => (Icon::new(IconName::CircleCheck), "校验通过", green_color()),
        Some(Err(_)) => (Icon::new(IconName::CircleX), "校验失败", theme.danger),
    };
    h_flex()
        .flex_shrink_0()
        .h(px(24.))
        .px_2p5()
        .gap_1p5()
        .rounded_full()
        .bg(color.opacity(0.1))
        .text_color(color)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(icon.size(px(13.)))
        .child(label)
        .into_any_element()
}
