//! Transport-neutral MIDI input decoding.
//!
//! USB host, USB device and (later) DIN-5 adapters all reduce their wire
//! format to [`MidiMessage`] and hand it to [`dispatch`], so every input path
//! shares identical note, CC, program-change and clock semantics.

use crate::control;
use rinsynth_model::event::SynthEvent;

// USB-MIDI Code Index Numbers (low nibble of packet byte 0)
const CIN_SYS_COMMON_1B: u8 = 0x5;
const CIN_NOTE_OFF: u8 = 0x8;
const CIN_NOTE_ON: u8 = 0x9;
const CIN_CONTROL: u8 = 0xB;
const CIN_PROGRAM: u8 = 0xC;
const CIN_PITCH_BEND: u8 = 0xE;
const CIN_SINGLE_BYTE: u8 = 0xF;

/// CC 70 (Sound Variation) selects a factory preset.
const CC_PRESET_SELECT: u8 = 70;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MidiMessage {
    NoteOn { note: u8, velocity: u8 },
    NoteOff { note: u8 },
    Control { cc: u8, value: u8 },
    ProgramChange(u8),
    PitchBend(u16),
    /// Timing Clock (0xF8, 24 PPQN).
    Clock,
}

/// Decode one 4-byte USB-MIDI event packet. Unsupported or empty packets
/// return `None`.
pub fn decode_usb_packet(p: [u8; 4]) -> Option<MidiMessage> {
    let cin = p[0] & 0x0F;
    let (status, d1, d2) = (p[1], p[2] & 0x7F, p[3] & 0x7F);
    if p[0] == 0 {
        return None;
    }
    if (cin == CIN_SINGLE_BYTE || cin == CIN_SYS_COMMON_1B) && status == 0xF8 {
        return Some(MidiMessage::Clock);
    }
    Some(match cin {
        CIN_NOTE_ON if d2 > 0 => MidiMessage::NoteOn { note: d1, velocity: d2 },
        CIN_NOTE_ON | CIN_NOTE_OFF => MidiMessage::NoteOff { note: d1 },
        CIN_CONTROL => MidiMessage::Control { cc: d1, value: d2 },
        CIN_PROGRAM => MidiMessage::ProgramChange(d1),
        CIN_PITCH_BEND => MidiMessage::PitchBend(((d2 as u16) << 7) | d1 as u16),
        _ => return None,
    })
}

/// Estimates tempo from Timing Clock ticks. The caller supplies a monotonic
/// microsecond clock so the policy stays platform-independent.
#[derive(Clone, Copy, Debug)]
pub struct ClockTracker {
    ticks: u8,
    last_us: i64,
    bpm_ema: f32,
}

impl ClockTracker {
    pub const fn new() -> Self {
        Self {
            ticks: 0,
            last_us: 0,
            bpm_ema: 120.0,
        }
    }

    /// Register one tick; returns a new tempo estimate every 1/16 note.
    pub fn tick(&mut self, now_us: i64) -> Option<f32> {
        let prev = self.last_us;
        // Reset window on first tick or after >2 s gap (stopped clock / new song)
        if prev == 0 || (now_us - prev) > 2_000_000 {
            self.last_us = now_us;
            self.ticks = 0;
            return None;
        }
        self.ticks += 1;
        // Measure every 6 ticks (1/16 note = 0.25 beat) for low jitter + fast lock
        if self.ticks < 6 {
            return None;
        }
        let dt_us = (now_us - prev) as f32;
        self.last_us = now_us;
        self.ticks = 0;
        if !(25_000.0..750_000.0).contains(&dt_us) {
            return None;
        }
        let inst_bpm = (15_000_000.0 / dt_us).clamp(20.0, 300.0);
        self.bpm_ema = if (self.bpm_ema - inst_bpm).abs() > 15.0 {
            inst_bpm
        } else {
            0.75 * self.bpm_ema + 0.25 * inst_bpm
        };
        Some(self.bpm_ema)
    }
}

impl Default for ClockTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// Apply one decoded message to the transport-neutral control layer.
/// Each input adapter owns its own `ClockTracker`.
pub fn dispatch(msg: MidiMessage, clock: &mut ClockTracker, now_us: i64) {
    let ev = match msg {
        MidiMessage::Clock => {
            if let Some(bpm) = clock.tick(now_us) {
                control::set_clock_bpm(bpm);
            }
            return;
        }
        MidiMessage::ProgramChange(prog) => {
            control::record_program_change(prog);
            return;
        }
        MidiMessage::NoteOn { note, velocity } => SynthEvent::note_on_midi(note, velocity),
        MidiMessage::NoteOff { note } => SynthEvent::note_off(note),
        MidiMessage::Control { cc, value } => {
            if cc == CC_PRESET_SELECT {
                control::set_program_change(value);
            }
            SynthEvent::control_change(cc, value)
        }
        MidiMessage::PitchBend(v) => SynthEvent::pitch_bend_midi(v),
    };
    control::push_midi_event(ev);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_channel_voice_packets() {
        assert_eq!(
            decode_usb_packet([0x09, 0x90, 60, 100]),
            Some(MidiMessage::NoteOn { note: 60, velocity: 100 })
        );
        assert_eq!(
            decode_usb_packet([0x09, 0x90, 60, 0]),
            Some(MidiMessage::NoteOff { note: 60 })
        );
        assert_eq!(
            decode_usb_packet([0x08, 0x80, 60, 64]),
            Some(MidiMessage::NoteOff { note: 60 })
        );
        assert_eq!(
            decode_usb_packet([0x0B, 0xB0, 74, 127]),
            Some(MidiMessage::Control { cc: 74, value: 127 })
        );
        assert_eq!(
            decode_usb_packet([0x0C, 0xC0, 5, 0]),
            Some(MidiMessage::ProgramChange(5))
        );
        assert_eq!(
            decode_usb_packet([0x0E, 0xE0, 0x00, 0x40]),
            Some(MidiMessage::PitchBend(8192))
        );
    }

    #[test]
    fn decodes_clock_and_ignores_empty_or_unsupported() {
        assert_eq!(decode_usb_packet([0x0F, 0xF8, 0, 0]), Some(MidiMessage::Clock));
        assert_eq!(decode_usb_packet([0x05, 0xF8, 0, 0]), Some(MidiMessage::Clock));
        assert_eq!(decode_usb_packet([0, 0, 0, 0]), None);
        assert_eq!(decode_usb_packet([0x04, 0xF0, 0x7E, 0x7F]), None);
    }

    #[test]
    fn clock_tracker_locks_to_tempo() {
        let mut clock = ClockTracker::new();
        // 120 BPM = 24 PPQN -> 20_833 us per tick.
        let tick_us = 20_833;
        let mut bpm = None;
        for i in 0..=48 {
            if let Some(b) = clock.tick(1_000_000 + i * tick_us) {
                bpm = Some(b);
            }
        }
        assert!((bpm.unwrap() - 120.0).abs() < 0.5);
    }
}
