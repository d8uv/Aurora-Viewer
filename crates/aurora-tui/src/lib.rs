//! aurora-tui: a terminal Second Life sidekick built on aurora-net, with
//! no renderer, window, texture decoder or media stack.

pub mod ao;
pub mod app;
pub mod auth;
pub mod chat_log;
pub mod cli;
pub mod commands;
pub mod composer;
pub mod config;
pub mod dialogs;
pub mod friends;
pub mod inventory;
pub mod login;
pub mod outfit;
pub mod profile;
pub mod rlva;
pub mod slurl;
pub mod ui;
pub mod world;

pub(crate) use chat_log::{atomic_file, disk_io, grids, legacy_profile, save_retry, settings};

#[path = "../../aurora-viewer/src/cache.rs"]
#[allow(dead_code)]
pub(crate) mod cache;
#[path = "../../aurora-viewer/src/cache_key.rs"]
#[allow(dead_code)]
pub(crate) mod cache_key;

pub(crate) mod desktop_paths {
    use std::path::{Path, PathBuf};
    include!(concat!(env!("OUT_DIR"), "/desktop_paths.rs"));

    struct Settings;
    impl Settings {
        fn path() -> PathBuf {
            default_config_root().join("settings.json")
        }
    }
    include!(concat!(env!("OUT_DIR"), "/desktop_cache_choice.rs"));

    pub fn inventory_store() -> PathBuf {
        root_for(&Settings::saved_text("cache_location"))
            .unwrap_or_else(default_cache_root)
            .join("store")
    }
}
