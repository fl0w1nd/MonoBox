//! Core lifecycle and journaled settings, independent of platform stores and the GUI.

pub mod dns;
pub mod error;
pub mod events;
pub mod proxy;
pub mod service_settings;
pub mod state_file;
pub mod supervisor;
pub mod system_setting;
pub mod wininet;
