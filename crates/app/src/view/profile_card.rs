use app_state::core::{Item, Provider, SessionId, Snapshot};
use app_state::dashboard::{CARD_GAP, CARD_HEADER, CARD_PAD, fold_protocols, protocol_counts};
use app_state::format;
use app_state::profiles::{FileMetadata, Profile};
use app_state::subscription::{Standing, SubscriptionInfo};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable, Theme, h_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, Div, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, div, px, relative,
};
use helper_api::proto::CoreState;

use super::look::LOOK;
use super::MainView;
use super::dashboard::{Ruler, glyph, note, number, panel, placeholder, shares};
use super::details::{self, Details, LogSource};
use super::picker::{Picker, PickerItem};
use super::widgets::{
    CHIP_RADIUS, CONTROL_RADIUS, ObservedDiv, Pressable, TabStrip, TabStyle, accent_color, accent_ink, bad_color, bad_ink, control_hover, control_press, down_color, fair_color, fair_ink,
    icon_ink, middle_text, node_background, quiet_button, secondary_ink, tooltip, up_color,
};
use crate::assets::AppIcon;
use crate::model::Model;

pub(super) const LEGEND_COLUMNS: usize = 4;
const PROTOCOL_SHADES: [u32; LEGEND_COLUMNS] = [0x497ce0, 0x87a8ed, 0xb2c9f6, 0xd9e5fc];
const PROTOCOL_DARK_SHADES: [u32; LEGEND_COLUMNS] = [0x487ac9, 0x5b8cd9, 0x83acef, 0xb3ccf8];
const STATIC: &str = "\u{0}static";
const STATIC_NAME: &str = "静态节点";
const SOURCE_ROW: f32 = 26.;
const BAR: f32 = 6.;
const STATUS_WIDTH: f32 = 88.;
const KIND_FROM: f32 = 400.;
const LEGEND_GAP: f32 = 14.;
const LEGEND_DOT: f32 = 7.;
const LEGEND_SPACE: f32 = 5.;

pub(super) fn standing_tone(standing: Standing) -> Option<Hsla> {
    match standing {
        Standing::Fine => None,
        Standing::Low => Some(fair_color()),
        Standing::Out => Some(bad_color()),
    }
}

pub(super) fn standing_ink(standing: Standing, theme: &Theme) -> Option<Hsla> {
    match standing {
        Standing::Fine => None,
        Standing::Low => Some(fair_ink(theme)),
        Standing::Out => Some(bad_ink(theme)),
    }
}

pub(super) enum Source<'a> {
    Provider(&'a Provider),
    Static(Vec<&'a Item>),
}

pub(super) fn sources(runtime: &Snapshot) -> Vec<Source<'_>> {
    let statics = runtime.static_nodes();
    let mut sources: Vec<Source> = runtime.providers.iter().map(Source::Provider).collect();
    if !statics.is_empty() || sources.is_empty() {
        sources.push(Source::Static(statics));
    }
    sources
}

pub(super) fn picked_source(sources: &[Source], picked: Option<&SharedString>, own: Option<&SubscriptionInfo>) -> usize {
    let metered = |source: &Source| {
        let subscription = match source {
            Source::Provider(p) => p.subscription.as_ref(),
            Source::Static(_) => own,
        };
        subscription.is_some_and(has_traffic)
    };
    picked
        .and_then(|v| sources.iter().position(|s| s.value() == *v))
        .unwrap_or_else(|| sources.iter().position(metered).unwrap_or(0))
}

impl Source<'_> {
    pub(super) fn value(&self) -> SharedString {
        match self {
            Source::Provider(p) => p.tag.clone().into(),
            Source::Static(_) => STATIC.into(),
        }
    }

    pub(super) fn label(&self) -> SharedString {
        match self {
            Source::Provider(p) => p.tag.clone().into(),
            Source::Static(_) => STATIC_NAME.into(),
        }
    }
}

