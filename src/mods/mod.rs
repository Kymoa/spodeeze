//! Mods : petits scripts `.rhai` qui personnalisent Spodeeze (notifications, thème, boutons...).

pub mod manifest;
pub mod package;
mod process;
pub use process::kill_all as kill_programs;
mod runtime;
pub mod samples;

pub use runtime::{ModAction, ModEvent, ModManager, ModOutput, ModRowInfo, TrackInfo};
