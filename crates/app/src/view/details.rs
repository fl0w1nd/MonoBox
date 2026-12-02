//! The details of a failure, for the failure banner, the event rows and the GUI's last panic: how it
//! ended in full, the log lines that came with it, and the way to its log directory.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use app_state::events::LogSource;
use app_state::installer;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, Entity, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::widgets::{DIALOG_CHROME, action_button, centered_top, copy, copy_icon, measure, primary_button};
use crate::model::Model;

/// The footer's buttons and the gap above them.
const FOOTER: f32 = 40.;

#[derive(Clone)]
pub struct Details {
    pub title: SharedString,
    pub reason: SharedString,
    pub log: Option<SharedString>,
    pub logs: LogSource,
}

pub fn log_dir(logs: LogSource) -> PathBuf {
    match logs {
        LogSource::Helper => installer::installed_logs(),
        LogSource::App => app_state::paths::log_dir(),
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
        let copy = details.log.clone().map(|log| {
            action_button("details-copy", cx)
                .icon(copy_icon("details-copy", cx))
                .label("复制日志")
                .on_click(move |_, _, cx| copy("details-copy", log.to_string(), cx))
        });
        let (model, logs) = (model.clone(), details.logs);
        let reveal = action_button("details-logs", cx)
            .label("打开日志目录")
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.open_dir(log_dir(logs), cx)));
        let close = primary_button("details-close").label("关闭").on_click(|_, window, cx| window.close_dialog(cx));
        let footer = h_flex().gap_2().child(reveal).child(div().flex_1()).children(copy).child(close);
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
