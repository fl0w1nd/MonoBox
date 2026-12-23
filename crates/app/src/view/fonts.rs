use std::rc::Rc;

use gpui_kit::component::Theme;
use gpui_kit::{App, FontFallbacks, Styled, Window, base::Root};

const UI_FONT: &str = "Microsoft YaHei UI";

pub(super) fn init(cx: &mut App) {
    let text_system = cx.text_system();
    let resolved = text_system.get_font_for_id(text_system.resolve_font(&gpui_kit::font(UI_FONT)));
    if !resolved.is_some_and(|font| font.family == UI_FONT) {
        return;
    }
    Theme::update(cx, |theme| {
        theme.font_family = UI_FONT.into();
        Rc::make_mut(&mut theme.light_theme).font_family = Some(UI_FONT.into());
        Rc::make_mut(&mut theme.dark_theme).font_family = Some(UI_FONT.into());
    });
}

pub(crate) fn configure_window(window: &mut Window, cx: &mut App) {
    window.defer(cx, |window, cx| {
        if let Some(Some(root)) = window.root::<Root>() {
            root.update(cx, |root, _| root.text_style().font_fallbacks = Some(FontFallbacks::from_fonts(vec![UI_FONT.into()])));
        }
    });
}
