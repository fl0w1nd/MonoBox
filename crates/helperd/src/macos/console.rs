//! Whether the owner is the console user, followed through the `State:/Users/ConsoleUser`
//! notification of the SystemConfiguration dynamic store. Fast user switching and logging out
//! change the console user; locking the screen does not.

use system_configuration::core_foundation::array::CFArray;
use system_configuration::core_foundation::base::TCFType;
use system_configuration::core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
use system_configuration::core_foundation::string::CFString;
use system_configuration::dynamic_store::{SCDynamicStore, SCDynamicStoreBuilder, SCDynamicStoreCallBackContext};
use system_configuration::sys::dynamic_store_copy_specific::SCDynamicStoreCopyConsoleUser;
use tokio::sync::watch;

/// Whether `owner` is the console user now; with nobody logged in (or the login window) it is not.
pub fn is_console_user(owner: u32) -> bool {
    let mut uid: libc::uid_t = libc::uid_t::MAX;
    // SAFETY: a NULL store opens a temporary session; the name is +1 or NULL.
    let name = unsafe { SCDynamicStoreCopyConsoleUser(std::ptr::null_mut(), &mut uid, std::ptr::null_mut()) };
    if name.is_null() {
        return false;
    }
    // SAFETY: owned from here on and released on drop.
    drop(unsafe { CFString::wrap_under_create_rule(name) });
    uid == owner
}

/// Follows whether `owner` is the console user, on a thread of its own running the notification's
/// run loop for the life of the process. Starts with the current value.
pub fn watch(owner: u32) -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(is_console_user(owner));
    let spawned = std::thread::Builder::new().name("console-user".into()).spawn(move || {
        if let Err(error) = run(owner, tx) {
            tracing::error!(error, "following the console user");
        }
    });
    if let Err(error) = spawned {
        tracing::error!(%error, "following the console user");
    }
    rx
}

struct Watch {
    owner: u32,
    tx: watch::Sender<bool>,
}

fn changed(_: SCDynamicStore, _: CFArray<CFString>, watch: &mut Watch) {
    let user_session_active = is_console_user(watch.owner);
    watch.tx.send_if_modified(|current| std::mem::replace(current, user_session_active) != user_session_active);
}

/// Never returns unless setting up the notification fails.
fn run(owner: u32, tx: watch::Sender<bool>) -> Result<(), &'static str> {
    let store = SCDynamicStoreBuilder::new("gpui-box-helperd")
        .callback_context(SCDynamicStoreCallBackContext {
            callout: changed,
            info: Watch { owner, tx: tx.clone() },
        })
        .build();
    let keys = CFArray::from_CFTypes(&[CFString::from_static_string("State:/Users/ConsoleUser")]);
    let patterns = CFArray::<CFString>::from_CFTypes(&[]);
    if !store.set_notification_keys(&keys, &patterns) {
        return Err("SCDynamicStoreSetNotificationKeys failed");
    }
    let source = store.create_run_loop_source();
    // SAFETY: the default mode is a valid run loop mode.
    CFRunLoop::get_current().add_source(&source, unsafe { kCFRunLoopDefaultMode });
    // Re-read after registration to cover a change since the first read.
    let user_session_active = is_console_user(owner);
    tx.send_if_modified(|current| std::mem::replace(current, user_session_active) != user_session_active);
    CFRunLoop::run_current();
    drop((source, store));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stranger_is_never_the_console_user() {
        assert!(!is_console_user(u32::MAX - 1));
    }

    #[tokio::test]
    async fn the_watch_starts_with_the_current_value() {
        let uid = unsafe { libc::getuid() };
        let rx = watch(uid);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(*rx.borrow(), is_console_user(uid));
    }
}
