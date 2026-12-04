//! Adds `applicationShouldTerminate:` to `GPUIApplicationDelegate` (which GPUI omits) so Dock
//! Quit goes through `request_quit`, while still allowing logout, restart, and shutdown.

use std::ffi::c_char;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::App;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, msg_send, sel};
use tokio::sync::mpsc;

use crate::AppModel;

const NS_TERMINATE_CANCEL: usize = 0;
const NS_TERMINATE_NOW: usize = 1;
/// `kCoreEventClass`, `kAEQuitApplication`, `kAEQuitReason`.
const CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
const QUIT_APPLICATION: u32 = u32::from_be_bytes(*b"quit");
const QUIT_REASON: u32 = u32::from_be_bytes(*b"why?");
/// `kAELogOut`, `kAEReallyLogOut`, `kAERestart`, `kAEShutDown`.
const SESSION_ENDING: [u32; 4] =
    [u32::from_be_bytes(*b"logo"), u32::from_be_bytes(*b"rlgo"), u32::from_be_bytes(*b"rest"), u32::from_be_bytes(*b"shut")];

static ALLOWED: AtomicBool = AtomicBool::new(false);
static REQUESTS: OnceLock<mpsc::UnboundedSender<()>> = OnceLock::new();

type ShouldTerminate = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize;

pub fn install(cx: &mut App) {
    let Some(delegate) = AnyClass::get(c"GPUIApplicationDelegate") else {
        tracing::error!("GPUIApplicationDelegate is not registered; Quit from the Dock ends the app at once");
        return;
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    if REQUESTS.set(tx).is_err() {
        return;
    }
    let imp: ShouldTerminate = should_terminate;
    // SAFETY: the signature matches the type encoding: NSUInteger (self, _cmd, id).
    let added = unsafe {
        objc2::ffi::class_addMethod(
            delegate as *const AnyClass as *mut AnyClass,
            sel!(applicationShouldTerminate:),
            std::mem::transmute::<ShouldTerminate, Imp>(imp),
            c"Q@:@".as_ptr() as *const c_char,
        )
    };
    if !added.as_bool() {
        tracing::error!("adding applicationShouldTerminate: to GPUIApplicationDelegate failed");
        return;
    }
    cx.spawn(async move |cx| {
        while rx.recv().await.is_some() {
            cx.update(|cx| {
                if let Some(model) = cx.try_global::<AppModel>().map(|m| m.0.clone()) {
                    crate::request_quit(model, cx);
                }
            });
        }
    })
    .detach();
}

pub fn allow() {
    ALLOWED.store(true, Ordering::SeqCst);
}

unsafe extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> usize {
    if ALLOWED.load(Ordering::SeqCst) || session_ending() {
        return NS_TERMINATE_NOW;
    }
    tracing::info!("termination request from outside the app");
    match REQUESTS.get() {
        Some(requests) if requests.send(()).is_ok() => NS_TERMINATE_CANCEL,
        _ => NS_TERMINATE_NOW,
    }
}

fn session_ending() -> bool {
    // SAFETY: NSAppleEventManager and NSAppleEventDescriptor methods on the main thread. The
    // current event is only borrowed, within this call.
    unsafe {
        let manager: Retained<AnyObject> = msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
        let event: *mut AnyObject = msg_send![&*manager, currentAppleEvent];
        let Some(event) = event.as_ref() else { return false };
        let class: u32 = msg_send![event, eventClass];
        let id: u32 = msg_send![event, eventID];
        if (class, id) != (CORE_EVENT_CLASS, QUIT_APPLICATION) {
            return false;
        }
        let reason: *mut AnyObject = msg_send![event, attributeDescriptorForKeyword: QUIT_REASON];
        let Some(reason) = reason.as_ref() else { return false };
        let reason: u32 = msg_send![reason, enumCodeValue];
        SESSION_ENDING.contains(&reason)
    }
}
