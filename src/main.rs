// En release, pas de console derrière la fenêtre sous Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod backup;
mod database;
mod library;
mod lyrics;
mod media_keys;
mod models;
mod mods;
mod paths;
mod playlists;
mod statistics;
mod theme;
mod update;
mod visualizer;

fn main() -> Result<(), slint::PlatformError> {
    app::run()
}
