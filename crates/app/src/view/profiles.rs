use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use app_state::format;
use app_state::profiles::{DEFAULT_ID, Profile, ProfileId, ReorderPosition};
use app_state::remote::{self, UsageLine, UsageOrigin};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Theme, h_flex, v_flex};
use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, AppContext, BoxShadow, Context, Div, Entity, ExternalPaths, FocusHandle, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, RenderOnce, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};

use super::dashboard::{standing_ink, standing_tone};
use super::preview::{PreviewView, problem, unreadable};
use super::profile_dialogs::{confirm_remove, open_content, open_edit, open_new};
use super::runtime_dialog::runtime_config_button;
use super::summary::{check_capsule, strip};
use super::widgets::RaisedButton as _;
use super::widgets::{
    CHIP_RADIUS, CONTROL_HEIGHT, middle_text, ObservedDiv, Pressable, TILE_RADIUS, accent_color, accent_well, action_button, card, control_hover, control_press, hairline, icon_well, measure, quiet_button, tooltip,
};
use crate::assets::AppIcon;
use crate::model::Model;
use helper_api::proto::CoreState;

const ICON: f32 = 40.;
const ROW_HEIGHT: f32 = 52.;
const ROW_ICON: f32 = 28.;
const ROW_NAME_MIN: f32 = 120.;
const ROW_KIND_WIDTH: f32 = 26.;
const TEXT_INSET: f32 = 12. + ROW_ICON + 12.;

#[derive(Default)]
pub struct RowFocus(RefCell<HashMap<ProfileId, (FocusHandle, FocusHandle)>>);

#[derive(Clone, Copy, Default)]
struct Keyboard {
    within: bool,
    on_pick: bool,
}

impl RowFocus {
    fn handles(&self, listed: &[&Profile], cx: &App) -> Vec<(FocusHandle, FocusHandle)> {
        let mut handles = self.0.borrow_mut();
        handles.retain(|id, _| listed.iter().any(|p| p.id == *id));
        listed
            .iter()
            .map(|p| handles.entry(p.id).or_insert_with(|| (cx.focus_handle(), cx.focus_handle().tab_stop(true))).clone())
            .collect()
    }
}

fn hero_well(profile: &Profile, theme: &Theme) -> gpui_kit::Div {
    match profile.remote() {
        Some(_) => accent_well(AppIcon::CloudFill, ICON, theme),
        None if profile.builtin => icon_well(AppIcon::CoreActive, ICON, theme),
        None => accent_well(AppIcon::ProfilesActive, ICON, theme),
    }
}

fn row_icon(profile: &Profile) -> AppIcon {
    match profile.remote() {
        Some(_) => AppIcon::Cloud,
        None if profile.builtin => AppIcon::Core,
        None => AppIcon::LocalProfile,
    }
}

#[derive(Clone)]
struct DraggedProfile {
    id: ProfileId,
    index: usize,
    profile: Profile,
}

struct DragPreview(Profile);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let icon = row_icon(&self.0);
        h_flex()
            .h(px(42.))
            .px_3()
            .gap_2p5()
            .rounded(px(TILE_RADIUS))
            .bg(theme.popover.opacity(0.95))
            .shadow(super::widgets::popover_shadow(theme))
            .child(icon_well(icon, 26., theme))
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.popover_foreground).child(self.0.name.clone()))
    }
}

pub fn profiles(model: &Entity<Model>, m: &Model, preview: &Entity<PreviewView>, rows: &RowFocus, theme: &Theme, window: &Window, cx: &App) -> AnyElement {
    let open = preview.read(cx).is_open();
    let strip_width = f32::from(super::content_width(window)) - 6.;
    let current = m.selected_profile().map(|profile| current(model, m, profile, preview, strip_width, theme, cx));
    let (available, _) = preview.read(cx).measures();
    v_flex()
        .when(open, |el| el.relative().flex_1().min_h_0().overflow_hidden().child(measure(available)))
        .gap_4()
        .children(current)
        .child(div().flex_shrink_0().child(others(model, m, rows, theme, window, cx)))
        .into_any_element()
}

