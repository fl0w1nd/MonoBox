//! The profiles page: the current profile in a card of
//! its own, with its summary strip; under it the other profiles, or the page of the tile picked.

use std::time::Duration;

use app_state::format;
use app_state::profiles::{DEFAULT_ID, Place, Profile, ProfileId};
use app_state::remote;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, AppContext, BoxShadow, Context, Entity, ExternalPaths, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, hsla, px,
};

use super::preview::{PreviewView, green_color, measure_height, problem};
use super::profile_dialogs::{confirm_remove, open_content, open_edit, open_new};
use super::summary::{check_capsule, strip};
use super::widgets::{AnyIcon, action_button, card, quiet_button, sky_color, teal_color, tile_icon};
use crate::assets::AppIcon;
use crate::model::Model;

const ICON: f32 = 44.;
const ROW_HEIGHT: f32 = 54.;
const ROW_RADIUS: f32 = 9.;
const ROW_ICON: f32 = 28.;
/// Where a row's text starts: past the left padding and the tile icon. Dividers start here.
const TEXT_INSET: f32 = 12. + ROW_ICON + 12.;

fn builtin_color() -> Hsla {
    hsla(215. / 360., 0.16, 0.50, 1.)
}

/// A profile's tile: built in slate, local teal, remote sky.
fn kind_icon(profile: &Profile) -> (Icon, Hsla) {
    match profile.remote() {
        Some(_) => (Icon::new(AnyIcon::Cloud), sky_color()),
        None if profile.builtin => (Icon::new(AppIcon::LocalProfile), builtin_color()),
        None => (Icon::new(AppIcon::LocalProfile), teal_color()),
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
        let (icon, color) = kind_icon(&self.0);
        h_flex()
            .h(px(42.))
            .px_3()
            .gap_2p5()
            .rounded(px(ROW_RADIUS))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover.opacity(0.95))
            .shadow_md()
            .child(tile_icon(icon, color, 26.))
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.popover_foreground).child(self.0.name.clone()))
    }
}

pub fn profiles(model: &Entity<Model>, m: &Model, preview: &Entity<PreviewView>, theme: &Theme, cx: &App) -> AnyElement {
    let open = preview.read(cx).is_open();
    let current = m.selected_profile().map(|profile| current(model, m, profile, preview, open, theme, cx));
    let (available, _) = preview.read(cx).measures();
    v_flex()
        .when(open, |el| el.relative().flex_1().min_h_0().overflow_hidden().child(measure_height(available)))
        .gap_5()
        .children(current)
        .child(div().flex_shrink_0().child(others(model, m, theme, cx)))
        .into_any_element()
}

