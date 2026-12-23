use std::sync::Arc;

use gpui_kit::{App, Asset, Hsla, IntoElement, RenderImage, RenderOnce, Styled, Window, img, px};
use image::{Frame, RgbaImage};

use super::dashboard::glyph;
use crate::assets::AppIcon;

#[derive(IntoElement)]
pub(super) struct ApplicationIcon {
    pub path: Option<String>,
    pub muted: Hsla,
}

impl RenderOnce for ApplicationIcon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let icon = self.path.as_ref().and_then(|path| window.use_asset::<ApplicationIcon>(path, cx)).flatten();
        match icon {
            Some(image) => img(image).size(px(18.)).flex_shrink_0().into_any_element(),
            None => glyph(AppIcon::AppWindow, 18., self.muted).into_any_element(),
        }
    }
}

impl Asset for ApplicationIcon {
    type Source = String;
    type Output = Option<Arc<RenderImage>>;

    #[expect(clippy::manual_async_fn, reason = "an async fn captures the App, which is not Send")]
    fn load(path: String, _: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        async move { Some(Arc::new(RenderImage::new([Frame::new(read_icon(&path)?)]))) }
    }
}

#[cfg(target_os = "macos")]
fn read_icon(path: &str) -> Option<RgbaImage> {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSWorkspace;
    use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    if !path.ends_with(".app") {
        return None;
    }
    autoreleasepool(|_| {
        const SIDE: usize = 36;
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path));
        let rect = NSRect::new(NSPoint::default(), NSSize::new(SIDE as f64, SIDE as f64));
        let mut proposed = rect;
        let image = unsafe { icon.CGImageForProposedRect_context_hints(&mut proposed, None, None) }?;
        let mut pixels = RgbaImage::new(SIDE as u32, SIDE as u32);
        let space = CGColorSpace::new_device_rgb()?;
        let format = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
        // SAFETY: The context borrows the entire BGRA buffer until dropped before pixel access.
        let context = unsafe { CGBitmapContextCreate(pixels.as_mut_ptr().cast(), SIDE, SIDE, 8, SIDE * 4, Some(&space), format) }?;
        CGContext::draw_image(Some(&context), rect, Some(&image));
        drop(context);
        for pixel in pixels.pixels_mut() {
            let alpha = pixel[3];
            if alpha != 0 && alpha != 255 {
                for channel in &mut pixel.0[..3] {
                    *channel = (u16::from(*channel) * 255 / u16::from(alpha)).min(255) as u8;
                }
            }
        }
        Some(pixels)
    })
}

#[cfg(windows)]
fn read_icon(path: &str) -> Option<RgbaImage> {
    use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory, WICConvertBitmapSource};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGetFileInfoW};
    use windows::core::{HSTRING, Owned};

    let load = || unsafe {
        let mut info = SHFILEINFOW::default();
        if SHGetFileInfoW(&HSTRING::from(path), Default::default(), Some(&mut info), size_of::<SHFILEINFOW>() as u32, SHGFI_ICON) == 0 {
            return None;
        }
        let icon = Owned::new(info.hIcon);
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let bitmap = factory.CreateBitmapFromHICON(*icon).ok()?;
        let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &bitmap).ok()?;
        let (mut width, mut height) = (0, 0);
        source.GetSize(&mut width, &mut height).ok()?;
        let mut pixels = RgbaImage::new(width, height);
        source.CopyPixels(std::ptr::null(), width * 4, pixels.as_mut()).ok()?;
        Some(pixels)
    };
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return None;
        }
        let result = load();
        CoUninitialize();
        result
    }
}

#[cfg(test)]
#[test]
fn system_application_has_visible_icon_pixels() {
    #[cfg(target_os = "macos")]
    let path = "/System/Library/CoreServices/Finder.app".to_owned();
    #[cfg(windows)]
    let path = format!(r"{}\explorer.exe", std::env::var("SystemRoot").unwrap());
    let icon = read_icon(&path).unwrap();
    assert!(icon.pixels().any(|pixel| pixel[3] != 0));
}
