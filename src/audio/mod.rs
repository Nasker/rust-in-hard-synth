//! Audio policies and startup patches; hardware task orchestration lives in the binary.
//!
//! Shared rendering/governor pieces come from `rinsynth-fw`; this module adds
//! the subtractive engine's boot demo, diagnostic patch and DSP telemetry.

pub mod boot_demo;
pub mod patches;
pub mod telemetry;

pub use rinsynth_fw::audio::*;
