//! Subtractive-synth command ring on top of the shared `rinsynth-fw`
//! control services. `SynthCommand` is app-typed, so the producer ring lives
//! here; event transport, mailboxes and preset catalog re-export unchanged.

mod command;
pub mod dispatch;
mod queue_glue;

pub use command::{SynthCommand, BEAT_DIVISIONS};
pub use queue_glue::*;

// Shared control surface: event ring + mailboxes + preset catalog + state
// atomics, all defined in the framework crate. Re-exported flat (and the
// `state` module itself, for `super::state` users) so existing
// `rinsynth_esp32::control::*` call sites keep their paths.
pub use rinsynth_fw::control::{
    dropped_events, event_count, event_receiver, midi_seen, presets, push_event,
    push_midi_event, record_program_change, set_clock_bpm, set_program_change,
    take_clock_bpm, take_program_change, EventReceiver,
};
pub use rinsynth_fw::control::presets::{preset_count, preset_summary};
pub use rinsynth_fw::control::state;
pub use rinsynth_fw::control::state::*;