pub(super) enum Freshness {
    Remote { updating: bool, at: Option<i64> },
    Local(Option<FileMetadata>),
}

impl Freshness {
    pub(super) fn status(&self, now: i64, theme: &Theme) -> Option<Div> {
        let quiet = |text: String| div().flex_shrink_0().text_size(px(12.)).text_color(theme.muted_foreground).child(text);
        match self {
            Freshness::Remote { updating: true, .. } => {
                Some(div().flex_shrink_0().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(accent_ink(theme)).child("正在更新"))
            }
            Freshness::Remote { at, .. } => at.map(|at| quiet(format::updated_ago(now - at))),
            Freshness::Local(file) => file.and_then(|f| f.modified).map(|at| quiet(format!("{}修改", format::ago(now - at)))),
        }
    }
}

fn inline_sources(widths: impl ExactSizeIterator<Item = f32>, available: f32) -> bool {
    let count = widths.len();
    (2..=3).contains(&count) && widths.sum::<f32>() + 18. * count as f32 + 4. * (count - 1) as f32 <= available
}

fn source_selector(sources: &[Source], index: usize, available: f32, ruler: &Ruler, theme: &Theme, cx: &Context<MainView>) -> AnyElement {
    let selected = &sources[index];
    let label = selected.label();
    if sources.len() == 1 {
        return name("dashboard-source", &label, FontWeight::NORMAL, available, ruler).into_any_element();
    }
    let widths = sources.iter().map(|s| ruler.widest([s.label()], 12., FontWeight::SEMIBOLD));
    if inline_sources(widths, available) {
        let values: Vec<_> = sources.iter().map(Source::value).collect();
        return TabStrip::new(
            "dashboard-sources",
            sources.iter().map(Source::label),
            index,
            TabStyle::Soft,
            cx.listener(move |this, index: &usize, _, cx| {
                this.provider = Some(values[*index].clone());
                cx.notify();
            }),
        )
        .into_any_element();
    }
    let theme = theme.clone();
    Picker::new(
        "dashboard-source-picker",
        move |_, _| {
            let ink = secondary_ink(&theme);
            h_flex()
                .id("dashboard-source-switch")
                .role(Role::ComboBox)
                .aria_label(SharedString::from(format!("节点来源 {label}")))
                .pressable(&theme)
                .cursor(LOOK.control_cursor)
                .max_w(px(available))
                .h(px(26.))
                .px(px(9.))
                .gap_1()
                .rounded(px(CHIP_RADIUS))
                .bg(node_background(&theme))
                .text_color(ink)
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().min_w_0().child(middle_text(label.clone())))
                .child(glyph(AppIcon::CaretDown, 13., ink))
                .into_any_element()
        },
        cx.listener(|this, value: &SharedString, _, cx| {
            this.provider = Some(value.clone());
            cx.notify();
        }),
    )
    .selected(Some(selected.value()))
    .items(sources.iter().map(|source| {
        let item = PickerItem::new(source.value()).label(source.label());
        if matches!(source, Source::Static(_)) { item.apart() } else { item }
    }))
    .into_any_element()
}

fn name(id: &'static str, text: &SharedString, weight: FontWeight, available: f32, ruler: &Ruler) -> Stateful<Div> {
    let cut = ruler.widest([text], 13., weight) > available;
    div()
        .id(id)
        .min_w_0()
        .text_size(px(13.))
        .font_weight(weight)
        .when(cut, |el| el.tooltip(tooltip(text.clone())))
        .child(middle_text(text.clone()))
}

