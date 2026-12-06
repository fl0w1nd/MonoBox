use std::cell::Cell;
use std::rc::Rc;

use app_state::format;
use app_state::updater::install::Method;
use app_state::Error;
use app_state::updater::{Channel, Manifest, Version};
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Div, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, img, px, relative,
};

use super::widgets::RaisedButton as _;
use super::widgets::{
    CHIP_RADIUS, DIALOG_CHROME, TILE_RADIUS, action_button, centered_top, measure, node_background, primary_button, recessed_border, sky_color,
    tabular, tint_ink, word_fill,
};
use crate::assets::{AppIcon, logo};
use crate::model::{Download, Model, Shown};

const WIDTH: f32 = 480.;
const FOOTER: f32 = 40.;
const NOTES_HEIGHT: f32 = 300.;
const RELEASE_LOGO: f32 = 44.;
const LATEST_LOGO: f32 = 48.;

/// With `check`, starts a check whose failure the dialog shows; without it, opens only on
/// something to show.
pub fn open(model: Entity<Model>, check: bool, window: &mut Window, cx: &mut App) {
    if check {
        model.update(cx, |m, cx| m.check_update(true, cx));
    } else if model.read(cx).app_update.has_result() {
        model.update(cx, |m, cx| {
            m.app_update.clear_failed_check();
            cx.notify();
        });
    } else {
        return;
    }
    if model.read(cx).update_dialog.upgrade().is_some() {
        return;
    }
    // Dropped with the dialog, however it closes.
    let open = Rc::new(());
    model.update(cx, |m, _| m.update_dialog = Rc::downgrade(&open));
    let height = Rc::new(Cell::new(120.));
    window.open_dialog(cx, move |dialog, window, cx| {
        let _ = &open;
        let (body, footer) = content(&model, cx);
        // Stays until the install quits the app or its failure shows here.
        let closable = !model.read(cx).app_update.installing;
        dialog
            .title("软件更新")
            .w(px(WIDTH))
            .margin_top(centered_top(window, height.get() + DIALOG_CHROME + FOOTER))
            .entrance(DialogEntrance::FadeSlide)
            .overlay_closable(closable)
            .keyboard(closable)
            .close_button(closable)
            .child(v_flex().id("update-dialog").role(Role::Group).aria_label("软件更新").relative().child(measure(height.clone())).child(body))
            .footer(footer)
    });
}

fn content(model: &Entity<Model>, cx: &App) -> (AnyElement, AnyElement) {
    let m = model.read(cx);
    let theme = cx.theme();
    let footer = |buttons: Vec<Button>| h_flex().w_full().justify_end().gap_2().children(buttons).into_any_element();
    match m.app_update.shown() {
        Shown::Release(manifest) => (release(m, manifest, cx), release_footer(model, m, cx)),
        Shown::Checking => (checking(theme), footer(vec![close("update-close", "关闭", cx)])),
        Shown::Latest => (latest(theme), footer(vec![primary_button("update-ok").label("好").on_click(|_, window, cx| window.close_dialog(cx))])),
        Shown::Failed(error) => {
            let model = model.clone();
            let retry = primary_button("update-retry").label("重试").on_click(move |_, _, cx| model.update(cx, |m, cx| m.check_update(true, cx)));
            (failed(error, theme), footer(vec![close("update-close", "关闭", cx), retry]))
        }
    }
}

fn close(id: &'static str, label: &'static str, cx: &App) -> Button {
    action_button(id, cx).label(label).on_click(|_, window, cx| window.close_dialog(cx))
}

fn centered() -> Div {
    v_flex().w_full().items_center().py_5().gap_1()
}

fn checking(theme: &Theme) -> AnyElement {
    centered()
        .gap_3()
        .child(Spinner::new().color(theme.muted_foreground).with_size(px(20.)))
        .child(div().text_sm().text_color(theme.muted_foreground).child("正在检查更新…"))
        .into_any_element()
}

fn latest(theme: &Theme) -> AnyElement {
    centered()
        .child(img(logo(theme.is_dark(), LATEST_LOGO)).size(px(LATEST_LOGO)).mb_2())
        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("已是最新版本"))
        .child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(format!("MonoBox {}", Version::current())))
        .into_any_element()
}

fn failed(error: &Error, theme: &Theme) -> AnyElement {
    centered()
        .child(Icon::new(AppIcon::Warning).size(px(28.)).text_color(theme.danger).mb_2())
        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("检查更新失败"))
        .children(error.summary().map(|summary| div().text_xs().text_color(theme.muted_foreground).whitespace_normal().child(summary)))
        .into_any_element()
}