/// The current profile: who it is, whether the core accepts it, where it comes from, and its
/// summary strip.
fn current(model: &Entity<Model>, m: &Model, profile: &Profile, preview_view: &Entity<PreviewView>, open: bool, theme: &Theme, cx: &App) -> AnyElement {
    let id = profile.id;
    let name: SharedString = profile.name.clone().into();
    let (icon, color) = kind_icon(profile);
    let updating = m.updates.is_updating(id);
    let preview = m.preview.as_ref().filter(|p| p.id == id);
    let check = preview.filter(|p| p.outline.is_ok()).map(|p| check_capsule(p.check.as_ref(), theme));

    // A soft glow of its own color under the tile.
    let glow = div()
        .flex_shrink_0()
        .rounded(px((ICON * 0.26).round()))
        .shadow(vec![BoxShadow::new(px(0.), px(6.), color.opacity(0.55)).blur_radius(px(14.)).spread_radius(px(-6.))])
        .child(tile_icon(icon, color, ICON));
    let running = m.running().then(|| {
        let green = green_color();
        div()
            .flex_shrink_0()
            .px_2()
            .py_0p5()
            .rounded_full()
            .bg(green.opacity(0.12))
            .text_color(green)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .child("运行中")
    });

    // The one labeled action: what is done most with this kind of profile.
    let model_ = model.clone();
    let labeled = match profile.remote() {
        Some(_) => action_button("current-update", cx)
            .icon(Icon::new(IconName::RefreshCw))
            .label("立即更新")
            .loading(updating)
            .disabled(updating)
            .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.update_remote(id, true, cx))),
        None => action_button("current-content", cx)
            .icon(Icon::new(AnyIcon::Braces))
            .label(if profile.editable() { "编辑内容" } else { "查看内容" })
            .on_click(move |_, window, cx| open_content(model_.clone(), id, window, cx)),
    };
    let model_ = model.clone();
    let edit = (!profile.builtin).then(|| {
        quiet_button("current-edit", cx)
            .accessibility_label("编辑")
            .icon(Icon::new(AnyIcon::Pencil))
            .tooltip("编辑")
            .on_click(move |_, window, cx| open_edit(model_.clone(), id, window, cx))
    });
    let model_ = model.clone();
    let content = profile.remote().is_some().then(|| {
        quiet_button("current-view", cx)
            .accessibility_label("内容")
            .icon(Icon::new(AnyIcon::Braces))
            .tooltip("查看内容")
            .on_click(move |_, window, cx| open_content(model_.clone(), id, window, cx))
    });

    let header = h_flex()
        .px_5()
        .py_4()
        .gap_3p5()
        .child(glow)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().min_w_0().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).truncate().child(name.clone()))
                        .children(running),
                )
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
                .child(menu(model, profile, "current", None, cx)),
        );

    let line = div().flex_shrink_0().h(px(1.)).bg(theme.border.opacity(0.6));
    let body = preview.map(|preview| match &preview.outline {
        Ok(outline) => v_flex()
            .child(line)
            .child(strip(&outline.summary(), preview_view.read(cx).tile(), preview_view, theme))
            .children(match &preview.check {
                Some(Err(error)) => Some(div().pt_3().child(problem("sing-box check", error, theme))),
                _ => None,
            }),
        Err(error) => v_flex().child(line).child(div().pt_3().child(problem("无法解析", error, theme))),
    });

    let model_ = model.clone();
    let dark = theme.is_dark();
    card(theme)
        .id("current-profile")
        .role(Role::Group)
        .aria_label(SharedString::from(format!("当前配置 {name}")))
        .p_0()
        .gap_0()
        .overflow_hidden()
        .when(dark, |el| el.border_color(theme.foreground.opacity(0.14)))
        .when(!dark, |el| {
            el.shadow(vec![
                BoxShadow::new(px(0.), px(18.), hsla(215. / 360., 0.35, 0.40, 0.20)).blur_radius(px(44.)).spread_radius(px(-20.)),
                BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.05)).blur_radius(px(2.)),
            ])
        })
        .on_drop(move |paths: &ExternalPaths, _, cx| {
            let paths = paths.paths().to_vec();
            model_.update(cx, |m, cx| m.import_paths(paths, cx));
        })
        .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(sky_color()))
        .when(open, |el| el.flex_shrink_0().max_h_full())
        .child(
            v_flex()
                .relative()
                .flex_shrink_0()
                .child(header)
                .children(body)
                .child(measure_height(preview_view.read(cx).measures().1))
                .with_animation(("current-profile", id as usize), Animation::new(Duration::from_millis(150)), |el, t| el.opacity(t)),
        )
        .when(open, |el| el.child(preview_view.clone()))
        .into_any_element()
}

/// Where a profile comes from, and for a remote one how fresh it is: `远程 · <host> · 3 分钟前更新`.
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
                let reason = failure.text.clone();
                div().child(
                    div()
                        .id("current-update-failure")
                        .text_color(theme.danger)
                        .tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx))
                        .child("更新失败"),
                )
            }
            (false, None) => div().child(format!("{}更新", format::ago(format::now_ms() - remote.last_updated))),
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

/// Everything but the current profile, with the list's actions above it.
fn others(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &App) -> AnyElement {
    let visible: Vec<&Profile> = m.list.iter().filter(|p| Some(p.id) != m.settings.selected).collect();
    let remotes = || m.list.iter().filter(|p| p.remote().is_some());

    let model_ = model.clone();
    let update_all = remotes().next().is_some().then(|| {
        quiet_button("update-all", cx)
            .h(px(28.))
            .px_2p5()
            .icon(Icon::new(IconName::RefreshCw))
            .label("全部更新")
            .disabled(remotes().all(|p| m.updates.is_updating(p.id)))
            .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.update_all(cx)))
    });
    let model_ = model.clone();
    let import = quiet_button("import", cx)
        .h(px(28.))
        .px_2p5()
        .icon(Icon::new(AnyIcon::FileDown))
        .label("导入文件…")
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.import(cx)));
    let model_ = model.clone();
    let new = action_button("new", cx)
        .icon(IconName::Plus)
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
        let rows = visible.iter().enumerate().map(|(i, profile)| row(model, m, profile, i, &visible, theme, cx));
        let model_ = model.clone();
        card(theme)
            .id("profiles")
            .role(Role::List)
            .aria_label("其他配置")
            .p_1p5()
            .gap_0()
            .bg(theme.background.opacity(0.75))
            .on_drop(move |paths: &ExternalPaths, _, cx| {
                let paths = paths.paths().to_vec();
                model_.update(cx, |m, cx| m.import_paths(paths, cx));
            })
            .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(sky_color()))
            .children(rows)
    });

    v_flex().gap_3().child(header).children(list).into_any_element()
}

