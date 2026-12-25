use app_state::core::groups::GroupOrder;
use app_state::core::{BAD_DELAY, FAIR_DELAY, Item};
use app_state::dashboard::{delay_spread, filter_nodes, fold_protocols, protocol_counts, protocol_summary, source_test_key};
use app_state::events::LogSource;
use app_state::profiles::Profile;
use app_state::subscription::SubscriptionInfo;
use app_state::{format, remote};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Div, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render, Role, ScrollHandle, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use helper_api::proto::CoreState;

use super::dashboard::{glyph, placeholder};
use super::details::{self, Details};
use super::profile_card::{Freshness, LEGEND_COLUMNS, Source, has_traffic, picked_source, protocol_shades, sources, standing_ink, standing_tone};
use super::picker::{Picker, PickerItem};
use super::proxies::{ORDERS, delay_text, match_count, search_field, test_button};
use super::runtime_dialog::runtime_config_button;
use super::widgets::{
    CHIP_RADIUS, Pressable, Segmented, TILE_RADIUS, TabStrip, TabStyle, accent_color, accent_well, alert_fill, bad_color, bad_ink, badge, center_tab, control_hover,
    control_press, fair_color, flag_text, flagged, good_color, hairline, icon_ink, inset_background, layer, quiet_button, quiet_ink, scroll_edges, secondary_ink, tabular, tooltip, untested_color,
};
use crate::assets::AppIcon;
use crate::model::Model;

const PAD: f32 = super::drawer::PADDING_X;
const CURRENT_HEIGHT: f32 = 60.;
const WELL: f32 = 38.;
const NODE_ROW: f32 = 34.;
const KIND_WIDTH: f32 = 84.;
const DELAY_WIDTH: f32 = 56.;
const STACK_HEIGHT: f32 = 8.;
const NO_DELAY: &str = "—";

pub fn open(model: Entity<Model>, source: Option<SharedString>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| ProfileDrawer::new(model, source, window, cx));
    super::drawer::open("配置", view, window, cx);
}

struct ProfileDrawer {
    model: Entity<Model>,
    source: Option<SharedString>,
    order: GroupOrder,
    search: Entity<InputState>,
    tabs: ScrollHandle,
    reveal: bool,
}

impl ProfileDrawer {
    fn new(model: Entity<Model>, source: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索节点").clean_on_escape());
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self { model, source, order: GroupOrder::Default, search, tabs: ScrollHandle::new(), reveal: true }
    }
}

impl Render for ProfileDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let m = self.model.read(cx);
        let Some(profile) = m.card_profile() else {
            window.defer(cx, super::drawer::close);
            return div().into_any_element();
        };
        let now = format::now_ms();
        let width = super::drawer::content_width(window);
        let updating = m.updates.is_updating(profile.id);
        let failure = m.updates.error(profile.id).filter(|_| !updating).map(|error| {
            failure_strip("profile-drawer-failure", format!("配置更新失败 · {}", format::hour_minute(error.at)), error.error.text(), LogSource::App, &self.model, theme).mx(px(PAD)).mt(px(8.))
        });
        let own = profile.remote().and_then(|r| r.subscription.as_ref());
        let body = (m.core_state() == Some(CoreState::Running)).then(|| {
            if std::mem::take(&mut self.reveal) {
                let index = picked_source(&sources(&m.runtime), self.source.as_ref(), own);
                cx.on_next_frame(window, move |this, _, cx| {
                    center_tab(&this.tabs, index);
                    cx.notify();
                });
            }
            self.sources(m, profile, now, theme, cx)
        });
        v_flex()
            .size_full()
            .child(
                div().id("profile-drawer").flex_1().min_h_0().overflow_y_scroll().child(
                    v_flex()
                        .pb(px(PAD))
                        .child(div().mx(px(PAD)).mt(px(14.)).w(px(width)).child(switcher(&self.model, m, profile, width, now, theme)))
                        .child(facts(&self.model, m, profile, updating, now, theme, cx))
                        .children(failure)
                        .children(own.filter(|sub| has_traffic(sub)).map(|sub| own_usage(sub, now, theme)))
                        .when_some(body, |el, body| el.child(div().mt(px(14.)).h(px(1.)).flex_shrink_0().bg(hairline(theme))).child(body)),
                ),
            )
            .into_any_element()
    }
}