fn current(model: &Entity<Model>, m: &Model, profile: &Profile, preview_view: &Entity<PreviewView>, strip_width: f32, theme: &Theme, cx: &App) -> AnyElement {
    let open = preview_view.read(cx).is_open();
    let id = profile.id;
    let name: SharedString = profile.name.clone().into();
    let updating = m.updates.is_updating(id);
    let preview = m.preview.as_ref().filter(|p| p.id == id);
    let check = preview.filter(|p| p.outline.is_ok()).and_then(|p| check_capsule(p.check.as_ref(), theme));
    let usage = usage(id, remote::usage_lines(profile, m.provider_usages.get(id)));

    let hero = hero_well(profile, theme);

    let model_ = model.clone();
    let labeled = match profile.remote() {
        Some(_) => action_button("current-update", cx)
            .icon(Icon::new(AppIcon::Refresh))
            .label("立即更新")
            .loading(updating)
            .disabled_raised(updating)
            .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.update_remote(id, true, cx))),
        None => action_button("current-content", cx)
            .icon(Icon::new(AppIcon::Braces))
            .label(if profile.editable() { "编辑内容" } else { "查看内容" })
            .on_click(move |_, window, cx| open_content(model_.clone(), id, window, cx)),
    };
    let model_ = model.clone();
    let edit = (!profile.builtin).then(|| {
        quiet_button("current-edit", cx)
            .accessibility_label("编辑")
            .icon(Icon::new(AppIcon::Pencil))
            .tooltip("编辑")
            .on_click(move |_, window, cx| open_edit(model_.clone(), id, window, cx))
    });
    let model_ = model.clone();
    let content = profile.remote().is_some().then(|| {
        quiet_button("current-view", cx)
            .accessibility_label("内容")
            .icon(Icon::new(AppIcon::Braces))
            .tooltip("查看内容")
            .on_click(move |_, window, cx| open_content(model_.clone(), id, window, cx))
    });
    let running = m.core_state() == Some(CoreState::Running) && m.running_profile_id() == Some(id);
    let runtime = running.then(|| runtime_config_button("current-runtime-config", model, cx));

    let header = h_flex()
        .px_5()
        .py_4()
        .gap_3p5()
        .child(hero)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().min_w_0().text_size(px(16.5)).font_weight(FontWeight::SEMIBOLD).truncate().child(name.clone()))
                .child(source(m, profile, theme)),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_1()
                .children(check.map(|check| div().mr_2().child(check)))
                .child(div().mr_1().child(labeled))
                .children(edit)
                .children(content)
                .children(runtime)
                .child(menu(model, profile, "current", None, cx)),
        );

    let line = div().mx_5().flex_shrink_0().h(px(1.)).bg(hairline(theme));
    let body = preview.map(|preview| match &preview.outline {
        Ok(outline) => v_flex()
            .child(line)
            .child(div().px_0p5().child(strip(&outline.summary(), preview_view.read(cx).tile(), preview_view, strip_width, theme)))
            .children(match &preview.check {
                Some(Err(error)) => Some(div().pt_3().child(problem("配置校验失败", error, theme))),
                _ => None,
            }),
        Err(error) => v_flex().child(line).child(div().pt_3().child(problem(unreadable(error), error, theme))),
    });

    let model_ = model.clone();
    card(theme)
        .id("current-profile")
        .role(Role::Group)
        .aria_label(SharedString::from(format!("当前配置 {name}")))
        .p_0()
        .gap_0()
        .overflow_hidden()
        .on_drop(move |paths: &ExternalPaths, _, cx| {
            let paths = paths.paths().to_vec();
            model_.update(cx, |m, cx| m.import_paths(paths, cx));
        })
        .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(accent_color().opacity(0.08)))
        .when(open, |el| el.flex_shrink_0().max_h_full())
        .child(
            v_flex()
                .relative()
                .flex_shrink_0()
                .child(header)
                .children(usage)
                .children(body)
                .child(measure(preview_view.read(cx).measures().1))
                .with_animation(SharedString::from(format!("current-profile-{id}")), Animation::new(Duration::from_millis(150)), |el, t| el.opacity(t)),
        )
        .when(open, |el| el.child(preview_view.clone()))
        .into_any_element()
}

