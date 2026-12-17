//! Audio : moteur de lecture (thread dédié), file d'attente, égaliseur, copie du signal.

pub mod engine;
pub mod eq;
pub mod gain;
pub mod processor;
pub mod queue;
pub mod tap;

pub use engine::{spawn, AudioCommand, AudioEvent, AudioHandle, DEFAULT_VOLUME};