impl ProfileDrawer {
    fn sources(&self, m: &Model, profile: &Profile, now: i64, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let sources = sources(&m.runtime);
        let own = profile.remote().and_then(|r| r.subscription.as_ref());
        let index = picked_source(&sources, self.source.as_ref(), own);
        let values: Vec<SharedString> = sources.iter().map(Source::value).collect();
        let tabs = TabStrip::new(
            "profile-drawer-sources",
            sources.iter().map(Source::label),
            index,
            TabStyle::Text,
            cx.listener(move |this, index: &usize, _, cx| {
                this.source = values.get(*index).cloned();
                this.reveal = true;
                cx.notify();
            }),
        )
        .marked(sources.iter().map(|s| matches!(s, Source::Provider(p) if p.error.is_some() && !p.updating)));
        let tabs = v_flex()
            .relative()
            .mt(px(12.))
            .child(tabs.scroll(&self.tabs).bleed(PAD))
            .child(scroll_edges(&self.tabs, PAD, theme.background));

        let source = &sources[index];
        let session = m.runtime.session;
        let (nodes, key, label, freshness, subscription, failure) = match source {
            Source::Provider(p) => (
                p.items.iter().collect::<Vec<&Item>>(),
                source_test_key(Some(&p.tag)),
                p.tag.clone(),
                Some(Freshness::Remote { updating: p.updating, at: p.updated_at }),
                p.subscription.as_ref().filter(|sub| has_traffic(sub)),
                p.error.as_ref().filter(|_| !p.updating).map(|error| failure_strip("profile-drawer-source-failure", "订阅源更新失败", error.clone(), LogSource::Helper, &self.model, theme)),
            ),
            Source::Static(nodes) => (
                nodes.clone(),
                source_test_key(None),
                source.label().to_string(),
                None,
                None,
                None,
            ),
        };

        let update = match source {
            Source::Provider(p) => {
                let (model, tag) = (self.model.clone(), p.tag.clone());
                Some(
                    quiet_button("profile-drawer-source-update", cx)
                        .label("更新")
                        .icon(Icon::new(AppIcon::Refresh))
                        .loading(p.updating)
                        .disabled(p.updating)
                        .on_click(move |_, _, cx| model.update(cx, |m, cx| m.update_provider(session, &tag, cx))),
                )
            }
            Source::Static(_) => None,
        };
        let testing = m.runtime.testing.contains_key(&key);
        let filtering = !self.search.read(cx).value().trim().is_empty();
        let test = (!nodes.is_empty()).then(|| {
            let (model, tags) = (self.model.clone(), nodes.iter().map(|n| n.tag.clone()).collect::<Vec<_>>());
            let label = label.clone();
            let text = if filtering { "当前来源全部测速" } else { "测速" };
            test_button("profile-drawer-test", text, SharedString::from(format!("{text} {label}")), testing, true, theme, move |cx| {
                model.update(cx, |m, cx| m.test_nodes(session, &key, &label, tags.clone(), cx))
            })
        });
        let bar = h_flex()
            .mx(px(PAD))
            .mt(px(10.))
            .gap_1()
            .child(div().flex_1().min_w_0().children(freshness.and_then(|f| f.status(now, theme))))
            .children(update)
            .children(test);

        let details = if nodes.is_empty() {
            placeholder("暂无节点", theme).py(px(28.)).into_any_element()
        } else {
            v_flex()
                .children(subscription.map(|sub| traffic_tile(sub, now, theme)))
                .child(nodes_tile(&nodes, theme))
                .child(self.node_list(&nodes, theme, cx))
                .into_any_element()
        };
        v_flex()
            .child(tabs)
            .child(bar)
            .children(failure.map(|f| f.mx(px(PAD)).mt(px(10.))))
            .child(details)
            .into_any_element()
    }