fn failed(id: &'static str, title: String, error: SharedString, logs: LogSource, theme: &Theme) -> ObservedDiv {
    let hover = control_hover(theme);
    let details = Details { title: title.clone().into(), reason: error.clone(), log: None, logs: Some(logs) };
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(title)
        .aria_description(error.clone())
        .flex_shrink_0()
        .h(px(22.))
        .px(px(6.))
        .mr(px(-6.))
        .gap(px(4.))
        .rounded(px(CHIP_RADIUS))
        .text_size(px(12.))
        .text_color(bad_ink(theme))
        .pressable(theme)
        .cursor(LOOK.control_cursor)
        .hover(move |s| s.bg(hover))
        .tooltip(tooltip(error))
        .on_click(move |_, window, cx| details::open(details.clone(), window, cx))
        .child(glyph(AppIcon::Warning, 12., bad_color()))
        .child("更新失败")
}

#[allow(clippy::too_many_arguments)]
pub(super) fn card(
    model: &Entity<Model>,
    m: &Model,
    profile: &Profile,
    picked: Option<&SharedString>,
    width: f32,
    ruler: &Ruler,
    theme: &Theme,
    cx: &Context<MainView>,
) -> Stateful<Div> {
    let now = format::now_ms();
    let inner = width - 2. * CARD_PAD;
    let remote = profile.remote();
    let updating = m.updates.is_updating(profile.id);
    let error = m.updates.error(profile.id).filter(|_| !updating);
    let freshness = match remote {
        Some(r) => Freshness::Remote { updating, at: Some(r.last_updated) },
        None => Freshness::Local(profile.file_metadata),
    };
    let status = match error {
        Some(error) => Some(
            failed("dashboard-profile-failure", format!("配置更新失败 · {}", format::hour_minute(error.at)), error.error.text().into(), LogSource::App, theme).into_any_element(),
        ),
        None => freshness.status(now, theme).map(IntoElement::into_any_element),
    };
    let icon = match remote {
        Some(_) => AppIcon::Cloud,
        None if profile.builtin => AppIcon::Lock,
        None => AppIcon::LocalProfile,
    };
    let kind = (width >= KIND_FROM).then(|| format!("{}配置", format::profile_kind(profile)));
    let kind_width = kind.as_ref().map_or(0., |kind| ruler.widest([kind], 12., FontWeight::NORMAL) + CARD_GAP);
    let open = {
        let (model, picked) = (model.clone(), picked.cloned());
        quiet_button("open-profile-drawer", cx)
            .accessibility_label("配置详情")
            .xsmall()
            .mr(px(-4.))
            .icon(Icon::new(AppIcon::CaretRight))
            .on_click(move |_, window, cx| super::profile_drawer::open(model.clone(), picked.clone(), window, cx))
    };
    let title = SharedString::from(profile.name.clone());
    let header = h_flex()
        .h(px(CARD_HEADER))
        .flex_shrink_0()
        .gap(px(CARD_GAP))
        .child(glyph(icon, 15., icon_ink(theme)))
        .child(name("dashboard-profile-name", &title, FontWeight::SEMIBOLD, inner - 15. - kind_width - STATUS_WIDTH - 22. - 4. * CARD_GAP, ruler))
        .children(kind.map(|kind| note(kind, theme).flex_shrink_0()))
        .child(div().flex_1())
        .children(status)
        .child(open);
    let card = panel("profile-card", "配置", theme).gap(px(2.)).child(header);
    if m.core_state() != Some(CoreState::Running) {
        let (state, _) = app_state::helper::status_line(&m.connection);
        return card.child(placeholder(state, theme));
    }

    let sources = sources(&m.runtime);
    let own = remote.and_then(|r| r.subscription.as_ref());
    let index = picked_source(&sources, picked, own);
    let (subscription, nodes): (_, Vec<&Item>) = match &sources[index] {
        Source::Provider(p) => (p.subscription.as_ref(), p.items.iter().collect()),
        Source::Static(nodes) => (own, nodes.clone()),
    };
    let row = (!m.runtime.providers.is_empty()).then(|| {
        let (status, refresh) = match &sources[index] {
            Source::Provider(p) => {
                let status = match p.error.as_ref().filter(|_| !p.updating) {
                    Some(error) => Some(failed("dashboard-provider-failure", "订阅源更新失败".into(), error.clone().into(), LogSource::Core, theme).into_any_element()),
                    None => Freshness::Remote { updating: p.updating, at: p.updated_at }.status(now, theme).map(IntoElement::into_any_element),
                };
                (status, Some(refresh_button(model, m.runtime.session, p, theme)))
            }
            Source::Static(_) => (None, None),
        };
        h_flex()
            .flex_shrink_0()
            .h(px(SOURCE_ROW))
            .gap(px(CARD_GAP))
            .child(h_flex().flex_1().min_w_0().child(source_selector(&sources, index, inner - STATUS_WIDTH - SOURCE_ROW - 2. * CARD_GAP, ruler, theme, cx)))
            .children(status)
            .children(refresh)
    });
    card.children(row).child(div().flex_1()).children(facts(subscription, &nodes, inner, now, ruler, theme))
}

