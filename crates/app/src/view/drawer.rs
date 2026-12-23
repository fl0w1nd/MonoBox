use gpui_kit::component::{ActiveTheme, WindowExt};
use gpui_kit::{AnyView, App, FontWeight, InteractiveElement, ParentElement, SharedString, Styled, Window, div, px};

const MIN_WIDTH: f32 = 360.;
const MAX_WIDTH: f32 = 560.;
const WIDTH_FACTOR: f32 = 0.4;
pub const PADDING_X: f32 = 16.;

fn width(window: &Window) -> f32 {
    (f32::from(window.viewport_size().width) * WIDTH_FACTOR).clamp(MIN_WIDTH, MAX_WIDTH)
}

pub fn content_width(window: &Window) -> f32 {
    width(window) - 2. * PADDING_X
}

pub fn open(title: impl Into<SharedString>, content: impl Into<AnyView>, window: &mut Window, cx: &mut App) {
    let (title, content) = (title.into(), content.into());
    // gpui-component occludes the sheet's focus target with the panel's hitbox.
    let [title_focus, content_focus] = [cx.focus_handle(), cx.focus_handle()];
    window.open_sheet(cx, move |sheet, window, cx| {
        let hairline = super::widgets::hairline(cx.theme());
        sheet
            .title(div().flex_1().track_focus(&title_focus).text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title.clone()))
            .size(px(width(window)))
            .px_0()
            .border_color(hairline)
            .child(div().size_full().track_focus(&content_focus).child(content.clone()))
    });
}
