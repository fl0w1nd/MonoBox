//! The details of a failure, for the failure card and the event rows: how it ended in full, the
//! log lines that came with it, and the way to its log directory.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use app_state::events::Logs;
use app_state::installer;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, ClipboardItem, Entity, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::widgets::{DIALOG_CHROME, action_button, centered_top, measure, primary_button};
use crate::model::Model;

/// The footer's buttons and the gap above them.
const FOOTER: f32 = 40.;

#[derive(Clone)]
pub struct Details {
    pub title: SharedString,
    pub reason: SharedString,
    pub log: Option<SharedString>,
    pub logs: Logs,
}

pub fn log_dir(logs: Logs) -> PathBuf {
    match logs {
        Logs::Helper => PathBuf::from(installer::INSTALLED_LOGS),
        Logs::App => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Library/Logs/gpui-box"),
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
                    .rounded_lg()
                    .bg(theme.muted.opacity(0.6))
                    .border_1()
                    .border_color(theme.border.opacity(0.7))
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(log)
            }));
        let copy = details.log.clone().map(|log| {
            action_button("details-copy", cx).label("复制日志").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(log.to_string()));
            })
        });
        let (model, logs) = (model.clone(), details.logs);
        let reveal = action_button("details-logs", cx)
            .label("打开日志目录")
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.reveal(log_dir(logs), cx)));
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