fn source(m: &Model, profile: &Profile, theme: &Theme) -> AnyElement {
    let muted = theme.muted_foreground;
    let mut facts = vec![format::profile_kind(profile).to_owned()];
    match profile.remote() {
        Some(remote) => facts.extend(remote::name_from_url(&remote.url)),
        None if profile.builtin => facts.push("只读".into()),
        None => {}
    }
    let status = profile.remote().map(|remote| {
        let id = profile.id;
        match (m.updates.is_updating(id), m.updates.error(id)) {
            (true, _) => div().child("更新中…"),
            (false, Some(failure)) => {
                let reason = failure.error.text();
                div().child(
                    div()
                        .id("current-update-failure")
                        .text_color(theme.danger)
                        .tooltip(tooltip(reason))
                        .child("更新失败"),
                )
            }
            (false, None) => div().child(format::updated_ago(format::now_ms() - remote.last_updated)),
        }
    });
    h_flex()
        .min_w_0()
        .text_xs()
        .text_color(muted)
        .child(div().truncate().child(facts.join(" · ")))
        .children(status.map(|status| h_flex().flex_shrink_0().child(" · ").child(status)))
        .into_any_element()
}

const LISTED_USAGES: usize = 3;

fn usage(id: ProfileId, lines: Vec<UsageLine>) -> Option<Usage> {
    (!lines.is_empty()).then_some(Usage { id, lines })
}

#[derive(IntoElement)]
struct Usage {
    id: ProfileId,
    lines: Vec<UsageLine>,
}

impl RenderOnce for Usage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = format::now_ms();
        let folds = self.lines.len() > LISTED_USAGES;
        let expanded = window.use_keyed_state(SharedString::from(format!("usage-expanded-{}", self.id)), cx, |_, _| false);
        let open = *expanded.read(cx);
        let theme = cx.theme();
        let list = v_flex().id("current-usage").role(Role::List).aria_label("流量");
        let body = if !folds {
            list.gap_0p5().children(self.lines.iter().enumerate().map(|(i, line)| usage_row(i, line, true, now, theme)))
        } else if open {
            let mut lines: Vec<&UsageLine> = self.lines.iter().collect();
            lines.sort_by_key(|line| line.subscription.is_ok());
            list.mt_1().grid().grid_cols(2).gap_x_8().children(lines.into_iter().enumerate().map(|(i, line)| usage_row(i, line, false, now, theme)))
        } else {
            list
        };
        v_flex()
            .px_5()
            .pb_3p5()
            .when(folds, |el| el.child(usage_summary(&self.lines, open, theme).on_click(move |_, _, cx| expanded.update(cx, |open, cx| {
                *open = !*open;
                cx.notify();
            }))))
            .when(!folds || open, |el| el.child(body))
    }
}

