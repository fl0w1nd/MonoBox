//! The profiles page (see docs/design/profiles.md): local and remote sing-box configs in their
//! order, which one is used, and their actions. After sing-box for Apple's profile list.

use app_state::format;
use app_state::profiles::{Profile, ProfileId};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Disableable, Icon, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Entity, ExternalPaths, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::profile_dialogs::{confirm_remove, open_content, open_edit, open_new};
use super::widgets::{AnyIcon, card, endpoint, quiet_button, sky_color, tag, teal_color, tile_icon};
use crate::assets::AppIcon;
use crate::model::Model;

const ROW_ICON: f32 = 30.;
/// The selection check's column.
const CHECK: f32 = 16.;

pub fn profiles(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &App) -> AnyElement {
    let any_remote = m.list.iter().any(|p| p.remote().is_some());

    let model_ = model.clone();
    let update_all = any_remote.then(|| {
        quiet_button("update-all", cx)
            .icon(Icon::new(IconName::RefreshCw))
            .label("全部更新")
            .disabled(m.list.iter().filter(|p| p.remote().is_some()).all(|p| m.updating.contains(&p.id)))
            .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.update_all(cx)))
    });
    let model_ = model.clone();
    let import = quiet_button("import", cx)
        .icon(Icon::new(AnyIcon::FileDown))
        .label("导入文件…")
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.import(cx)));
    let model_ = model.clone();
    let new = Button::new("new-profile")
        .small()
        .primary()
        .icon(IconName::Plus)
        .label("新建配置")
        .on_click(move |_, window, cx| open_new(model_.clone(), window, cx));

    let count = m.list.len();
    let rows = m.list.iter().enumerate().flat_map(|(i, profile)| {
        // Inset to the text, as the system's grouped lists do.
        let separator = (i > 0).then(|| div().h(px(1.)).ml(px(16. + CHECK + 10. + ROW_ICON + 12.)).bg(theme.border.opacity(0.6)).into_any_element());
        separator.into_iter().chain(std::iter::once(row(model, m, profile, i, count, theme, cx)))
    });

    // The page's title says what this is; the card carries the list and its actions.
    let model_ = model.clone();
    card(theme)
        .id("profiles")
        .role(Role::Group)
        .aria_label("配置")
        .p_0()
        .gap_0()
        .overflow_hidden()
        .on_drop(move |paths: &ExternalPaths, _, cx| {
            let paths = paths.paths().to_vec();
            model_.update(cx, |m, cx| m.import_paths(paths, cx));
        })
        .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(sky_color()).bg(sky_color().opacity(0.04)))
        .child(
            h_flex()
                .justify_end()
                .px_4()
                .pt_3()
                .pb_2()
                .gap_1()
                .children(update_all)
                .child(import)
                .child(div().w_1())
                .child(new),
        )
        .child(v_flex().id("profile-list").role(Role::List).aria_label("配置列表").pb_1().children(rows))
        .into_any_element()
}

