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

/// The narrowest a tile gets before the strip takes another row.
const TILE_MIN: f32 = 112.;
/// A tile's horizontal margins, both sides.
const TILE_MARGIN: f32 = 8.;
/// The hairline between two tiles.
const RULE: f32 = 1.;
/// The strip's side padding, both sides.
const STRIP_PADDING: f32 = 4.;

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

/// How many of `count` tiles go in a row of a strip `width` wide: all of them when they fit at
/// their narrowest; else they spread over as few rows as hold them, as evenly as the count allows,
/// the last row taking what is left.
fn per_row(count: usize, width: f32) -> usize {
    let fits = (((width - STRIP_PADDING + RULE) / (TILE_MIN + TILE_MARGIN + RULE)).floor() as usize).max(1);
    let rows = count.div_ceil(fits).max(1);
    count.div_ceil(rows).max(1)
}

/// The tiles `width` wide, in rows of as many tiles each, separated by short floating vertical
/// hairlines.
pub fn strip(summary: &Summary, selected: Option<Tile>, preview: &Entity<PreviewView>, width: f32, theme: &Theme) -> AnyElement {
    let rules = |n: usize| format!("{n} 条规则");
    let tiles = [
        summary.outbounds.map(|n| (Tile::Outbounds, "出站", sky_color(), n.to_string())),
        summary.providers.map(|n| (Tile::Providers, "订阅源", teal_color(), n.to_string())),
        summary.inbounds.map(|n| (Tile::Inbounds, "入站", green_color(), n.to_string())),
        summary.route.map(|n| (Tile::Route, "路由", amber_color(), rules(n))),
        summary.dns.map(|n| (Tile::Dns, "DNS", up_color(), rules(n))),
        (summary.other > 0).then(|| (Tile::Other, "其他", grey_color(), summary.other.to_string())),
    ];
    let tiles: Vec<_> = tiles.into_iter().flatten().collect();
    let per_row = per_row(tiles.len(), width);
    let line = super::widgets::hairline(theme);
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut elements: Vec<AnyElement> = Vec::new();
    for (index, (tile, label, color, value)) in tiles.into_iter().enumerate() {
        if index > 0 && index % per_row == 0 {
            rows.push(h_flex().w_full().items_center().children(elements.drain(..)).into_any_element());
        } else if index > 0 {
            elements.push(div().w(px(RULE)).h(px(28.)).flex_shrink_0().bg(line).into_any_element());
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
            .mx(px(TILE_MARGIN / 2.))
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
    rows.push(h_flex().w_full().items_center().children(elements).into_any_element());
    v_flex().w_full().px(px(STRIP_PADDING / 2.)).py_0p5().children(rows).into_any_element()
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

#[cfg(test)]
mod tests {
    use super::per_row;

    #[test]
    fn one_row_while_every_tile_fits() {
        // Six tiles at their narrowest: 6 × 120, five hairlines and the padding.
        assert_eq!(per_row(6, 729.), 6);
        assert_eq!(per_row(5, 608.), 5);
        assert_eq!(per_row(4, 2000.), 4);
    }

    #[test]
    fn rows_hold_as_many_tiles_each() {
        assert_eq!(per_row(6, 728.9), 3);
        assert_eq!(per_row(6, 656.), 3);
        assert_eq!(per_row(6, 250.), 2);
        assert_eq!(per_row(5, 500.), 3);
    }

    #[test]
    fn degenerate_widths_and_counts() {
        assert_eq!(per_row(6, 0.), 1);
        assert_eq!(per_row(6, -10.), 1);
        assert_eq!(per_row(0, 700.), 1);
    }
}
