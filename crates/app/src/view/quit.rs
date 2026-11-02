//! The quit dialog, shown when quitting with the core running and the setting asking: stop the
//! core, keep it running, or stay. Either answer can be remembered as the setting.

use std::cell::Cell;
use std::rc::Rc;

use app_state::profiles::QuitAction;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{App, Entity, InteractiveElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, px};

use super::widgets::{ALERT_HEIGHT, action_button, centered_top, primary_button};
use crate::model::Model;

/// Opens the dialog in `window`, unless it is open already.
pub fn open(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    if model.read(cx).quit_dialog.upgrade().is_some() {
        return;
    }
    // Dropped with the dialog, however it closes (an answer, Esc, the window going away).
    let open = Rc::new(());
    model.update(cx, |m, _| m.quit_dialog = Rc::downgrade(&open));
    let remember = Rc::new(Cell::new(false));
    window.open_dialog(cx, move |dialog, window, cx| {
        let _ = &open;
        let answer = |stop: bool| {
            let (model, remember) = (model.clone(), remember.clone());
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                window.close_dialog(cx);
                model.update(cx, |m, cx| {
                    if remember.get() {
                        m.set_quit_action(if stop { QuitAction::Stop } else { QuitAction::Keep }, cx);
                    }
                    m.quit(stop, cx);
                });
            }
        };
        let cancel = |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| window.close_dialog(cx);
        let remembered = remember.clone();
        let checkbox = Checkbox::new("quit-remember")
            .label("记住我的选择（可在系统页更改）")
            .checked(remember.get())
            .on_click(move |checked, window, _| {
                remembered.set(*checked);
                window.refresh();
            });
        dialog
            .title("退出 gpui-box")
            .w(px(440.))
            .margin_top(centered_top(window, ALERT_HEIGHT + 40.))
            .entrance(DialogEntrance::FadeSlide)
            .overlay_closable(false)
            .child(
                v_flex()
                    .id("quit-dialog")
                    .role(Role::Group)
                    .aria_label("退出 gpui-box")
                    .gap_3()
                    .child(div().text_sm().text_color(cx.theme().muted_foreground).child("核心仍在运行，是否立即停止？"))
                    .child(checkbox),
            )
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(action_button("quit-cancel", cx).label("取消").on_click(cancel))
                    .child(action_button("quit-keep", cx).label("在后台保持运行").on_click(answer(false)))
                    .child(primary_button("quit-stop").label("立即停止").on_click(answer(true))),
            )
    });
}