    fn node_list(&self, nodes: &[&Item], theme: &Theme, cx: &Context<Self>) -> Div {
        let query = self.search.read(cx).value();
        let shown = filter_nodes(nodes, &query, self.order);
        let order_ix = ORDERS.iter().position(|(o, _)| *o == self.order).unwrap_or(0);
        let sort = Segmented::new(
            "profile-drawer-sort",
            ORDERS.map(|(_, label)| label),
            order_ix,
            cx.listener(|this, index: &usize, _, cx| {
                this.order = ORDERS[*index].0;
                cx.notify();
            }),
        );
        let toolbar = h_flex()
            .px(px(PAD))
            .pt(px(14.))
            .pb(px(8.))
            .gap_2()
            .child(div().flex_1().min_w_0().child(search_field(&self.search, cx).aria_label("搜索节点")))
            .when(!query.trim().is_empty(), |el| el.child(match_count(shown.len(), nodes.len(), theme)))
            .child(sort);
        let rows = if shown.is_empty() {
            div().py_3().text_center().text_xs().text_color(theme.muted_foreground).child("没有符合条件的节点").into_any_element()
        } else {
            v_flex()
                .id("profile-drawer-nodes")
                .role(Role::List)
                .aria_label("节点")
                .children(shown.into_iter().enumerate().map(|(i, node)| node_row(i, node, theme)))
                .into_any_element()
        };
        v_flex().child(toolbar).child(div().px(px(PAD - 8.)).child(rows))
    }
}

fn failure_strip(id: &'static str, title: impl Into<SharedString>, error: impl Into<SharedString>, logs: LogSource, model: &Entity<Model>, theme: &Theme) -> Stateful<Div> {
    let (title, error): (SharedString, SharedString) = (title.into(), error.into());
    let line = error.split_whitespace().collect::<Vec<_>>().join(" ");
    let details = Details { title: title.clone(), reason: error.clone(), log: None, logs: Some(logs) };
    let model = model.clone();
    let hover = layer(alert_fill(bad_color()), control_hover(theme));
    super::widgets::tile(theme)
        .id(id)
        .role(Role::Button)
        .pressable(theme)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .tooltip(tooltip(error.clone()))
        .on_click(move |_, window, cx| details::open(model.clone(), details.clone(), window, cx))
        .aria_label(title.clone())
        .aria_description(error.clone())
        .bg(alert_fill(bad_color()))
        .border_1()
        .border_color(bad_color().opacity(if theme.is_dark() { 0.28 } else { 0.20 }))
        .flex_shrink_0()
        .h(px(28.))
        .px(px(11.))
        .flex()
        .items_center()
        .gap_2()
        .child(glyph(AppIcon::Warning, 13., bad_color()))
        .child(div().flex_shrink_0().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(bad_ink(theme)).child(title))
        .child(div().flex_1().min_w_0().text_size(px(11.)).text_color(secondary_ink(theme)).truncate().child(line))
}

fn place(profile: &Profile) -> String {
    let kind = format::profile_kind(profile);
    match profile.remote() {
        Some(remote) => match remote::name_from_url(&remote.url) {
            Some(host) => format!("{kind} · {host}"),
            None => kind.to_owned(),
        },
        None if profile.builtin => format!("{kind} · 只读"),
        None => match profile.file_metadata {
            Some(file) => format!("{kind} · {}", format::bytes(file.size)),
            None => kind.to_owned(),
        },
    }
}

fn well(profile: &Profile, theme: &Theme) -> Div {
    match profile.remote() {
        Some(_) => accent_well(AppIcon::Cloud, WELL, theme),
        None => badge(if profile.builtin { AppIcon::Lock } else { AppIcon::LocalProfile }, icon_ink(theme), WELL, theme)
            .bg(theme.background)
            .border_1()
            .border_color(hairline(theme)),
    }
}

