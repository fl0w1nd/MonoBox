pub mod agent;
mod blocking;
pub mod check;
pub mod columns;
pub mod core;
pub mod dashboard;
#[cfg(any(target_os = "macos", windows))]
pub mod diagnostics;
pub mod docs;
pub mod error;
pub mod format;
pub mod helper;
pub mod installer;
#[cfg(any(target_os = "macos", windows))]
pub mod launch_at_login;
pub mod last_panic;
pub mod launch;
pub mod outline;
pub mod paths;
pub mod problems;
pub mod process;
pub mod profiles;
mod providers;
pub mod proxy_switch;
#[cfg(windows)]
mod registry;
pub mod remote;
pub mod runtime_config;
pub mod service_status;
pub mod startup;
pub mod subscription;
pub mod tray;
pub mod updater;
#[cfg(any(windows, test))]
pub mod single_instance;
#[cfg(any(windows, test))]
mod system_proxy;
#[cfg(any(windows, test))]
pub mod taildrop_menu;

pub use blocking::blocking;
pub use error::{Error, ErrorKind};
