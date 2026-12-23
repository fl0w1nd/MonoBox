use std::time::Duration;

use app_state::updater::install::Method;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt, App, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, img, px,
};

use super::widgets::RaisedButton as _;
use super::update_dialog;
use super::widgets::{NOTICE_INSET, POPOVER_RADIUS, action_button, popover_shadow, primary_button, quiet_button};
use crate::assets::logo;
use crate::model::Model;

const WIDTH: f32 = 300.;
const LOGO: f32 = 32.;

pub fn banner(model: &Entity<Model>, m: &Model, cx: &App) -> Option<impl IntoElement> {
    let manifest = m.downloaded_notice()?;
    let theme = cx.theme();
    let update = &m.app_update;
    let version = manifest.version;
    let title = format!("MonoBox {version}");
    let state = if update.file_missing() { "安装包已丢失" } else { "已下载" };

    let model_ = model.clone();
    let notes = quiet_button("update-banner-notes", cx).label("更新说明").on_click(move |_, window, cx| update_dialog::open(model_.clone(), false, window, cx));
    let model_ = model.clone();
    let ignore = action_button("update-banner-ignore", cx)
        .label("忽略此版本")
        .disabled_raised(update.installing)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.ignore_update(cx)));
    let model_ = model.clone();
    let later = action_button("update-banner-later", cx)
        .label("稍后")
        .disabled_raised(update.installing)
        .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.postpone_update(cx)));
    let model_ = model.clone();
    let install = if update.file_missing() {
        primary_button("update-banner-redownload").label("重新下载").on_click(move |_, _, cx| model_.update(cx, |m, cx| m.redownload_update(cx)))
    } else {
        primary_button("update-banner-install")
            .label(if matches!(update.method, Method::Save(_)) { "显示文件" } else { "立即安装" })
            .loading(update.installing)
            .disabled_raised(update.installing)
            .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.install_update(cx)))
    };

    let error = update.install_error.as_ref().filter(|_| !update.file_missing()).map(|error| {
        div().text_xs().text_color(theme.danger).whitespace_normal().child(error.summary().unwrap_or_else(|| "安装失败".into()))
    });

    Some(
        v_flex()
            .id(ElementId::Name(SharedString::from(format!("update-banner-{version}"))))
            .role(Role::Status)
            .aria_label(SharedString::from(format!("{title} {state}")))
            .occlude()
            .absolute()
            .left(px(NOTICE_INSET))
            .bottom(px(NOTICE_INSET))
            .w(px(WIDTH))
            .p_3()
            .gap_3()
            .rounded(px(POPOVER_RADIUS))
            .bg(theme.popover)
            .shadow(popover_shadow(theme))
            .text_sm()
            .child(
                h_flex()
                    .gap_3()
                    .child(img(logo(theme.is_dark(), LOGO)).size(px(LOGO)).flex_shrink_0())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(state)),
                    )
                    .child(notes),
            )
            .children(error)
            .child(h_flex().gap_2().child(ignore).child(later).child(div().flex_1()).child(install))
            .with_animation(
                ElementId::Name(SharedString::from(format!("update-banner-in-{version}"))),
                Animation::new(Duration::from_millis(180)).with_easing(|t: f32| 1. - (1. - t).powi(3)),
                |banner, delta| banner.bottom(px(NOTICE_INSET - 8. * (1. - delta))).opacity(delta),
            ),
    )
}
