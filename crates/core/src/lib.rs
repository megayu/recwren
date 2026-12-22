//! Platform-independent logic for Recwren. Must not depend on Windows APIs.
#![forbid(unsafe_code)]

pub mod audio_mix;
pub mod cli;
pub mod disk;
pub mod encode_params;
pub mod geometry;
pub mod hotkey;
pub mod keycaps;
pub mod lang;
pub mod naming;
pub mod overlay_layout;
pub mod recorder_state;
pub mod region;
pub mod settings;
pub mod update;