fn facts(sub: Option<&SubscriptionInfo>, nodes: &[&Item], inner: f32, now: i64, ruler: &Ruler, theme: &Theme) -> Vec<Div> {
    let count = format!("{} 个节点", nodes.len());
    let expiry = sub.and_then(|sub| {
        let at = sub.expire_time_ms?;
        let standing = sub.expiry_standing(now);
        let left = format::remaining(now, at);
        let text = if standing == Standing::Out { format!("{left} · {}", format::date(at)) } else { format!("{left} · {} 到期", format::date(at)) };
        Some(note(text, theme).when_some(standing_ink(standing, theme), |el, ink| el.text_color(ink)))
    });
    let headline = |figure: &str, aside: Option<Div>| h_flex().flex_shrink_0().items_baseline().justify_between().gap(px(CARD_GAP)).child(number(figure, 22., theme)).children(aside);
    let foot = || h_flex().flex_shrink_0().h(px(16.)).mt(px(6.)).justify_between().gap(px(LEGEND_GAP));
    let Some(sub) = sub.filter(|sub| has_traffic(sub)) else {
        let shades = protocol_shades(theme);
        let counts = legend(nodes, inner, ruler);
        let alone = counts.len() == 1;
        let entries = counts.iter().zip(shades).map(|((name, n), color)| entry(name.clone(), (!alone).then(|| n.to_string()), color, theme));
        let legend = foot().justify_start().children(entries);
        if nodes.is_empty() {
            return vec![headline(&count, expiry), foot()];
        }
        return vec![headline(&count, expiry), track(theme).child(shares(counts.iter().zip(shades).map(|((_, n), color)| (*n as f32, color)).collect())), legend];
    };
    if let Some(fraction) = sub.fraction() {
        let standing = sub.traffic_standing();
        let left = note(format!("剩余 {}", format::bytes(sub.quota_bytes.saturating_sub(sub.used()))), theme).when_some(standing_ink(standing, theme), |el, ink| el.text_color(ink));
        let bar = track(theme).child(div().h_full().rounded_full().w(relative(fraction)).bg(standing_tone(standing).unwrap_or(accent_color())));
        let foot = foot().child(expiry.unwrap_or_else(|| note(format!("已用 {:.1}%", fraction * 100.), theme))).child(note(count, theme).flex_shrink_0());
        return vec![headline(&format::quota(sub.used(), sub.quota_bytes), Some(left)), bar, foot];
    }
    let (down, up) = (down_color(), up_color(theme));
    let directions = h_flex()
        .gap(px(LEGEND_GAP))
        .child(entry("下载".into(), Some(format::bytes(sub.download)), down, theme))
        .child(entry("上传".into(), Some(format::bytes(sub.upload)), up, theme));
    vec![
        headline(&format!("{} / 不限", format::bytes(sub.used())), expiry),
        track(theme).child(shares(vec![(sub.download as f32, down), (sub.upload as f32, up)])),
        foot().child(directions).child(note(count, theme).flex_shrink_0()),
    ]
}