/// One of the other profiles: a click makes it the current one; its actions show on hover.
fn row(model: &Entity<Model>, m: &Model, profile: &Profile, index: usize, visible: &[&Profile], theme: &Theme, cx: &App) -> AnyElement {
    let muted = theme.muted_foreground;
    let id = profile.id;
    let updating = m.updates.is_updating(id);
    let failure = m.updates.error(id);
    let name: SharedString = profile.name.clone().into();
    let group = SharedString::from(format!("profile-row-{index}"));
    let (icon, color) = kind_icon(profile);

    // Where it comes from, then how much it holds, once summarized.
    let kind = format::profile_kind(profile);
    let digest = match m.digests.get(&id).map(|d| &d.summary) {
        Some(Ok(summary)) => {
            let facts = [summary.outbounds.map(|n| format!("出站 {n}")), summary.route.map(|n| format!("规则 {n}"))];
            div().child(std::iter::once(kind.to_owned()).chain(facts.into_iter().flatten()).collect::<Vec<_>>().join(" · "))
        }
        Some(Err(error)) => {
            let error: SharedString = error.clone().into();
            h_flex()
                .child(format!("{kind} · "))
                .child(
                    div()
                        .id(("profile-unparsed", index))
                        .text_color(theme.danger)
                        .tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx))
                        .child("无法解析"),
                )
        }
        None => div().child(kind),
    };

    // A remote one: when it last updated, or that it failed; always shown.
    let status = profile.remote().map(|remote| {
        let (text, color): (String, Hsla) = match (updating, failure) {
            (true, _) => ("更新中…".into(), muted),
            (false, Some(_)) => ("更新失败".into(), theme.danger),
            (false, None) => (format!("{}更新", format::ago(format::now_ms() - remote.last_updated)), muted),
        };
        let tooltip: SharedString = match failure {
            Some(failure) => failure.text.clone().into(),
            None => format!("上次更新：{}", format::date_time(remote.last_updated)).into(),
        };
        div()
            .id(("profile-status", index))
            .flex_shrink_0()
            .text_xs()
            .text_color(color)
            .when(failure.is_some(), |el| el.font_weight(FontWeight::MEDIUM))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .child(text)
    });
    let model_ = model.clone();
    let update = profile.remote().is_some().then(|| {
        quiet_button(("profile-update", index), cx)
            .accessibility_label("更新")
            .icon(Icon::new(IconName::RefreshCw))
            .tooltip("立即更新")
            .loading(updating)
            .disabled(updating)
            .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.update_remote(id, true, cx)))
    });

    let model_ = model.clone();
    let select = h_flex()
        .id(("profile-select", index))
        .role(Role::Button)
        .aria_label(name.clone())
        .flex_1()
        .h_full()
        .min_w_0()
        .gap_3()
        .cursor_pointer()
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.pick_profile(id, cx)))
        .when(!profile.builtin, |el| {
            let dragged = DraggedProfile { id, index, profile: profile.clone() };
            el.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| DragPreview(dragged.profile.clone())))
        })
        .child(tile_icon(icon, color, ROW_ICON))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_baseline()
                .gap_2p5()
                .child(div().flex_shrink_0().max_w(px(240.)).text_sm().font_weight(FontWeight::MEDIUM).truncate().child(name.clone()))
                .child(div().min_w_0().text_xs().text_color(muted).truncate().child(digest)),
        )
        .children(status);

    let model_ = model.clone();
    let edit = (!profile.builtin).then(|| {
        quiet_button(("profile-edit", index), cx)
            .accessibility_label("编辑")
            .icon(Icon::new(AnyIcon::Pencil))
            .tooltip("编辑")
            .on_click(move |_, window, cx| open_edit(model_.clone(), id, window, cx))
    });
    let model_ = model.clone();
    let content = quiet_button(("profile-content", index), cx)
        .accessibility_label("内容")
        .icon(Icon::new(AnyIcon::Braces))
        .tooltip(if profile.editable() { "编辑内容" } else { "查看内容" })
        .on_click(move |_, window, cx| open_content(model_.clone(), id, window, cx));

    // Up and down among the rows shown; the built-in one stays first.
    let up = index.checked_sub(1).map(|i| visible[i]).filter(|p| !p.builtin).map(|p| Place::Before(p.id));
    let down = visible.get(index + 1).map(|p| Place::After(p.id));

    h_flex()
        .id(("profile", index))
        .group(group.clone())
        .role(Role::ListItem)
        .aria_label(name)
        .relative()
        .h(px(ROW_HEIGHT))
        .px_3()
        .gap_2p5()
        .rounded(px(ROW_RADIUS))
        .hover(|s| s.bg(theme.foreground.opacity(0.035)))
        .active(|s| s.bg(theme.foreground.opacity(0.06)))
        .when(!profile.builtin, |el| {
            let model = model.clone();
            el.drag_over::<DraggedProfile>(move |style, dragged, _, _| {
                if dragged.index == index {
                    style.opacity(0.5)
                } else if dragged.index > index {
                    style.border_t_2().border_color(sky_color()).bg(sky_color().opacity(0.04))
                } else {
                    style.border_b_2().border_color(sky_color()).bg(sky_color().opacity(0.04))
                }
            })
            .on_drop(move |dragged: &DraggedProfile, _, cx| {
                // From above it goes after this row; from below, before it.
                let place = match dragged.index {
                    from if from < index => Place::After(id),
                    from if from > index => Place::Before(id),
                    _ => return,
                };
                model.update(cx, |m, cx| m.place(dragged.id, place, cx));
            })
        })
        .when(index > 0, |el| el.child(div().absolute().top_0().left(px(TEXT_INSET)).right_3().h(px(1.)).bg(theme.border.opacity(0.45))))
        .child(select)
        .children(update)
        .child(
            h_flex()
                .gap_1()
                .opacity(0.)
                .group_hover(group, |s| s.opacity(1.))
                .children(edit)
                .child(content)
                .child(menu(model, profile, "row", Some((up, down)), cx)),
        )
        .into_any_element()
}