fn usage_summary(lines: &[UsageLine], open: bool, theme: &Theme) -> ObservedDiv {
    let total = format!("{} 个流量来源", lines.len());
    let failures = lines.iter().filter(|line| line.subscription.is_err()).count();
    let failed = (failures > 0).then(|| format!("{failures} 个请求失败"));
    let label = std::iter::once(total.as_str()).chain(failed.as_deref()).collect::<Vec<_>>().join("，");
    h_flex()
        .id("current-usage-summary")
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(label))
        .aria_expanded(open)
        .h(px(28.))
        .mx(px(-8.))
        .px_2()
        .gap_2p5()
        .rounded(px(CHIP_RADIUS))
        .text_xs()
        .pressable(theme)
        .cursor_pointer()
        .hover(|s| s.bg(control_hover(theme)))
        .active(|s| s.bg(control_press(theme)))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::Rss).size(px(13.))))
        .child(div().flex_shrink_0().font_weight(FontWeight::MEDIUM).child(total))
        .children(failed.map(|text| div().flex_shrink_0().text_color(theme.danger).child(text)))
        .child(div().flex_1())
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(if open { AppIcon::CaretUp } else { AppIcon::CaretDown }).size(px(12.))))
}

fn usage_row(i: usize, line: &UsageLine, wide: bool, now: i64, theme: &Theme) -> Stateful<Div> {
    let icon = match line.origin {
        UsageOrigin::Profile => AppIcon::Cloud,
        UsageOrigin::Provider => AppIcon::Rss,
    };
    let text = format::usage_facts(line, now);
    let subscription = line.subscription.as_ref().ok().and_then(Option::as_ref);
    let meter = subscription.and_then(|sub| {
        let fraction = sub.fraction()?;
        Some(
            div()
                .h(px(4.))
                .rounded_full()
                .bg(theme.foreground.opacity(0.07))
                .child(div().h_full().rounded_full().w(gpui_kit::relative(fraction)).bg(standing_tone(sub.standing(now)).unwrap_or(accent_color()))),
        )
    });
    let color = match subscription {
        Some(sub) => standing_ink(sub.standing(now), theme).unwrap_or(theme.muted_foreground),
        None if line.subscription.is_err() => theme.danger,
        None => theme.muted_foreground,
    };
    let error: Option<SharedString> = line.subscription.as_ref().err().map(|e| e.text().into());
    let name = div().font_weight(FontWeight::MEDIUM).child(middle_text(line.label.clone()));
    h_flex()
        .id(("usage", i))
        .role(Role::ListItem)
        .aria_label(SharedString::from(format!("{} {text}", format::usage_label(line))))
        .h(px(24.))
        .gap_2p5()
        .text_xs()
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(13.))))
        .map(|el| {
            if wide {
                el.child(name.flex_shrink_0().w(px(160.))).child(div().flex_1().min_w_0().children(meter))
            } else {
                el.child(name.flex_1().min_w_0())
            }
        })
        .child(
            div()
                .id(("usage-facts", i))
                .flex_shrink_0()
                .text_color(color)
                .child(text)
                .when_some(error, |el, error| el.tooltip(tooltip(error))),
        )
}

fn row_usage(lines: &[UsageLine], index: usize, theme: &Theme) -> Option<AnyElement> {
    let now = format::now_ms();
    let (line, subscription, others) = remote::usage_brief(lines)?;
    let usage: SharedString = format::usage_lines(lines, now).into();
    Some(
        div()
            .id(("profile-usage", index))
            .flex_shrink_0()
            .text_xs()
            .text_color(standing_ink(subscription.standing(now), theme).unwrap_or(theme.muted_foreground))
            .tooltip(tooltip(usage))
            .child(format::usage_brief(line, subscription, others, now))
            .into_any_element(),
    )
}

