use std::io;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSError};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

const fn four_char(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const OPEN_APPLICATION: u32 = four_char(b"oapp");
const PROPERTY_DATA: u32 = four_char(b"prdt");
const LAUNCHED_AS_LOGIN_ITEM: u32 = four_char(b"lgit");

pub fn launched_at_login() -> bool {
    let manager = NSAppleEventManager::sharedAppleEventManager();
    // Not the generated getter: it retains the descriptor, which Foundation leaves undefined for
    // `currentAppleEvent`. objc2-foundation binds `eventID` and `paramDescriptorForKeyword:` only
    // with its CoreServices feature, which adds a crate for two `FourCharCode` accessors.
    // SAFETY: `currentAppleEvent` returns a nullable descriptor that stays valid while the event is
    // handled, which spans this call; `eventID` returns an `AEEventID` (`u32`);
    // `paramDescriptorForKeyword:` takes an `AEKeyword` (`u32`) and returns a nullable descriptor.
    unsafe {
        let event: *mut NSAppleEventDescriptor = msg_send![&*manager, currentAppleEvent];
        let Some(event) = event.as_ref() else { return false };
        let id: u32 = msg_send![event, eventID];
        let data: Option<Retained<NSAppleEventDescriptor>> = msg_send![event, paramDescriptorForKeyword: PROPERTY_DATA];
        id == OPEN_APPLICATION && data.is_some_and(|data| data.enumCodeValue() == LAUNCHED_AS_LOGIN_ITEM)
    }
}

fn service() -> Retained<SMAppService> {
    // SAFETY: a class method without arguments.
    unsafe { SMAppService::mainAppService() }
}

fn status() -> SMAppServiceStatus {
    // SAFETY: a property getter on a live service.
    unsafe { service().status() }
}

pub fn enabled() -> io::Result<bool> {
    Ok(status() == SMAppServiceStatus::Enabled)
}

pub fn set(on: bool) -> io::Result<()> {
    let service = service();
    // SAFETY: methods without arguments on a live service.
    let result = unsafe { if on { service.registerAndReturnError() } else { service.unregisterAndReturnError() } };
    // Turned off in System Settings, the item stays registered and only the user can allow it
    // again there; registering may then also fail as denied by the user.
    if on && status() == SMAppServiceStatus::RequiresApproval {
        // SAFETY: a class method without arguments.
        unsafe { SMAppService::openSystemSettingsLoginItems() };
        return Ok(());
    }
    result.map_err(|error| ns_error(&error))
}

fn ns_error(error: &NSError) -> io::Error {
    io::Error::other(format!("{} ({} {})", error.localizedDescription(), error.domain(), error.code()))
}