fn switcher(model: &Entity<Model>, m: &Model, shown: &Profile, width: f32, now: i64, theme: &Theme) -> Picker {
    let well = well(shown, theme);
    let (name, place) = (SharedString::from(shown.name.clone()), place(shown));
    let model = model.clone();
    Picker::new(
        "profile-drawer-switch",
        move |open, cx| {
            let theme = cx.theme();
            let fill = inset_background(theme);
            let (hover, press) = (layer(fill, control_hover(theme)), layer(fill, control_press(theme)));
            h_flex()
                .id("profile-drawer-current")
                .role(Role::ComboBox)
                .aria_label("配置")
                .w_full()
                .h(px(CURRENT_HEIGHT))
                .pl(px(10.))
                .pr(px(12.))
                .gap_3()
                .rounded(px(TILE_RADIUS))
                .bg(if open { press } else { fill })
                .pressable(theme)
                .cursor_pointer()
                .when(!open, |el| el.hover(move |s| s.bg(hover)).active(move |s| s.bg(press)))
                .child(well)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.))
                        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).truncate().child(flag_text(&name)))
                        .child(div().text_size(px(12.)).text_color(theme.muted_foreground).truncate().child(place)),
                )
                .child(div().flex_shrink_0().text_color(icon_ink(theme)).child(Icon::new(AppIcon::CaretUpDown).size(px(14.))))
                .into_any_element()
        },
        move |value, window, cx| {
            if let Ok(id) = value.parse() {
                super::request_switch_profile(&model, id, window, cx);
            }
        },
    )
    .width(px(width))
    .selected(Some(m.selected_profile_id().to_string()))
    .items(m.list.iter().map(|p| option(m, p, now, theme)))
}

fn option(m: &Model, profile: &Profile, now: i64, theme: &Theme) -> PickerItem {
    let mut detail = vec![format::profile_kind(profile).to_owned()];
    match profile.remote() {
        Some(remote) => detail.push(format::updated_ago(now - remote.last_updated)),
        None if profile.builtin => detail.push("只读".to_owned()),
        None => {}
    }
    let item = PickerItem::new(profile.id.to_string()).label(profile.name.clone()).detail(detail.join(" · "));
    let lines = remote::usage_lines(profile, m.provider_usages.get(profile.id));
    match remote::usage_brief(&lines) {
        Some((_, sub, _)) => item.trailing(format::subscription_brief(sub, now), standing_ink(sub.standing(now), theme)),
        None => item,
    }
}

#[allow(clippy::too_many_arguments)]
fn facts(model: &Entity<Model>, m: &Model, profile: &Profile, updating: bool, now: i64, theme: &Theme, cx: &App) -> Div {
    let freshness = match profile.remote() {
        Some(r) => Freshness::Remote { updating, at: Some(r.last_updated) },
        None => Freshness::Local(profile.file_metadata),
    };
    let counts = m.digests.get(&profile.id).and_then(|d| d.summary.as_ref().ok()).map(|summary| {
        [summary.outbounds.map(|n| format!("出站 {n}")), summary.route.map(|n| format!("规则 {n}"))].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    });
    let runtime = (m.core_state() == Some(CoreState::Running)).then(|| runtime_config_button("profile-drawer-runtime-config", model, cx).label("运行配置"));
    let update = profile.remote().is_some().then(|| {
        let (model, id) = (model.clone(), profile.id);
        quiet_button("profile-drawer-update", cx)
            .label("更新配置")
            .icon(Icon::new(AppIcon::Refresh))
            .loading(updating)
            .disabled(updating)
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.update_remote(id, cx)))
    });
    let status = freshness.status(now, theme);
    let counts = counts.filter(|c| !c.is_empty()).map(|c| if status.is_some() { format!(" · {c}") } else { c });
    h_flex()
        .mx(px(PAD))
        .mt(px(8.))
        .min_h(px(26.))
        .gap(px(6.))
        .text_size(px(12.))
        .font_features(tabular())
        .text_color(theme.muted_foreground)
        .child(h_flex().flex_1().min_w_0().children(status).child(div().min_w_0().truncate().children(counts)))
        .children(runtime)
        .children(update)
}

fn track(theme: &Theme) -> Hsla {
    theme.foreground.opacity(if theme.is_dark() { 0.10 } else { 0.08 })
}