fn track(theme: &Theme) -> Div {
    div().flex_shrink_0().h(px(BAR)).mt(px(6.)).rounded_full().bg(node_background(theme))
}

fn entry(name: String, value: Option<String>, color: Hsla, theme: &Theme) -> Div {
    h_flex()
        .flex_shrink_0()
        .gap(px(LEGEND_SPACE))
        .child(div().flex_shrink_0().size(px(LEGEND_DOT)).rounded_full().bg(color))
        .child(note(name, theme))
        .children(value.map(|value| note(value, theme).text_color(theme.foreground)))
}

fn legend(nodes: &[&Item], inner: f32, ruler: &Ruler) -> Vec<(String, usize)> {
    let counts = protocol_counts(nodes.iter().copied());
    (2..=LEGEND_COLUMNS)
        .rev()
        .map(|limit| fold_protocols(counts.clone(), limit))
        .find(|counts| {
            let entries = counts.iter().map(|(name, n)| LEGEND_DOT + 2. * LEGEND_SPACE + ruler.widest([name], 12., FontWeight::NORMAL) + ruler.widest([n.to_string()], 12., FontWeight::NORMAL));
            entries.sum::<f32>() + LEGEND_GAP * counts.len().saturating_sub(1) as f32 <= inner
        })
        .unwrap_or_else(|| fold_protocols(counts, 1))
}

fn refresh_button(model: &Entity<Model>, session: Option<SessionId>, provider: &Provider, theme: &Theme) -> ObservedDiv {
    let hover = control_hover(theme);
    let press = control_press(theme);
    let el = div()
        .id("dashboard-provider-update")
        .test_support()
        .role(Role::Button)
        .aria_label("更新订阅源")
        .flex_shrink_0()
        .size(px(SOURCE_ROW))
        .mr(px(-6.))
        .rounded(px(CONTROL_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .text_color(icon_ink(theme));
    if provider.updating {
        return el.child(Spinner::new().color(accent_color()).with_size(px(13.)));
    }
    let (model, tag) = (model.clone(), provider.tag.clone());
    el.pressable(theme)
        .cursor(LOOK.control_cursor)
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(press))
        .child(Icon::new(AppIcon::Refresh).size(px(13.5)))
        .on_click(move |_, _, cx| model.update(cx, |m, cx| m.update_provider(session, &tag, cx)))
}

pub(super) fn has_traffic(sub: &SubscriptionInfo) -> bool {
    sub.quota_bytes > 0 || sub.used() > 0
}

pub(super) fn protocol_shades(theme: &Theme) -> [Hsla; LEGEND_COLUMNS] {
    if theme.is_dark() { PROTOCOL_DARK_SHADES } else { PROTOCOL_SHADES }.map(|hex| gpui_kit::rgb(hex).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_tabs_fit_short_names_and_collapse_long_or_many_sources() {
        assert!(inline_sources([36., 48., 48.].into_iter(), 220.));
        assert!(!inline_sources([36., 48., 48.].into_iter(), 160.));
        assert!(!inline_sources([36., 240.].into_iter(), 220.));
        assert!(!inline_sources([24.; 4].into_iter(), 400.));
    }

    #[test]
    fn mixed_sources_keep_the_explicit_selection_over_the_metered_default() {
        let provider = Provider {
            tag: "主订阅".into(),
            updated_at: None,
            updating: false,
            error: None,
            subscription: Some(SubscriptionInfo { upload: 0, download: 0, quota_bytes: 500, expire_time_ms: None }),
            items: vec![],
        };
        let sources = [Source::Provider(&provider), Source::Static(vec![])];
        assert_eq!(picked_source(&sources, None, None), 0);
        assert_eq!(picked_source(&sources, Some(&sources[1].value()), None), 1);
        assert_eq!(picked_source(&sources, Some(&sources[0].value()), None), 0);
    }
}
