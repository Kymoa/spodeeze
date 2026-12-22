//! Mods : petits scripts `.rhai` qui personnalisent Spodeeze (notifications, thème, boutons...).

pub mod manifest;
pub mod package;
mod process;
mod runtime;
pub mod samples;

pub use runtime::{ModAction, ModEvent, ModManager, ModOutput, ModRowInfo, TrackInfo};