fn own_usage(sub: &SubscriptionInfo, now: i64, theme: &Theme) -> Stateful<Div> {
    let standing = sub.standing(now);
    let meter = match sub.fraction() {
        Some(fraction) => div()
            .flex_1()
            .h(px(4.))
            .rounded_full()
            .bg(track(theme))
            .child(div().h_full().rounded_full().w(relative(fraction)).bg(standing_tone(sub.traffic_standing()).unwrap_or(accent_color()))),
        None => div().flex_1(),
    };
    h_flex()
        .id("profile-drawer-own-usage")
        .role(Role::Group)
        .aria_label("配置流量")
        .mx(px(PAD))
        .mt(px(6.))
        .gap(px(10.))
        .text_size(px(12.))
        .child(div().flex_shrink_0().text_color(quiet_ink(theme)).child("配置流量"))
        .child(meter)
        .child(div().flex_shrink_0().font_features(tabular()).text_color(standing_ink(standing, theme).unwrap_or(super::widgets::secondary_ink(theme))).child(format::subscription_facts(sub, now)))
}

fn tile(theme: &Theme) -> Div {
    v_flex().mx(px(PAD)).mt(px(10.)).px(px(14.)).pt(px(13.)).pb(px(12.)).rounded(px(TILE_RADIUS)).bg(inset_background(theme)).font_features(tabular())
}

fn caption(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div().text_size(px(11.5)).text_color(theme.muted_foreground).child(text.into())
}

fn direction(icon: AppIcon, bytes: u64, theme: &Theme) -> Div {
    let muted = theme.muted_foreground;
    h_flex().gap(px(3.)).text_size(px(11.5)).text_color(muted).child(div().text_color(muted).child(Icon::new(icon).size(px(11.)))).child(format::bytes(bytes))
}

fn traffic_tile(sub: &SubscriptionInfo, now: i64, theme: &Theme) -> Stateful<Div> {
    let muted = theme.muted_foreground;
    let fraction = sub.fraction();
    let standing = sub.traffic_standing();
    let (used, rest) = match fraction {
        Some(_) => {
            let usage = format::quota(sub.used(), sub.quota_bytes);
            let (number, rest) = usage.split_once(' ').unwrap_or((usage.as_str(), ""));
            (number.to_owned(), rest.to_owned())
        }
        None => {
            let used = format::bytes(sub.used());
            let (number, unit) = used.split_once(' ').unwrap_or((used.as_str(), ""));
            (number.to_owned(), format!("{unit} / 不限"))
        }
    };
    let side = match fraction {
        Some(fraction) => v_flex()
            .flex_shrink_0()
            .items_end()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(15.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(standing_ink(standing, theme).unwrap_or(super::widgets::accent_ink(theme)))
                    .child(format!("{:.1}%", fraction * 100.)),
            )
            .child(caption(format!("剩余 {}", format::bytes(sub.quota_bytes.saturating_sub(sub.used()))), theme)),
        None => v_flex().flex_shrink_0().items_end().gap(px(4.)).child(direction(AppIcon::ArrowUp, sub.upload, theme)).child(direction(AppIcon::ArrowDown, sub.download, theme)),
    };
    let numbers = h_flex()
        .items_end()
        .justify_between()
        .gap_3()
        .child(
            v_flex().min_w_0().gap(px(2.)).child(caption("已用流量", theme)).child(
                h_flex()
                    .items_baseline()
                    .gap(px(4.))
                    .child(div().text_size(px(22.)).line_height(px(26.)).font_weight(FontWeight::BOLD).child(used))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(muted).child(rest)),
            ),
        )
        .child(side);
    let meter = fraction.map(|fraction| {
        div()
            .mt(px(10.))
            .h(px(6.))
            .rounded_full()
            .bg(track(theme))
            .child(div().h_full().rounded_full().w(relative(fraction)).bg(standing_tone(standing).unwrap_or(accent_color())))
    });
    let expiry = sub.expire_time_ms.map(|at| {
        let left = match format::days_left(now, at) {
            0 => "已到期".to_owned(),
            days => format!("{days} 天"),
        };
        h_flex()
            .flex_shrink_0()
            .gap(px(4.))
            .child(format!("{} 到期 ·", format::date(at)))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(standing_ink(sub.expiry_standing(now), theme).unwrap_or(theme.foreground)).child(left))
    });
    let footer = (fraction.is_some() || expiry.is_some()).then(|| {
        h_flex()
            .mt(px(9.))
            .gap(px(14.))
            .text_size(px(11.5))
            .text_color(quiet_ink(theme))
            .when(fraction.is_some(), |el| el.child(direction(AppIcon::ArrowUp, sub.upload, theme)).child(direction(AppIcon::ArrowDown, sub.download, theme)))
            .child(div().flex_1())
            .children(expiry)
    });
    tile(theme).id("profile-drawer-traffic").role(Role::Group).aria_label("流量").child(numbers).children(meter).children(footer)
}

