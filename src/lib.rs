pub mod access;
pub mod bridge;
pub mod cli;
pub mod controller;
pub mod devices;
pub mod diagnostics;
pub mod service;
pub mod settings;
pub mod setup;
pub mod tui;

pub const NAME: &str = env!("CARGO_PKG_NAME");
pub const DISPLAY_NAME: &str = "WinSwitch";
pub const DESCRIPTION: &str = env!("CARGO_PKG_DESCRIPTION");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
