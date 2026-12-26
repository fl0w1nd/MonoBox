use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use app_state::installer;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, Entity, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::widgets::{DIALOG_CHROME, action_button, centered_top, copy, copy_icon, measure, primary_button};
use crate::model::Model;

const FOOTER: f32 = 40.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    App,
    Helper,
    Core,
}

#[derive(Clone)]
pub struct Details {
    pub title: SharedString,
    pub reason: SharedString,
    pub log: Option<SharedString>,
    pub logs: Option<LogSource>,
}

pub fn log_dir(logs: LogSource) -> PathBuf {
    match logs {
        LogSource::App => app_state::paths::log_dir(),
        LogSource::Helper => installer::installed_logs(),
        LogSource::Core => helper_api::core_log_dir(&installer::installed_logs()),
    }
}

pub fn open(model: Entity<Model>, details: Details, window: &mut Window, cx: &mut App) {
    let height = Rc::new(Cell::new(if details.log.is_some() { 360. } else { 40. }));
    window.open_dialog(cx, move |dialog, window, cx| {
        let theme = cx.theme();
        let body = v_flex()
            .relative()
            .gap_3()
            .child(measure(height.clone()))
            .child(div().text_sm().text_color(theme.foreground).whitespace_normal().child(details.reason.clone()))
            .children(details.log.clone().map(|log| {
                div()
                    .id("details-log")
                    .role(Role::Document)
                    .aria_label("日志")
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(px(super::widgets::TILE_RADIUS))
                    .bg(super::widgets::node_background(theme))
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(log)
            }));
        let (label, text) = match &details.log {
            Some(log) => ("复制日志", log.clone()),
            None => ("复制", details.reason.clone()),
        };
        let copy = (!text.is_empty()).then(|| {
            action_button("details-copy", cx)
                .icon(copy_icon("details-copy", cx))
                .label(label)
                .on_click(move |_, _, cx| copy("details-copy", text.to_string(), cx))
        });
        let reveal = details.logs.map(|logs| {
            let model = model.clone();
            action_button("details-logs", cx)
                .label("打开日志目录")
                .on_click(move |_, _, cx| model.update(cx, |m, cx| m.open_dir(log_dir(logs), cx)))
        });
        let close = primary_button("details-close").label("关闭").on_click(|_, window, cx| window.close_dialog(cx));
        let footer = h_flex().gap_2().children(reveal).child(div().flex_1()).children(copy).child(close);
        let top = centered_top(window, height.get() + DIALOG_CHROME + FOOTER);
        dialog
            .title(details.title.clone())
            .w(px(560.))
            .margin_top(top)
            .entrance(DialogEntrance::FadeSlide)
            .child(body)
            .footer(footer)
    });
}