fn release(m: &Model, manifest: &Manifest, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let update = &m.app_update;
    let muted = theme.muted_foreground;
    let asset = update.asset();
    let date = manifest.pub_date.split('T').next().unwrap_or_default().to_owned();

    let beta = div()
        .flex_shrink_0()
        .px_1p5()
        .rounded(px(CHIP_RADIUS))
        .bg(word_fill(theme.warning))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(tint_ink(theme.warning, theme))
        .child("Beta");
    let title = h_flex()
        .gap_2()
        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(format!("MonoBox {}", manifest.version)))
        .when(manifest.channel == Channel::Beta, |el| el.child(beta));
    let facts = h_flex().gap_3().text_xs().text_color(muted).font_features(tabular()).children((!date.is_empty()).then_some(date)).children(asset.map(|asset| format::bytes(asset.size)));
    let head = h_flex()
        .gap_3()
        .child(img(logo(theme.is_dark(), RELEASE_LOGO)).size(px(RELEASE_LOGO)).flex_shrink_0())
        .child(v_flex().min_w_0().gap_0p5().child(title).child(facts));

    // Keyed by version, so another release's notes start at the top.
    let notes = (!manifest.notes.trim().is_empty()).then(|| {
        let id = SharedString::from(format!("update-notes-{}", manifest.version));
        div()
            .id(ElementId::Name(id.clone()))
            .role(Role::Document)
            .aria_label("更新说明")
            .max_h(px(NOTES_HEIGHT))
            .overflow_y_scroll()
            .px_4()
            .py_3()
            .rounded(px(TILE_RADIUS))
            .bg(node_background(theme))
            .border_1()
            .border_color(recessed_border(theme))
            .text_sm()
            .child(TextView::markdown(id, manifest.notes.clone()))
    });

    let note = |text: String, color| div().text_xs().text_color(color).whitespace_normal().child(text).into_any_element();
    let mut status: Vec<AnyElement> = Vec::new();
    match (asset, &update.method) {
        (None, _) => status.push(note("当前平台暂无安装包".into(), muted)),
        (Some(_), Method::Save(reason)) => status.push(note(format!("{}，下载后手动替换", reason.text()), muted)),
        (Some(_), _) => {}
    }
    if asset.is_some() {
        match &update.download {
            Download::Running { progress, .. } => {
                let p = *progress.borrow();
                status.push(progress_bar(p.downloaded, p.total, p.rate, theme));
            }
            Download::Failed(error) => status.push(note(error.summary().unwrap_or_else(|| "下载失败".into()), theme.danger)),
            Download::Done(path) if matches!(update.method, Method::Save(_)) => status.push(
                div()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(muted)
                    .whitespace_normal()
                    .child(app_state::paths::display_path(path))
                    .into_any_element(),
            ),
            Download::Done(_) | Download::Idle => {}
        }
        if let (Download::Done(_), Some(error)) = (&update.download, &update.install_error) {
            status.push(note(error.summary().unwrap_or_else(|| "安装失败".into()), theme.danger));
        }
    }

    v_flex()
        .gap_4()
        .child(head)
        .children(notes)
        .when(!status.is_empty(), |el| el.child(v_flex().id("update-status").role(Role::Status).gap_2().children(status)))
        .into_any_element()
}

fn release_footer(model: &Entity<Model>, m: &Model, cx: &App) -> AnyElement {
    let update = &m.app_update;
    let ignored = m.update_notice().is_none();
    let model_ = model.clone();
    let ignore = action_button("update-ignore", cx).label(if ignored { "已忽略" } else { "忽略此版本" }).disabled_raised(ignored || update.installing).on_click(move |_, window, cx| {
        model_.update(cx, |m, cx| m.ignore_update(cx));
        window.close_dialog(cx);
    });
    let release_url = update.available.as_ref().map(|a| a.release_url.clone()).unwrap_or_default();
    let github = action_button("update-github", cx).icon(Icon::new(AppIcon::ExternalLink)).label("GitHub").on_click(move |_, _, cx| cx.open_url(&release_url));

    let model_ = model.clone();
    let right = match (&update.download, update.asset()) {
        (Download::Running { .. }, _) => vec![
            action_button("update-cancel", cx).label("取消").on_click(move |_, _, cx| model_.update(cx, |m, cx| m.cancel_update_download(cx))),
            primary_button("update-background").label("后台下载").on_click(|_, window, cx| window.close_dialog(cx)),
        ],
        (Download::Done(_), Some(_)) if update.file_missing() => vec![
            close("update-later", "稍后", cx),
            primary_button("update-redownload")
                .icon(Icon::new(AppIcon::Download))
                .label("重新下载")
                .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.redownload_update(cx))),
        ],
        (Download::Done(_), Some(_)) => {
            let save = matches!(update.method, Method::Save(_));
            let install = primary_button("update-install")
                .icon(Icon::new(if save { AppIcon::ChooseFile } else { AppIcon::Refresh }))
                .label(if save { "显示文件" } else { "重启并安装" })
                .loading(update.installing)
                .disabled_raised(update.installing)
                .on_click(move |_, _, cx| model_.update(cx, |m, cx| m.install_update(cx)));
            vec![close("update-later", "稍后", cx).disabled_raised(update.installing), install]
        }
        (_, asset) => {
            let download = asset.map(|_| {
                primary_button("update-download").icon(Icon::new(AppIcon::Download)).label("下载更新").on_click(move |_, _, cx| model_.update(cx, |m, cx| m.download_update(cx)))
            });
            std::iter::once(close("update-later", "稍后", cx)).chain(download).collect()
        }
    };
    h_flex().w_full().gap_2().child(ignore).child(github).child(div().flex_1()).children(right).into_any_element()
}

fn progress_bar(downloaded: u64, total: u64, rate: u64, theme: &Theme) -> AnyElement {
    let fraction = if total == 0 { 0. } else { (downloaded as f32 / total as f32).clamp(0., 1.) };
    v_flex()
        .id("update-progress")
        .role(Role::ProgressIndicator)
        .gap_1()
        .child(div().h(px(6.)).w_full().rounded_full().bg(node_background(theme)).child(div().h_full().w(relative(fraction)).rounded_full().bg(sky_color())))
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .font_features(tabular())
                .text_color(theme.muted_foreground)
                .child(format!("{} / {}", format::bytes(downloaded), format::bytes(total)))
                .child(format::rate(rate)),
        )
        .into_any_element()
}
