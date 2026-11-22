//! The quit dialog, shown when quitting with the core running: stop the core and quit, or stay.

use std::rc::Rc;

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
    window.open_dialog(cx, move |dialog, window, cx| {
        let _ = &open;
        let model = model.clone();
        let stop = move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
            window.close_dialog(cx);
            model.update(cx, |m, cx| m.quit(cx));
        };
        let cancel = |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| window.close_dialog(cx);
        dialog
            .title("退出 gpui-box")
            .w(px(440.))
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .overlay_closable(false)
            .child(
                v_flex()
                    .id("quit-dialog")
                    .role(Role::Group)
                    .aria_label("退出 gpui-box")
                    .child(div().text_sm().text_color(cx.theme().muted_foreground).child("核心仍在运行，是否立即停止？")),
            )
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(action_button("quit-cancel", cx).label("取消").on_click(cancel))
                    .child(primary_button("quit-stop").label("停止并退出").on_click(stop)),
            )
    });
}
