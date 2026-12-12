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
