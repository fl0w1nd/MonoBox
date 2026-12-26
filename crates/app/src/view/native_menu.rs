use std::cell::Cell;

use block2::RcBlock;
use gpui_kit::assets::IconNamed;
use gpui_kit::{App, Pixels, Point, Window};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send, sel};
use objc2_app_kit::{NSControlStateValueOn, NSEventModifierFlags, NSImage, NSMenu, NSMenuItem, NSView};
use objc2_foundation::{NSData, NSPoint, NSRunLoop, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::menu::{Command, Entry, Items, MenuItem};
use crate::assets::AppIcon;

const ICON: f64 = 16.;
const UNPICKED: isize = -1;

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MonoBoxMenuTarget"]
    #[ivars = Cell<isize>]
    struct Target;

    impl Target {
        #[unsafe(method(pick:))]
        fn pick(&self, item: &NSMenuItem) {
            self.ivars().set(item.tag());
        }
    }
);

impl Target {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(Cell::new(UNPICKED));
        // SAFETY: `NSObject`'s `init` takes no arguments.
        unsafe { msg_send![super(this), init] }
    }
}

pub fn view(window: &Window) -> Option<Retained<NSView>> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw() else { return None };
    // SAFETY: the handle holds the view of `window`, which is alive.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast()) }
}

pub fn show(items: Items, at: Point<Pixels>, closed: impl FnOnce(&mut App) + 'static, window: &Window, cx: &App) {
    let Some(view) = view(window) else { return };
    let mtm = MainThreadMarker::new().expect("menus open on the main thread");
    let target = Target::new();
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for (index, entry) in items.entries.iter().enumerate() {
        match entry {
            Entry::Separator => menu.addItem(&NSMenuItem::separatorItem(mtm)),
            Entry::Item(item) => menu.addItem(&native_item(item, index, &items, &target, window, cx, mtm)),
        }
    }
    let location = NSPoint::new(f64::from(at.x), view.bounds().size.height - f64::from(at.y));

    let (handle, cx) = (window.window_handle(), cx.to_async());
    let track = Cell::new(Some(move || {
        menu.popUpMenuPositioningItem_atLocation_inView(None, location, Some(&view));
        let picked = usize::try_from(target.ivars().get()).ok();
        let Items { mut entries, focus, .. } = items;
        cx.update(|cx| {
            closed(cx);
            handle
                .update(cx, |_, window, cx| {
                    if let Some(Entry::Item(item)) = picked.map(|index| entries.swap_remove(index)) {
                        match item.command {
                            Command::Run(run) => run(window, cx),
                            Command::Action(action) => {
                                if let Some(focus) = &focus {
                                    focus.focus(window, cx);
                                }
                                window.dispatch_action(action, cx);
                            }
                        }
                    }
                    window.refresh();
                })
                .ok();
        });
    }));
    let block = RcBlock::new(move || {
        if let Some(track) = track.take() {
            track();
        }
    });
    // GPUI runs its tasks on the main dispatch queue, which stays blocked while one of them tracks a menu, so tracking starts from the run loop.
    // SAFETY: the block is scheduled and run on the main thread.
    unsafe { NSRunLoop::mainRunLoop().performBlock(&block) };
}

fn native_item(item: &MenuItem, index: usize, items: &Items, target: &Target, window: &Window, cx: &App, mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    let native = NSMenuItem::new(mtm);
    native.setTitle(&NSString::from_str(&item.label));
    native.setEnabled(!item.disabled);
    native.setTag(index as isize);
    // SAFETY: `target` implements `pick:` and lives until tracking ends.
    unsafe {
        native.setTarget(Some(AsRef::<AnyObject>::as_ref(target)));
        native.setAction(Some(sel!(pick:)));
    }
    if item.checked {
        native.setState(NSControlStateValueOn);
    }
    if let Some(icon) = item.icon {
        native.setImage(image(icon, cx).as_deref());
        show_image(&native);
    }
    if let (Command::Action(action), Some(focus)) = (&item.command, &items.focus)
        && let Some(binding) = window.highest_precedence_binding_for_action_in(action.as_ref(), focus)
        && let [keystroke] = binding.keystrokes()
    {
        let modifiers = keystroke.modifiers();
        let mask = [
            (modifiers.platform, NSEventModifierFlags::Command),
            (modifiers.shift, NSEventModifierFlags::Shift),
            (modifiers.alt, NSEventModifierFlags::Option),
            (modifiers.control, NSEventModifierFlags::Control),
        ];
        native.setKeyEquivalent(&NSString::from_str(keystroke.key()));
        native.setKeyEquivalentModifierMask(mask.into_iter().filter(|(held, _)| *held).map(|(_, flag)| flag).collect());
    }
    native
}

fn image(icon: AppIcon, cx: &App) -> Option<Retained<NSImage>> {
    let svg = cx.asset_source().load(&icon.path()).ok().flatten()?;
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&svg))?;
    image.setSize(NSSize::new(ICON, ICON));
    image.setTemplate(true);
    Some(image)
}

// AppKit 27 and later may hide menu images when their visibility preference is automatic.
pub fn show_image(item: &NSMenuItem) {
    if item.respondsToSelector(sel!(setPreferredImageVisibility:)) {
        const VISIBLE: isize = 1;
        // SAFETY: the selector exists, as checked; it takes an `NSInteger`.
        unsafe {
            let _: () = msg_send![item, setPreferredImageVisibility: VISIBLE];
        }
    }
}
