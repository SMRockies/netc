//! netc — a device-global package manager.
//!
//! The idea is simple: every package is downloaded and extracted exactly once into
//! a per-machine *store*. Projects never own a copy of a package; they only hold a
//! link (`node_modules/<name>`) pointing into that store. Because the store lives in
//! the user's home directory rather than next to a project, projects on other drives
//! (or on a USB stick) reuse the same packages without downloading them again.
//!
//! ```text
//!   %LOCALAPPDATA%\netc\
//!     store\v1\
//!       cache\      downloaded tarballs (content addressed)
//!       index\      cached registry metadata per package
//!       packages\   extracted packages, one directory per name/version
//!       meta\       install records (dependency versions, bins, integrity)
//!     bin\          shims for globally installed tools (put this on PATH)
//!     global.json   tools installed with `netc install -g`
//! ```

pub mod audit;
pub mod cli;
pub mod config;
pub mod installer;
pub mod link;
pub mod lock;
pub mod manifest;
pub mod peers;
pub mod platform;
pub mod registry;
pub mod scripts;
pub mod shim;
pub mod store;
pub mod util;
pub mod volume;

pub use config::Context;
pub use installer::{add_global, add_packages, install_project, remove_global, remove_packages};
pub use store::{ensure_package, EnsureOptions, InstalledPackage};
