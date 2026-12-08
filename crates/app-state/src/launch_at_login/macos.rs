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
    // Foundation leaves retaining the currentAppleEvent descriptor undefined.
    // SAFETY: The nullable descriptor is borrowed during event handling, and event IDs and keywords are u32.
    unsafe {
        let event: *mut NSAppleEventDescriptor = msg_send![&*manager, currentAppleEvent];
        let Some(event) = event.as_ref() else { return false };
        let id: u32 = msg_send![event, eventID];
        let data: Option<Retained<NSAppleEventDescriptor>> = msg_send![event, paramDescriptorForKeyword: PROPERTY_DATA];
        id == OPEN_APPLICATION && data.is_some_and(|data| data.enumCodeValue() == LAUNCHED_AS_LOGIN_ITEM)
    }
}

fn service() -> Retained<SMAppService> {
    unsafe { SMAppService::mainAppService() }
}

fn status() -> SMAppServiceStatus {
    unsafe { service().status() }
}

pub fn enabled() -> io::Result<bool> {
    Ok(status() == SMAppServiceStatus::Enabled)
}

pub fn set(on: bool) -> io::Result<()> {
    let service = service();
    let result = unsafe { if on { service.registerAndReturnError() } else { service.unregisterAndReturnError() } };
    if on && status() == SMAppServiceStatus::RequiresApproval {
        unsafe { SMAppService::openSystemSettingsLoginItems() };
        return Ok(());
    }
    result.map_err(|error| ns_error(&error))
}

fn ns_error(error: &NSError) -> io::Error {
    io::Error::other(format!("{} ({} {})", error.localizedDescription(), error.domain(), error.code()))
}
