use app_state::outline::Summary;
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString, SpringAnimation,
    StatefulInteractiveElement, Styled, div, px,
};

use super::preview::{PreviewView, grey_color};
use crate::assets::AppIcon;
use super::widgets::{Pressable, accent_color, icon_ink, metric, tabular};
use super::motion::ui_spring;

const TILE_MIN: f32 = 112.;
const TILE_MARGIN: f32 = 8.;
const RULE: f32 = 1.;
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

fn per_row(count: usize, width: f32) -> usize {
    let fits = (((width - STRIP_PADDING + RULE) / (TILE_MIN + TILE_MARGIN + RULE)).floor() as usize).max(1);
    let rows = count.div_ceil(fits).max(1);
    count.div_ceil(rows).max(1)
}

pub fn strip(summary: &Summary, selected: Option<Tile>, preview: &Entity<PreviewView>, width: f32, theme: &Theme) -> AnyElement {
    let rules = |n: usize| format!("{n} 条规则");
    let tiles = [
        summary.outbounds.map(|n| (Tile::Outbounds, "出站", n.to_string())),
        summary.providers.map(|n| (Tile::Providers, "订阅源", n.to_string())),
        summary.inbounds.map(|n| (Tile::Inbounds, "入站", n.to_string())),
        summary.route.map(|n| (Tile::Route, "路由", rules(n))),
        summary.dns.map(|n| (Tile::Dns, "DNS", rules(n))),
        (summary.other > 0).then(|| (Tile::Other, "其他", summary.other.to_string())),
    ];
    let tiles: Vec<_> = tiles.into_iter().flatten().collect();
    let per_row = per_row(tiles.len(), width);
    let line = super::widgets::hairline(theme);
    let (accent, selected_ink) = (accent_color(), super::widgets::accent_ink(theme));
    let idle: Hsla = if theme.is_dark() { theme.muted_foreground.opacity(0.6) } else { gpui_kit::rgb(0xb0b2b8).into() };
    let ink = icon_ink(theme);
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut elements: Vec<AnyElement> = Vec::new();
    for (index, (tile, label, value)) in tiles.into_iter().enumerate() {
        if index > 0 && index % per_row == 0 {
            rows.push(h_flex().w_full().items_center().children(elements.drain(..)).into_any_element());
        } else if index > 0 {
            elements.push(div().w(px(RULE)).h(px(28.)).flex_shrink_0().bg(line).into_any_element());
        }
        let selected = selected == Some(tile);
        let preview = preview.clone();
        let (number, _) = value.split_once(' ').unwrap_or((&value, ""));
        let base = v_flex()
            .id(("summary-tile", tile as usize))
            .test_support()
            .role(Role::Button)
            .aria_label(SharedString::from(format!("{label} {number}")))
            .aria_selected(selected)
            .flex_1()
            .flex_basis(px(TILE_MIN))
            .min_w(px(TILE_MIN))
            .mx(px(TILE_MARGIN / 2.))
            .my_1()
            .rounded(px(super::widgets::TILE_RADIUS))
            .pressable(theme)
            .cursor_pointer()
            .on_click(move |_, window, cx| preview.update(cx, |p, cx| p.toggle(tile, window, cx)));
        let face = v_flex()
            .relative()
            .px_3p5()
            .py_2p5()
            .gap_1()
            .rounded(px(super::widgets::TILE_RADIUS))
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .child(
                h_flex()
                    .gap_1p5()
                    .child(div().flex_shrink_0().size(px(6.)).rounded(px(2.)).bg(if selected { accent } else { idle }))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD).text_color(selected_ink))
                            .when(!selected, |el| el.font_weight(FontWeight::MEDIUM).text_color(ink))
                            .child(label),
                    ),
            )
            .child(metric(&value, 21., theme.foreground, theme).font_features(tabular()));
        let cell = super::press::Surface::new(base, true, move |depth, lift| {
            face.top(px(depth - 2. * lift * (1. - depth)))
                .with_spring(("summary-selection", tile as usize), SpringAnimation::new(ui_spring()).to(if selected { 1_f32 } else { 0. }), move |el, v| {
                    el.bg(accent.opacity(0.09 * v.clamp(0., 1.)))
                })
        }).lift();
        elements.push(cell.into_any_element());
    }
    rows.push(h_flex().w_full().items_center().children(elements).into_any_element());
    v_flex().w_full().px(px(STRIP_PADDING / 2.)).py_0p5().children(rows).into_any_element()
}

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
