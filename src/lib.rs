//! Host-testable firmware policies and transport-neutral control services.
//!
//! Shared framework pieces (queues, event ring, MIDI decode, navigation,
//! block render, governor) live in `rinsynth-fw`; this library adds the
//! subtractive synth's command set, dispatch and OLED parameter tables.
//! ESP-IDF task and peripheral adapters come from `rinsynth-esp32-hw`.

pub mod audio;
pub mod control;
pub mod ui_parameters;

// Re-exported so existing `rinsynth_esp32::` paths keep resolving for the
// binary — the implementations moved to the shared framework crate.
pub use rinsynth_fw::{midi_input, ui_navigation, usb_role};