type MenuAction = Box<dyn Fn(&Entity<Model>, ProfileId, &mut Window, &mut App)>;

/// The "⋯": everything that is not choosing or updating a profile. `moves`: where up and down
/// put it, for a row of the list.
fn menu(model: &Entity<Model>, profile: &Profile, at: &'static str, moves: Option<(Option<Place>, Option<Place>)>, cx: &App) -> impl IntoElement {
    let id = profile.id;
    let builtin = profile.builtin;
    let remote = profile.remote().is_some();
    let model = model.clone();
    quiet_button(SharedString::from(format!("profile-menu-{at}-{id}")), cx)
        .accessibility_label("更多")
        .icon(Icon::new(IconName::Ellipsis))
        .tooltip("更多")
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, cx| {
            let deleting_running = model.read(cx).running() && model.read(cx).settings.selected == Some(id);
            let action = |label: &'static str, icon: Icon, f: MenuAction| {
                let model = model.clone();
                PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| f(&model, id, window, cx))
            };
            let place = |label: &'static str, icon: Icon, place: Option<Place>| {
                action(label, icon, Box::new(move |m, id, _, cx| {
                    if let Some(place) = place {
                        m.update(cx, |m, cx| m.place(id, place, cx));
                    }
                }))
                .disabled(place.is_none())
            };
            menu.min_w(px(180.))
                .when(remote, |menu| {
                    menu.item(action("复制订阅链接", Icon::new(AnyIcon::Link), Box::new(|m, id, _, cx| m.update(cx, |m, cx| m.copy_url(id, cx))))).separator()
                })
                .item(action("复制为新配置", Icon::new(AnyIcon::CopyPlus), Box::new(|m, id, _, cx| m.update(cx, |m, cx| m.duplicate(id, cx)))))
                .item(action("导出 JSON…", Icon::new(AppIcon::Export), Box::new(|m, id, _, cx| m.update(cx, |m, cx| m.export(id, cx)))))
                .when(!builtin && id != DEFAULT_ID, |menu| {
                    let menu = menu.item(action(
                        if cfg!(windows) { "在资源管理器中显示" } else { "在 Finder 中显示" },
                        Icon::new(AnyIcon::FolderOpen),
                        Box::new(|m, id, _, cx| m.update(cx, |m, cx| m.reveal_profile(id, cx))),
                    ));
                    let menu = match moves {
                        Some((up, down)) => menu
                            .separator()
                            .item(place("上移", Icon::new(AnyIcon::ArrowUp), up))
                            .item(place("下移", Icon::new(AnyIcon::ArrowDown), down)),
                        None => menu,
                    };
                    menu.separator().item(action("删除…", Icon::new(AnyIcon::Trash), Box::new(|m, id, w, cx| confirm_remove(m.clone(), id, w, cx))).disabled(deleting_running))
                })
        })
}