fn others(model: &Entity<Model>, m: &Model, rows: &RowFocus, theme: &Theme, window: &Window, cx: &App) -> AnyElement {
    let selected = m.selected_profile_id();
    let visible: Vec<&Profile> = m.list.iter().filter(|p| p.id != selected).collect();
    let focus = rows.handles(&visible, cx);
    let keyboard = window.last_input_was_keyboard();
    let at: Vec<Keyboard> = focus
        .iter()
        .map(|(row, pick)| Keyboard { within: keyboard && row.contains_focused(window, cx), on_pick: keyboard && pick.is_focused(window) })
        .collect();
    let remotes = || m.list.iter().filter(|p| p.remote().is_some());

    let model_ = model.clone();
    let update_all = remotes().next().is_some().then(|| {
        quiet_button("update-all", cx)
            .h(px(CONTROL_HEIGHT))
            .px_2p5()
            .icon(Icon::new(AppIcon::Refresh))
            .label("全部更新")
            .disabled(remotes().all(|p| m.updates.is_updating(p.id)))
            .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.update_all(cx)))
    });
    let model_ = model.clone();
    let import = quiet_button("import", cx)
        .h(px(CONTROL_HEIGHT))
        .px_2p5()
        .icon(Icon::new(AppIcon::Import))
        .label("导入文件…")
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.import(cx)));
    let model_ = model.clone();
    let new = action_button("new", cx)
        .icon(Icon::new(AppIcon::Plus))
        .label("新建配置")
        .on_click(move |_, window, cx| open_new(model_.clone(), window, cx));

    let title = (!visible.is_empty()).then(|| {
        h_flex()
            .gap_1p5()
            .text_sm()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("其他配置"))
            .child(div().text_color(theme.muted_foreground).child(visible.len().to_string()))
    });
    let header = h_flex().gap_1().pl_1().children(title).child(div().flex_1()).children(update_all).child(import).child(div().w_1()).child(new);

    let list = (!visible.is_empty()).then(|| {
        let rows = visible.iter().enumerate().map(|(i, profile)| {
            let slot = Slot { index: i, visible: &visible, focus: focus[i].clone(), at: at[i], above: i.checked_sub(1).map(|i| at[i]).unwrap_or_default() };
            row(model, m, profile, slot, theme, cx)
        });
        let model_ = model.clone();
        card(theme)
            .id("profiles")
            .role(Role::List)
            .aria_label("其他配置")
            .p_1p5()
            .gap_0()
            .on_drop(move |paths: &ExternalPaths, _, cx| {
                let paths = paths.paths().to_vec();
                model_.update(cx, |m, cx| m.import_paths(paths, cx));
            })
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(accent_color().opacity(0.08)))
            .children(rows)
    });

    v_flex().gap_3().child(header).children(list).into_any_element()
}

struct Slot<'a> {
    index: usize,
    visible: &'a [&'a Profile],
    focus: (FocusHandle, FocusHandle),
    at: Keyboard,
    above: Keyboard,
}

