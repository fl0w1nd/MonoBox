//! Everything the GUI shows and does, without the GUI: imported profiles, the connection to
//! helperd, installing it, and the running core's data. The `app` crate only renders this.

pub mod core;
pub mod dashboard;
pub mod error;
pub mod events;
pub mod format;
pub mod helper;
pub mod installer;
pub mod last_panic;
pub mod paths;
pub mod process;
pub mod profiles;
pub mod proxy_switch;
pub mod remote;
pub mod subscription;
pub mod tray;
pub mod tun_switch;
#[cfg(any(windows, test))]
pub mod single_instance;
#[cfg(any(windows, test))]
mod system_proxy;
#[cfg(any(windows, test))]
pub mod taildrop_menu;

pub use error::{Error, ErrorKind};
pub use singbox_config::outline;