fn row(model: &Entity<Model>, m: &Model, profile: &Profile, index: usize, count: usize, theme: &Theme, cx: &App) -> AnyElement {
    let muted = theme.muted_foreground;
    let id = profile.id;
    let selected = m.settings.selected == Some(id);
    let updating = m.updating.contains(&id);
    let failure = m.update_errors.get(&id);
    let name: SharedString = profile.name.clone().into();
    let (icon, color): (Icon, Hsla) = match profile.remote() {
        Some(_) => (Icon::new(AnyIcon::Cloud), sky_color()),
        None => (Icon::new(AppIcon::LocalProfile), teal_color()),
    };

    // Second line: what it is, how it updates, where its proxy listens.
    let kind = match profile.remote() {
        Some(r) if r.auto_update => format!("远程 · 每 {} 分钟自动更新", r.interval()),
        Some(_) => "远程 · 手动更新".into(),
        None if profile.builtin => "本地 · 直连".into(),
        None => "本地".into(),
    };
    let inbound = match &profile.proxy_inbound {
        Some(inbound) => endpoint(inbound, true, theme).h(px(20.)).into_any_element(),
        None => div().text_color(muted).child("无代理入站").into_any_element(),
    };
    let detail = h_flex().gap_2().text_xs().child(div().text_color(muted).child(kind)).child(inbound);

    // Right side of a remote profile: when it last updated, or that it failed, and Update.
    let status = profile.remote().map(|remote| {
        let (text, color): (String, Hsla) = match (updating, failure, remote.last_updated) {
            (true, _, _) => ("更新中…".into(), muted),
            (false, Some(_), _) => ("更新失败".into(), theme.danger),
            (false, None, Some(at)) => (format!("{}更新", format::ago(format::now_ms() - at)), muted),
            (false, None, None) => ("未下载".into(), muted),
        };
        let tooltip: SharedString = match (failure, remote.last_updated) {
            (Some(failure), _) => failure.text.clone(),
            (None, Some(at)) => format!("上次更新：{}", format::date_time(at)).into(),
            (None, None) => "还没有下载过".into(),
        };
        let model = model.clone();
        h_flex()
            .gap_1()
            .child(
                div()
                    .id(("profile-status", index))
                    .text_xs()
                    .text_color(color)
                    .when(failure.is_some(), |el| el.font_weight(FontWeight::MEDIUM))
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx))
                    .child(text),
            )
            .child(
                quiet_button(("profile-update", index), cx)
                    .xsmall()
                    .icon(Icon::new(IconName::RefreshCw))
                    .tooltip("立即更新")
                    .loading(updating)
                    .disabled(updating)
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.update_remote(id, true, cx))),
            )
    });

    let model_ = model.clone();
    let select = h_flex()
        .id(("profile-select", index))
        .role(Role::Button)
        .aria_label(name.clone())
        .aria_selected(selected)
        .flex_1()
        .min_w_0()
        .gap_2p5()
        .cursor_pointer()
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.pick_profile(id, cx)))
        .child(
            div()
                .w(px(CHECK))
                .flex_shrink_0()
                .text_color(theme.primary)
                .when(selected, |el| el.child(Icon::new(IconName::Check).size(px(15.)))),
        )
        .child(tile_icon(icon, color, ROW_ICON))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .ml_1()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(name.clone()))
                        .when(profile.builtin, |el| el.child(tag("内置", muted))),
                )
                .child(detail),
        );

    let editable = profile.editable();
    let model_ = model.clone();
    let edit = (!profile.builtin).then(|| {
        quiet_button(("profile-edit", index), cx)
            .xsmall()
            .icon(Icon::new(AnyIcon::Pencil))
            .tooltip("编辑")
            .on_click(move |_, window, cx| open_edit(model_.clone(), id, window, cx))
    });
    let model_ = model.clone();
    let content = quiet_button(("profile-content", index), cx)
        .xsmall()
        .icon(Icon::new(AnyIcon::Braces))
        .tooltip(if editable { "编辑内容" } else { "查看内容" })
        .on_click(move |_, window, cx| open_content(model_.clone(), id, window, cx));

    h_flex()
        .id(("profile", index))
        .role(Role::ListItem)
        .aria_label(name)
        .aria_selected(selected)
        .px_4()
        .py_2p5()
        .gap_3()
        .when(selected, |el| el.bg(theme.primary.opacity(if theme.is_dark() { 0.12 } else { 0.05 })))
        .when(!selected, |el| el.hover(|s| s.bg(theme.foreground.opacity(0.025))))
        .child(select)
        .children(status)
        .child(h_flex().gap_0p5().children(edit).child(content).child(menu(model, profile, index, count, cx)))
        .into_any_element()
}

/// The row's "⋯": everything that is not choosing or updating it.
fn menu(model: &Entity<Model>, profile: &Profile, index: usize, count: usize, cx: &App) -> impl IntoElement {
    let id = profile.id;
    let builtin = profile.builtin;
    let remote = profile.remote().is_some();
    let model = model.clone();
    quiet_button(("profile-menu", index), cx)
        .xsmall()
        .icon(Icon::new(IconName::Ellipsis))
        .tooltip("更多")
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, _| {
            let action = |label: &'static str, icon: Icon, f: fn(&Entity<Model>, ProfileId, &mut Window, &mut App)| {
                let model = model.clone();
                PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| f(&model, id, window, cx))
            };
            menu.min_w(px(180.))
                .when(remote, |menu| {
                    menu.item(action("复制订阅链接", Icon::new(AnyIcon::Link), |m, id, _, cx| m.update(cx, |m, cx| m.copy_url(id, cx)))).separator()
                })
                .item(action("复制为新配置", Icon::new(AnyIcon::CopyPlus), |m, id, _, cx| m.update(cx, |m, cx| m.duplicate(id, cx))))
                .item(action("导出 JSON…", Icon::new(AppIcon::Export), |m, id, _, cx| m.update(cx, |m, cx| m.export(id, cx))))
                .when(!builtin, |menu| {
                    menu.item(action("在 Finder 中显示", Icon::new(AnyIcon::FolderOpen), |m, id, _, cx| m.update(cx, |m, cx| m.reveal_profile(id, cx))))
                        .separator()
                        .item(action("上移", Icon::new(AnyIcon::ArrowUp), |m, id, _, cx| m.update(cx, |m, cx| m.shift(id, -1, cx))).disabled(index <= 1))
                        .item(action("下移", Icon::new(AnyIcon::ArrowDown), |m, id, _, cx| m.update(cx, |m, cx| m.shift(id, 1, cx))).disabled(index + 1 >= count))
                        .separator()
                        .item(action("删除…", Icon::new(AnyIcon::Trash), |m, id, w, cx| confirm_remove(m.clone(), id, w, cx)))
                })
        })
}