fn row(model: &Entity<Model>, m: &Model, profile: &Profile, slot: Slot, theme: &Theme, cx: &App) -> AnyElement {
    let Slot { index, visible, focus: (row_focus, pick_focus), at, above } = slot;
    let muted = theme.muted_foreground;
    let id = profile.id;
    let updating = m.updates.is_updating(id);
    let failure = m.updates.error(id);
    let name: SharedString = profile.name.clone().into();
    let group = SharedString::from(format!("profile-row-{index}"));
    let icon = row_icon(profile);

    let kind = format::profile_kind(profile);
    let digest = match m.digests.get(&id).map(|d| &d.summary) {
        Some(Ok(summary)) => {
            let facts = [summary.outbounds.map(|n| format!("出站 {n}")), summary.route.map(|n| format!("规则 {n}"))];
            div().child(std::iter::once(kind.to_owned()).chain(facts.into_iter().flatten()).collect::<Vec<_>>().join(" · "))
        }
        Some(Err(error)) => {
            let label = unreadable(error);
            let error: SharedString = error.text().into();
            h_flex()
                .child(format!("{kind} · "))
                .child(
                    div()
                        .id(("profile-unparsed", index))
                        .text_color(theme.danger)
                        .tooltip(tooltip(error))
                        .child(label),
                )
        }
        None => div().child(kind),
    };

    let status = profile.remote().map(|remote| {
        let (text, color): (String, Hsla) = match (updating, failure) {
            (true, _) => ("更新中…".into(), muted),
            (false, Some(_)) => ("更新失败".into(), theme.danger),
            (false, None) => (format::updated_ago(format::now_ms() - remote.last_updated), muted),
        };
        let detail: SharedString = match failure {
            Some(failure) => failure.error.text().into(),
            None => format!("上次更新：{}", format::date_time(remote.last_updated)).into(),
        };
        div()
            .id(("profile-status", index))
            .flex_shrink_0()
            .text_xs()
            .text_color(color)
            .when(failure.is_some(), |el| el.font_weight(FontWeight::MEDIUM))
            .tooltip(tooltip(detail))
            .child(text)
    });
    let model_ = model.clone();
    let update = profile.remote().is_some().then(|| {
        quiet_button(("profile-update", index), cx)
            .accessibility_label("更新")
            .icon(Icon::new(AppIcon::Refresh))
            .tooltip("立即更新")
            .loading(updating)
            .disabled(updating)
            .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.update_remote(id, true, cx)))
    });

    let model_ = model.clone();
    let select = h_flex()
        .id(("profile-select", index))
        .test_support()
        .role(Role::Button)
        .aria_label(name.clone())
        .flex_1()
        .h_full()
        .min_w_0()
        .gap_3()
        .track_focus(&pick_focus)
        .cursor_pointer()
        .on_click(move |_, window, cx| super::request_switch_profile(&model_, id, window, cx))
        .when(!profile.builtin, |el| {
            let dragged = DraggedProfile { id, index, profile: profile.clone() };
            el.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| DragPreview(dragged.profile.clone())))
        })
        .child(icon_well(icon, ROW_ICON, theme))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_baseline()
                .gap_2p5()
                .child(div().min_w(px(ROW_NAME_MIN)).text_size(px(13.5)).font_weight(FontWeight::MEDIUM).truncate().child(name.clone()))
                .child(div().min_w(px(ROW_KIND_WIDTH)).text_xs().text_color(muted).truncate().child(digest))
                .children(row_usage(&remote::usage_lines(profile, m.provider_usages.get(id)), index, theme)),
        )
        .children(status);

    let model_ = model.clone();
    let edit = (!profile.builtin).then(|| {
        quiet_button(("profile-edit", index), cx)
            .accessibility_label("编辑")
            .icon(Icon::new(AppIcon::Pencil))
            .tooltip("编辑")
            .on_click(move |_, window, cx| open_edit(model_.clone(), id, window, cx))
    });
    let model_ = model.clone();
    let content = quiet_button(("profile-content", index), cx)
        .accessibility_label("内容")
        .icon(Icon::new(AppIcon::Braces))
        .tooltip(if profile.editable() { "编辑内容" } else { "查看内容" })
        .on_click(move |_, window, cx| open_content(model_.clone(), id, window, cx));

    let up = index.checked_sub(1).map(|i| visible[i]).filter(|p| !p.builtin).map(|p| ReorderPosition::Before(p.id));
    let down = visible.get(index + 1).map(|p| ReorderPosition::After(p.id));

    h_flex()
        .id(("profile", index))
        .group(group.clone())
        .role(Role::ListItem)
        .aria_label(name)
        .track_focus(&row_focus)
        .relative()
        .h(px(ROW_HEIGHT))
        .px_3()
        .gap_2p5()
        .rounded(px(TILE_RADIUS))
        .when(at.within, |el| el.bg(theme.list_hover))
        .when(at.on_pick, |el| el.shadow(vec![BoxShadow::new(px(0.), px(0.), theme.ring).spread_radius(px(1.)).inset()]))
        .hover(|s| s.bg(theme.list_hover))
        .active(|s| s.bg(control_press(theme)))
        .when(!profile.builtin, |el| {
            let model = model.clone();
            el.drag_over::<DraggedProfile>(move |style, dragged, _, _| {
                if dragged.index == index {
                    style.opacity(0.5)
                } else if dragged.index > index {
                    style.border_t_2().border_color(accent_color()).bg(accent_color().opacity(0.04))
                } else {
                    style.border_b_2().border_color(accent_color()).bg(accent_color().opacity(0.04))
                }
            })
            .on_drop(move |dragged: &DraggedProfile, _, cx| {
                let place = match dragged.index {
                    from if from < index => ReorderPosition::After(id),
                    from if from > index => ReorderPosition::Before(id),
                    _ => return,
                };
                model.update(cx, |m, cx| m.reorder_profile(dragged.id, place, cx));
            })
        })
        .when(index > 0 && !at.on_pick && !above.on_pick, |el| el.child(div().absolute().top_0().left(px(TEXT_INSET)).right_3().h(px(1.)).bg(hairline(theme))))
        .child(select)
        .children(update)
        .child(
            h_flex()
                .gap_1()
                .when(!at.within, |el| el.opacity(0.).group_hover(group, |s| s.opacity(1.)))
                .children(edit)
                .child(content),
        )
        .child(menu(model, profile, "row", Some((up, down)), cx))
        .into_any_element()
}

