//! The SCPreferences store refuses to write without root.
#![cfg(target_os = "macos")]

use helperd::macos::settings_store::ScPreferencesStore;
use lifecycle::service_settings::SettingsStore;

#[test]
fn writing_without_root_is_refused() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let error = ScPreferencesStore.write("Proxies", &[]).unwrap_err().to_string();
    assert!(error.contains("SCPreferencesLock"), "{error}");
}
