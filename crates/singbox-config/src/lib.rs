//! The sing-box config as helperd and the GUI handle it: the parts that get rewritten before a
//! profile runs are modeled as serde structs, everything else passes through unchanged in the
//! `rest` maps. [`rewrite::apply`] turns a profile into the config the core runs.

mod check;
mod config;
pub mod outline;
mod providers;
mod overrides;
pub mod rewrite;

pub use check::check_error;
pub use config::{CacheFile, Config, Error, Experimental, Inbound, Log, Route, Service};
pub use overrides::{APNS_PREFIX, ApiOverrides, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DEFAULT_TUN_ADDRESS, DnsMode, Family, Overrides, TunOverrides, is_prefix, prefix_contains};
pub use providers::{RemoteProvider, remote_providers};
pub use rewrite::Rewrite;