type MenuAction = Box<dyn Fn(&Entity<Model>, ProfileId, &mut Window, &mut App)>;

fn menu(model: &Entity<Model>, profile: &Profile, at: &'static str, moves: Option<(Option<ReorderPosition>, Option<ReorderPosition>)>, cx: &App) -> impl IntoElement {
    let id = profile.id;
    let builtin = profile.builtin;
    let remote = profile.remote().is_some();
    let model = model.clone();
    quiet_button(SharedString::from(format!("profile-menu-{at}-{id}")), cx)
        .accessibility_label("更多")
        .icon(Icon::new(AppIcon::DotsThree))
        .tooltip("更多")
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, cx| {
            let deleting_running = model.read(cx).in_use(id);
            let action = |label: &'static str, icon: Icon, f: MenuAction| {
                let model = model.clone();
                PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| f(&model, id, window, cx))
            };
            let reorder_profile = |label: &'static str, icon: Icon, place: Option<ReorderPosition>| {
                action(label, icon, Box::new(move |m, id, _, cx| {
                    if let Some(place) = place {
                        m.update(cx, |m, cx| m.reorder_profile(id, place, cx));
                    }
                }))
                .disabled(place.is_none())
            };
            menu.min_w(px(180.))
                .when(remote, |menu| {
                    menu.item(action("复制订阅链接", Icon::new(AppIcon::Link), Box::new(|m, id, _, cx| m.update(cx, |m, cx| m.copy_url(id, cx))))).separator()
                })
                .item(action("复制为新配置", Icon::new(AppIcon::Duplicate), Box::new(|m, id, _, cx| {
                    m.update(cx, |m, cx| {
                        if let Err(error) = m.duplicate(id, cx) {
                            m.show_error("复制为新配置", error, cx);
                        }
                    });
                })))
                .item(action("导出 JSON…", Icon::new(AppIcon::Export), Box::new(|m, id, _, cx| m.update(cx, |m, cx| m.export(id, cx)))))
                .when(!builtin && id != DEFAULT_ID, |menu| {
                    let menu = menu.item(action(
                        if cfg!(windows) { "在资源管理器中显示" } else { "在 Finder 中显示" },
                        Icon::new(AppIcon::ChooseFile),
                        Box::new(|m, id, _, cx| m.update(cx, |m, cx| m.reveal_profile(id, cx))),
                    ));
                    let menu = match moves {
                        Some((up, down)) => menu
                            .separator()
                            .item(reorder_profile("上移", Icon::new(AppIcon::ArrowUp), up))
                            .item(reorder_profile("下移", Icon::new(AppIcon::ArrowDown), down)),
                        None => menu,
                    };
                    menu.separator().item(action("删除…", Icon::new(AppIcon::Delete), Box::new(|m, id, w, cx| confirm_remove(m.clone(), id, w, cx))).disabled(deleting_running))
                })
        })
}
