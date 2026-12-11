#[cfg(windows)]
use std::rc::Rc;

#[cfg(windows)]
use gpui_kit::component::Theme;
use gpui_kit::{AnyWindowHandle, App, FontFallbacks, Styled, base::Root};

#[cfg(windows)]
const UI_FONT: &str = "Microsoft YaHei UI";
const EMOJI_FONT: &str = "Twemoji Mozilla";
const EMOJI_BYTES: &[u8] = include_bytes!("../../assets/fonts/Twemoji.Mozilla.ttf");

#[cfg(target_os = "macos")]
pub(super) fn init(_: &mut App) {
    use objc2_core_foundation::CFData;
    use objc2_core_graphics::{CGDataProvider, CGFont};

    let data = CFData::from_static_bytes(EMOJI_BYTES);
    let registered = CGDataProvider::with_cf_data(Some(&data))
        .and_then(|provider| CGFont::with_data_provider(&provider))
        .is_some_and(|font| {
            #[allow(deprecated)]
            // SAFETY: Core Text accepts a null error output and retains the registered font.
            unsafe { objc2_core_text::CTFontManagerRegisterGraphicsFont(&font, std::ptr::null_mut()) }
        });
    if !registered {
        tracing::warn!("could not register {EMOJI_FONT}");
    }
}

#[cfg(windows)]
pub(super) fn init(cx: &mut App) {
    let text_system = cx.text_system();
    if let Err(error) = text_system.add_fonts(vec![std::borrow::Cow::Borrowed(EMOJI_BYTES)]) {
        tracing::warn!(%error, "could not register {EMOJI_FONT}");
    }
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

pub(super) fn fallbacks() -> FontFallbacks {
    FontFallbacks::from_fonts(vec![
        EMOJI_FONT.into(),
        #[cfg(windows)]
        UI_FONT.into(),
    ])
}

pub(crate) fn configure_window(window: AnyWindowHandle, cx: &mut App) {
    window.downcast::<Root>().expect("window root").update(cx, |root, _, _| {
        root.text_style().font_fallbacks = Some(fallbacks());
    }).expect("window font fallbacks");
}

#[cfg(all(test, windows))]
#[test]
fn bundled_flags_shape_as_color_glyphs() -> gpui_kit::Result<()> {
    use gpui_kit::{FontRun, RenderGlyphParams, font, point, px};

    let platform = gpui_kit::platform::current_platform(false);
    let text_system = platform.text_system();
    text_system.add_fonts(vec![std::borrow::Cow::Borrowed(EMOJI_BYTES)])?;
    let emoji_id = text_system.font_id(&font(EMOJI_FONT))?;
    let mut ui_font = font(UI_FONT);
    ui_font.fallbacks = Some(fallbacks());
    let font_id = text_system.font_id(&ui_font)?;
    let flags = ["🇸🇬 SG", "🇯🇵 JPN", "🇺🇸 US"];
    for text in flags {
        let line = text_system.layout_line(text, px(12.), &[FontRun { len: text.len(), font_id }]);
        assert_eq!(line.runs.first().map(|run| run.font_id), Some(emoji_id), "{text}: {:?}", line.runs);
        let flag_glyphs: Vec<_> = line.runs.iter().flat_map(|run| &run.glyphs)
            .filter(|glyph| glyph.index < "🇸🇬".len()).collect();
        assert_eq!(flag_glyphs.len(), 1, "{text}: {flag_glyphs:?}");
        assert!(flag_glyphs[0].is_emoji, "{text}: {flag_glyphs:?}");
        let params = RenderGlyphParams {
            font_id: emoji_id,
            glyph_id: flag_glyphs[0].id,
            font_size: px(12.),
            subpixel_variant: point(0, 0),
            scale_factor: 1.0,
            is_emoji: true,
            subpixel_rendering: false,
            dilation: 0,
        };
        let bounds = text_system.glyph_raster_bounds(&params)?;
        assert!(bounds.size.width.0 > 0 && bounds.size.height.0 > 0, "{text}: {bounds:?}");
    }
    Ok(())
}