fn stack(parts: impl IntoIterator<Item = (usize, Hsla)>) -> Div {
    h_flex().mt(px(7.)).h(px(STACK_HEIGHT)).gap(px(3.)).children(parts.into_iter().filter(|(n, _)| *n > 0).map(|(n, color)| {
        let mut segment = div().h_full().min_w(px(6.)).rounded(px(CHIP_RADIUS / 2.)).bg(color);
        segment.style().flex_grow = Some(n as f32);
        segment.style().flex_basis = Some(relative(0.).into());
        segment
    }))
}

fn legend(entries: impl IntoIterator<Item = (String, usize, Hsla)>, theme: &Theme) -> Div {
    h_flex().mt(px(7.)).flex_wrap().gap_x(px(14.)).gap_y(px(4.)).text_size(px(11.5)).text_color(quiet_ink(theme)).children(entries.into_iter().map(|(name, n, color)| {
        h_flex()
            .gap(px(5.))
            .whitespace_nowrap()
            .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(color))
            .child(name)
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).child(n.to_string()))
    }))
}

fn subrow(label: &'static str, aux: impl Into<SharedString>, theme: &Theme) -> Div {
    h_flex()
        .mt(px(12.))
        .justify_between()
        .text_size(px(11.5))
        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(super::widgets::secondary_ink(theme)).child(label))
        .child(div().text_color(theme.muted_foreground).child(aux.into()))
}

fn nodes_tile(nodes: &[&Item], theme: &Theme) -> Stateful<Div> {
    let counts = fold_protocols(protocol_counts(nodes.iter().copied()), LEGEND_COLUMNS);
    let shades = protocol_shades(theme);
    let protocols = counts.iter().zip(shades).map(|((name, n), color)| (name.clone(), *n, color));
    let spread = delay_spread(nodes.iter().copied());
    let delays = [
        (format!("< {FAIR_DELAY} ms"), spread.good, good_color()),
        (format!("< {BAD_DELAY} ms"), spread.fair, fair_color()),
        (format!("≥ {BAD_DELAY} ms"), spread.bad, bad_color()),
        (NO_DELAY.to_owned(), spread.missing, untested_color(theme)),
    ];
    let delay_rows = match spread.median {
        Some(median) => v_flex()
            .child(subrow("延迟", format!("中位 {}", format::delay(median)), theme))
            .child(stack(delays.iter().map(|(_, n, color)| (*n, *color))))
            .child(legend(delays, theme)),
        None => v_flex().child(subrow("延迟", NO_DELAY, theme)),
    };
    tile(theme)
        .id("profile-drawer-node-stats")
        .role(Role::Group)
        .aria_label("节点")
        .child(
            h_flex()
                .items_baseline()
                .gap(px(4.))
                .child(div().text_size(px(22.)).line_height(px(26.)).font_weight(FontWeight::BOLD).child(nodes.len().to_string()))
                .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child("个节点")),
        )
        .child(subrow("协议", protocol_summary(nodes.iter().copied()), theme))
        .child(stack(protocols.clone().map(|(_, n, color)| (n, color))))
        .child(legend(protocols, theme))
        .child(delay_rows)
}

fn node_row(index: usize, node: &Item, theme: &Theme) -> impl IntoElement {
    h_flex()
        .id(("profile-drawer-node", index))
        .role(Role::ListItem)
        .aria_label(SharedString::from(node.tag.clone()))
        .h(px(NODE_ROW))
        .px_2()
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(px(10.))
                .child(flagged(&node.tag, 14.).flex_1().text_size(px(13.)).font_weight(FontWeight::MEDIUM))
                .child(div().w(px(KIND_WIDTH)).flex_shrink_0().truncate().text_size(px(11.)).text_color(theme.muted_foreground).child(format::outbound_kind(&node.kind)))
                .child(div().w(px(DELAY_WIDTH)).flex_shrink_0().flex().justify_end().child(delay_text(node.delay, theme))),
        )
}
