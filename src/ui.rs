//! Physical UI state machine, parameter page tables, and screen renderer.
//!
//! Strict SRP separation:
//! - [`SystemSnapshot`]: read-only view of synth/network/MIDI health gathered
//!   via `control` readouts and the status/network/USB adapters.
//! - [`UiState`]: pure state machine (`Splash` -> parameter navigation or the
//!   two-level preset browser) driven by [`InputFrame`] events and emitting
//!   [`UiAction`]s through a sink closure.
//! - [`render`]: pure view function `(UiState, SystemSnapshot) -> Canvas`.
//! - [`init`]: wires SPI OLED (`GPIO 9..13`), FX kill buttons (`GPIO 41/42/2/1`),
//!   and PCNT encoder (`GPIO 38..40`) into the Core 0 UI task (~25 FPS).

use rinsynth_esp32_hw::display::{Canvas, Display, Sh1106Spi, WIDTH};
use rinsynth_esp32_hw::input::{InputFrame, InputSource, PhysicalInputs, POTS_ENABLED};
use crate::logo_splash::{logo_frame, LOGO_FRAME_COUNT};
use rinsynth_esp32_hw::status::{self, Status};
use rinsynth_esp32_hw::usb_device_midi;
use rinsynth_esp32_hw::usb_midi;
use rinsynth_esp32_hw::usb_role_store;
use rinsynth_esp32_hw::web;
use rinsynth_esp32::control::{self, SynthCommand};
use rinsynth_esp32::ui_navigation::{
    ParamBack, ParamClick, ParamLevel, ParamNavigation, PresetClick, PresetLevel,
    PresetNavigation, SystemClick, SystemNavigation, SystemStep, GROUP_COUNT,
    SECTION_SHAPE, SYS_GROUP,
};
use rinsynth_esp32::usb_role::UsbRole;
use esp_idf_hal::delay::FreeRtos;
use esp_idf_hal::gpio::{InputPin, OutputPin};
use esp_idf_hal::spi::SpiAnyPins;
use log::{info, warn};
use rinsynth_esp32::ui_parameters::ParamTarget;

const FPS_DELAY_MS: u32 = 40; // 25 FPS
const GROUP_IDLE_FRAMES: u32 = 125; // 5 s carousel auto-return to Home

// ---------------------------------------------------------------------------
// Declarative Section & Parameter Page Tables (SRP: data, not code)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct PageSlot {
    pub label: &'static str,
    pub target: ParamTarget,
    pub default_pct: u8,
}

#[derive(Clone, Copy)]
pub struct SectionDef {
    pub name: &'static str,
    pub icon: [u8; 8],
    /// Parameter pages; each page holds up to 4 column slots aligned
    /// under the top pots (shorter pages leave their columns empty).
    pub pages: &'static [&'static [PageSlot]],
}

const ICON_PERF: [u8; 8] = [
    0b00111100,
    0b01000010,
    0b10011001,
    0b10000001,
    0b10000001,
    0b10011001,
    0b01000010,
    0b00111100,
];

const ICON_OSC: [u8; 8] = [
    0b00011000,
    0b00100100,
    0b01000010,
    0b10000001,
    0b10000001,
    0b01000010,
    0b00100100,
    0b00011000,
];

const ICON_FILT: [u8; 8] = [
    0b11110000,
    0b00001000,
    0b00000100,
    0b00000100,
    0b00000010,
    0b00000010,
    0b00000001,
    0b00000001,
];

const ICON_ENV: [u8; 8] = [
    0b00010000,
    0b00101000,
    0b01000100,
    0b01000011,
    0b10000001,
    0b10000001,
    0b11111111,
    0b00000000,
];

const ICON_LFO: [u8; 8] = [
    0b00110000,
    0b01001000,
    0b10000100,
    0b00000101,
    0b00000010,
    0b00110000,
    0b01001001,
    0b00000110,
];

const ICON_FX: [u8; 8] = [
    0b10011001,
    0b01000010,
    0b00111100,
    0b11100111,
    0b11100111,
    0b00111100,
    0b01000010,
    0b10011001,
];

const ICON_VOICE: [u8; 8] = [
    0b00011000,
    0b00111100,
    0b00011000,
    0b01111110,
    0b11011011,
    0b00011000,
    0b00100100,
    0b01000010,
];

const ICON_ARP: [u8; 8] = [
    0b00000010,
    0b00000110,
    0b00001110,
    0b00011010,
    0b00110010,
    0b01100010,
    0b11000010,
    0b00000000,
];

pub const SECTIONS: [SectionDef; 8] = [
    SectionDef {
        name: "PERF",
        icon: ICON_PERF,
        // Slot labels/targets are supplied per preset/category by
        // SystemSnapshot; these placeholders reserve four physical columns.
        pages: &[&[
            PageSlot { label: "P1", target: ParamTarget::MasterVol, default_pct: 50 },
            PageSlot { label: "P2", target: ParamTarget::MasterVol, default_pct: 50 },
            PageSlot { label: "P3", target: ParamTarget::MasterVol, default_pct: 50 },
            PageSlot { label: "P4", target: ParamTarget::MasterVol, default_pct: 50 },
        ]],
    },
    SectionDef {
        name: "OSC",
        icon: ICON_OSC,
        pages: &[
            &[
                PageSlot { label: "O1WF", target: ParamTarget::Osc1Wave, default_pct: 25 },
                PageSlot { label: "O1LV", target: ParamTarget::Osc1Level, default_pct: 85 },
                PageSlot { label: "O2WF", target: ParamTarget::Osc2Wave, default_pct: 25 },
                PageSlot { label: "O2LV", target: ParamTarget::Osc2Level, default_pct: 65 },
            ],
            &[
                PageSlot { label: "O2SM", target: ParamTarget::Osc2Semi, default_pct: 50 },
                PageSlot { label: "O2DT", target: ParamTarget::Osc2Detune, default_pct: 55 },
                PageSlot { label: "O3LV", target: ParamTarget::Osc3Level, default_pct: 45 },
                PageSlot { label: "O4LV", target: ParamTarget::Osc4Level, default_pct: 0 },
            ],
        ],
    },
    SectionDef {
        name: "FILT",
        icon: ICON_FILT,
        pages: &[
            &[
                PageSlot { label: "CUT", target: ParamTarget::Cutoff, default_pct: 68 },
                PageSlot { label: "RES", target: ParamTarget::Resonance, default_pct: 45 },
                PageSlot { label: "FENV", target: ParamTarget::FilterEnvAmt, default_pct: 70 },
                PageSlot { label: "FDEC", target: ParamTarget::FilterDecay, default_pct: 40 },
            ],
            &[
                PageSlot { label: "FATK", target: ParamTarget::FilterAttack, default_pct: 10 },
                PageSlot { label: "FDEC", target: ParamTarget::FilterDecay, default_pct: 40 },
                PageSlot { label: "FSUS", target: ParamTarget::FilterSustain, default_pct: 30 },
                PageSlot { label: "FREL", target: ParamTarget::FilterRelease, default_pct: 40 },
            ],
        ],
    },
    SectionDef {
        name: "ENV",
        icon: ICON_ENV,
        pages: &[
            &[
                PageSlot { label: "AATK", target: ParamTarget::AmpAttack, default_pct: 8 },
                PageSlot { label: "ADEC", target: ParamTarget::AmpDecay, default_pct: 35 },
                PageSlot { label: "ASUS", target: ParamTarget::AmpSustain, default_pct: 80 },
                PageSlot { label: "AREL", target: ParamTarget::AmpRelease, default_pct: 35 },
            ],
            &[
                PageSlot { label: "E3AT", target: ParamTarget::Env3Attack, default_pct: 10 },
                PageSlot { label: "E3DC", target: ParamTarget::Env3Decay, default_pct: 40 },
                PageSlot { label: "E3SU", target: ParamTarget::Env3Sustain, default_pct: 50 },
                PageSlot { label: "E3RL", target: ParamTarget::Env3Release, default_pct: 40 },
            ],
        ],
    },
    SectionDef {
        name: "LFO",
        icon: ICON_LFO,
        pages: &[
            &[
                PageSlot { label: "L1RT", target: ParamTarget::Lfo1Rate, default_pct: 25 },
                PageSlot { label: "L1DP", target: ParamTarget::Lfo1Depth, default_pct: 20 },
                PageSlot { label: "L2RT", target: ParamTarget::Lfo2Rate, default_pct: 50 },
                PageSlot { label: "L2DP", target: ParamTarget::Lfo2Depth, default_pct: 0 },
            ],
        ],
    },
    SectionDef {
        name: "FX",
        icon: ICON_FX,
        pages: &[
            &[
                PageSlot { label: "DRV", target: ParamTarget::DistDrive, default_pct: 0 },
                PageSlot { label: "DMIX", target: ParamTarget::DistMix, default_pct: 50 },
                PageSlot { label: "CHMX", target: ParamTarget::ChorusMix, default_pct: 25 },
                PageSlot { label: "CHDP", target: ParamTarget::ChorusDepth, default_pct: 35 },
            ],
            &[
                PageSlot { label: "DLTM", target: ParamTarget::DelayTime, default_pct: 30 },
                PageSlot { label: "DLFB", target: ParamTarget::DelayFb, default_pct: 38 },
                PageSlot { label: "DLMX", target: ParamTarget::DelayMix, default_pct: 22 },
                PageSlot { label: "RVMX", target: ParamTarget::RevMix, default_pct: 25 },
            ],
        ],
    },
    SectionDef {
        name: "VOICE",
        icon: ICON_VOICE,
        pages: &[
            &[
                PageSlot { label: "GLID", target: ParamTarget::Glide, default_pct: 15 },
                PageSlot { label: "UNIS", target: ParamTarget::UnisonVoices, default_pct: 0 },
                PageSlot { label: "UDET", target: ParamTarget::UnisonDetune, default_pct: 25 },
                PageSlot { label: "MVOL", target: ParamTarget::MasterVol, default_pct: 75 },
            ],
            &[
                PageSlot { label: "POLY", target: ParamTarget::PolyMode, default_pct: 100 },
                PageSlot { label: "USPR", target: ParamTarget::UnisonSpread, default_pct: 30 },
            ],
        ],
    },
    SectionDef {
        name: "ARP",
        icon: ICON_ARP,
        pages: &[
            &[
                PageSlot { label: "ON", target: ParamTarget::ArpOn, default_pct: 0 },
                PageSlot { label: "HOLD", target: ParamTarget::ArpHold, default_pct: 0 },
                PageSlot { label: "MODE", target: ParamTarget::ArpMode, default_pct: 0 },
                PageSlot { label: "RATE", target: ParamTarget::ArpRate, default_pct: 78 },
            ],
            &[
                PageSlot { label: "OCT", target: ParamTarget::ArpOct, default_pct: 0 },
            ],
        ],
    },
];

/// Category-based default HOME macro targets aligned to the 4 top pots.
pub const fn category_macro_targets(category: &str) -> [ParamTarget; 4] {
    let b = category.as_bytes();
    if b.len() == 4 && b[0] == b'B' && b[1] == b'a' {
        [
            ParamTarget::Cutoff,
            ParamTarget::Resonance,
            ParamTarget::FilterEnvAmt,
            ParamTarget::FilterDecay,
        ]
    } else if b.len() == 4 && b[0] == b'L' && b[1] == b'e' {
        [
            ParamTarget::Cutoff,
            ParamTarget::Resonance,
            ParamTarget::Glide,
            ParamTarget::FilterEnvAmt,
        ]
    } else if b.len() == 3 && b[0] == b'P' && b[1] == b'a' {
        [
            ParamTarget::AmpAttack,
            ParamTarget::Cutoff,
            ParamTarget::RevMix,
            ParamTarget::ChorusMix,
        ]
    } else if b.len() == 4 && b[0] == b'K' && b[1] == b'e' {
        [
            ParamTarget::Cutoff,
            ParamTarget::AmpDecay,
            ParamTarget::AmpRelease,
            ParamTarget::RevMix,
        ]
    } else {
        [
            ParamTarget::Cutoff,
            ParamTarget::Resonance,
            ParamTarget::DelayMix,
            ParamTarget::RevMix,
        ]
    }
}

/// Category-based default HOME macro labels aligned to the 4 top pots.
pub const fn category_macro_labels(category: &str) -> [&'static str; 4] {
    let b = category.as_bytes();
    if b.len() == 4 && b[0] == b'B' && b[1] == b'a' {
        ["CUT", "RES", "FENV", "DEC"]
    } else if b.len() == 4 && b[0] == b'L' && b[1] == b'e' {
        ["CUT", "RES", "GLID", "FENV"]
    } else if b.len() == 3 && b[0] == b'P' && b[1] == b'a' {
        ["ATK", "CUT", "RMIX", "CMIX"]
    } else if b.len() == 4 && b[0] == b'K' && b[1] == b'e' {
        ["CUT", "DEC", "REL", "RMIX"]
    } else {
        ["CUT", "RES", "DMIX", "RMIX"]
    }
}

// ---------------------------------------------------------------------------
// Read-only System Snapshot
// ---------------------------------------------------------------------------

/// Effects requested by the pure UI reducer; executed by the UI task adapter.
#[derive(Clone)]
pub enum UiAction {
    Command(SynthCommand),
    SelectPreset(u8),
    ToggleWifiRadio,
    /// Persist a USB OTG role and reboot into it.
    SetUsbRole(UsbRole),
}

#[derive(Clone)]
pub struct SystemSnapshot {
    pub status: Status,
    pub wifi_radio_on: bool,
    pub midi_connected: bool,
    pub midi_flash: bool,
    pub overload_flash: bool,
    pub active_voices: usize,
    pub voice_cap: usize,
    pub bpm: u16,
    pub preset_idx: Option<usize>,
    pub preset_name: &'static str,
    pub preset_category: &'static str,
    pub is_mono: bool,
    /// Arpeggiator engaged — live state from the audio task.
    pub arp_on: bool,
    pub macro_labels: [&'static str; 4],
    pub macro_targets: [ParamTarget; 4],
    pub macro_pct: [u8; 4],
    /// FX stage state [distortion, chorus, delay, reverb] for the bottom row.
    pub fx_on: [bool; 4],
}

impl SystemSnapshot {
    pub fn collect() -> Self {
        let st = status::snapshot();
        let riff_done = control::riff_done();
        let raw_idx = control::current_preset_index();

        let (preset_idx, preset_name, preset_category, is_mono, macro_pct, fx_on) =
            if let Some(summary) = control::preset_summary(raw_idx) {
                (
                    Some(raw_idx),
                    summary.name.as_str(),
                    summary.category.as_str(),
                    summary.is_mono,
                    summary.macro_pct,
                    summary.fx_on,
                )
            } else if !riff_done {
                // BootStress riff runs the whole FX chain.
                (None, "BOOT", "STRESS", false, [68, 50, 70, 35], [true; 4])
            } else {
                (None, "INIT+", "INIT", false, [68, 50, 22, 25], [false; 4])
            };

        Self {
            status: st.status,
            wifi_radio_on: web::wifi_radio_on(),
            midi_connected: usb_midi::device_connected()
                || usb_device_midi::mounted()
                || control::midi_seen(),
            midi_flash: st.midi_active,
            overload_flash: st.overload_active,
            active_voices: control::active_voices(),
            voice_cap: control::user_voice_cap(),
            bpm: control::current_bpm().round() as u16,
            preset_idx,
            preset_name,
            preset_category,
            is_mono,
            arp_on: control::arp_enabled(),
            macro_labels: category_macro_labels(preset_category),
            macro_targets: category_macro_targets(preset_category),
            macro_pct,
            fx_on,
        }
    }
}

// ---------------------------------------------------------------------------
// Pure UI State Machine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScreenMode {
    /// Boot presentation + animated waveform while Wi-Fi and the demo riff run.
    Splash,
    /// Default performance home plus timed group carousel and section pages.
    Params(ParamNavigation),
    /// Deliberate two-level preset browser: categories first, presets second.
    /// A preset loads only on click and browsing remains open for auditioning.
    Presets(PresetNavigation),
    /// Infrequent device settings reached from the `SYS` carousel card.
    System(SystemNavigation),
}

pub struct UiState {
    pub mode: ScreenMode,
    pub frame: u32,
    /// Parameter cursor retained while the preset browser is open.
    pub param_nav: ParamNavigation,
    /// Last applied preset used to clear local FX overrides after patch loads.
    pub last_preset_idx: Option<usize>,
    /// FX kill-switch state [dist, chorus, delay, reverb] once toggled from
    /// the preset's declared state; `None` until a button/encoder acts.
    pub fx_override: Option<[bool; 4]>,
    /// Last non-zero mix (0..=100) per FX stage, restored when un-killing
    /// chorus/delay/reverb (their enable = mix > 0). Distortion has a real
    /// enable flag and does not need a slot here.
    pub fx_mix_mem: [u8; 4],
    /// Live parameter values per `[section][page][col]`.
    pub section_vals: [[[u8; 4]; 2]; SECTIONS.len()],
    /// Latest physical pot positions `0..=100` for visual tick markers.
    pub pot_pos: [u8; 2],
    /// Transient overlay message `(text, deadline_frame)` — e.g. the
    /// Wi-Fi radio defeat feedback on encoder double-click (~2 s).
    pub toast: Option<(&'static str, u32)>,
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}

impl UiState {
    pub fn new() -> Self {
        debug_assert!(SECTIONS.len() == SECTION_SHAPE.len());
        debug_assert!(SECTIONS
            .iter()
            .zip(SECTION_SHAPE.iter())
            .all(|(sec, shape)| sec.pages.len() == shape.len()
                && sec
                    .pages
                    .iter()
                    .zip(shape.iter())
                    .all(|(page, &cols)| page.len() == cols)));
        let mut section_vals = [[[50u8; 4]; 2]; SECTIONS.len()];
        for (si, sec) in SECTIONS.iter().enumerate() {
            for (pi, page) in sec.pages.iter().enumerate() {
                for (ci, slot) in page.iter().enumerate() {
                    section_vals[si][pi][ci] = slot.default_pct;
                }
            }
        }
        Self {
            mode: ScreenMode::Splash,
            frame: 0,
            param_nav: ParamNavigation::new(),
            // Forces one initial PERF snapshot sync even while no factory
            // preset is selected (BootStress and Init+ both use `None`).
            last_preset_idx: Some(usize::MAX),
            fx_override: None,
            fx_mix_mem: [50; 4],
            section_vals,
            pot_pos: [0, 0],
            toast: None,
        }
    }

    /// Effective FX on/off state: preset-declared until toggled locally.
    pub fn fx_on(&self, snap: &SystemSnapshot) -> [bool; 4] {
        self.fx_override.unwrap_or(snap.fx_on)
    }

    /// Toggle one FX stage (0=DIST, 1=CHRS, 2=DLY, 3=REV) — driven by the
    /// physical kill buttons on GPIO 41/42/2/1. Chorus/Delay/Reverb have no
    /// enable flag: killing them stores their mix and pushes 0.0; un-killing
    /// restores the stored mix. Distortion uses `DistEnable` directly.
    pub fn toggle_fx(
        &mut self,
        idx: usize,
        snap: &SystemSnapshot,
        emit: &mut impl FnMut(SynthCommand),
    ) {
        let mut on = self.fx_on(snap);
        on[idx] = !on[idx];
        self.fx_override = Some(on);
        let mix = self.fx_mix_mem[idx] as f32 / 100.0;
        match idx {
            0 => emit(SynthCommand::DistEnable(on[0])),
            1 => emit(SynthCommand::ChorusMix(if on[1] { mix } else { 0.0 })),
            2 => emit(SynthCommand::DelayMix(if on[2] { mix } else { 0.0 })),
            _ => emit(SynthCommand::RevMix(if on[3] { mix } else { 0.0 })),
        }
    }

    pub fn step(
        &mut self,
        inp: &InputFrame,
        snap: &SystemSnapshot,
        mut emit: impl FnMut(UiAction),
    ) {
        self.frame = self.frame.wrapping_add(1);
        self.pot_pos = inp.pot_pct;

        if let Some((_, until)) = self.toast {
            if self.frame >= until {
                self.toast = None;
            }
        }

        // Physical FX kill buttons (GPIO 41/42/2/1, left→right) — global on
        // every screen so they work mid-performance. Toast names the new
        // state; the bottom FX row reflects it via `fx_override`.
        const FX_TOAST: [[&str; 2]; 4] = [
            ["DIST OFF", "DIST ON"],
            ["CHRS OFF", "CHRS ON"],
            ["DLY OFF", "DLY ON"],
            ["REV OFF", "REV ON"],
        ];
        for (i, pressed) in inp.button_press.iter().enumerate() {
            if *pressed {
                // Breadboard row is mirrored vs. the on-screen
                // DIST·CHRS·DLY·REV order — 3-i puts DIST on the left.
                let fx = 3 - i;
                self.toggle_fx(fx, snap, &mut |cmd| emit(UiAction::Command(cmd)));
                self.toast = Some((FX_TOAST[fx][self.fx_on(snap)[fx] as usize], self.frame + 50));
            }
        }

        if snap.preset_idx != self.last_preset_idx {
            self.last_preset_idx = snap.preset_idx;
            self.fx_override = None;
            // PERF is a dynamic first page: its four values come from the
            // loaded patch while labels/targets come from its category.
            self.section_vals[0][0] = snap.macro_pct;
        }

        // Long press is reserved for the temporary Wi-Fi RF diagnostic. It is
        // deliberately not part of normal navigation.
        if inp.encoder_long_press {
            let on = !snap.wifi_radio_on;
            emit(UiAction::ToggleWifiRadio);
            self.toast = Some((
                if on { "WIFI ON" } else { "WIFI OFF" },
                self.frame + 50,
            ));
            return;
        }

        match &mut self.mode {
            ScreenMode::Splash => {
                if self.frame >= LOGO_FRAME_COUNT as u32
                    || inp.encoder_click
                    || inp.encoder_dbl_click
                    || inp.encoder_delta != 0
                {
                    self.mode = ScreenMode::Params(self.param_nav);
                }
            }
            ScreenMode::Params(nav) => {
                nav.expire_groups(self.frame, GROUP_IDLE_FRAMES);
                let focus = nav.focus;

                // Future pots bind to the performance slots on Home and to the
                // active page inside a section. Group selection never changes
                // parameters. The trailing SYS card never reaches Section.
                match nav.level {
                    ParamLevel::Home => {
                        for pot_idx in 0..2 {
                            if let Some(pct) = inp.pot_moved[pot_idx] {
                                self.section_vals[0][0][pot_idx] = pct;
                                snap.macro_targets[pot_idx]
                                    .emit_commands(pct, |cmd| emit(UiAction::Command(cmd)));
                            }
                        }
                    }
                    ParamLevel::Section if focus.section < SECTIONS.len() => {
                        let page = SECTIONS[focus.section].pages[focus.page];
                        for pot_idx in 0..2 {
                            if let Some(pct) = inp.pot_moved[pot_idx] {
                                if pot_idx < page.len() {
                                    self.section_vals[focus.section][focus.page][pot_idx] = pct;
                                    let target = if focus.section == 0 {
                                        snap.macro_targets[pot_idx]
                                    } else {
                                        page[pot_idx].target
                                    };
                                    target.emit_commands(pct, |cmd| emit(UiAction::Command(cmd)));
                                }
                            }
                        }
                    }
                    _ => {}
                }

                if inp.encoder_dbl_click {
                    match nav.back(self.frame) {
                        ParamBack::OpenPresets => {
                            self.param_nav = *nav;
                            self.mode = ScreenMode::Presets(PresetNavigation::open(
                                snap.preset_idx,
                                control::presets::preset_categories(),
                            ));
                            return;
                        }
                        ParamBack::ExitEdit
                        | ParamBack::ExitSection
                        | ParamBack::ExitGroups => {}
                    }
                } else if inp.encoder_click {
                    if nav.click(self.frame) == ParamClick::EnterSystem {
                        self.param_nav = *nav;
                        self.mode = ScreenMode::System(SystemNavigation::new());
                        return;
                    }
                }

                if inp.encoder_delta != 0 {
                    if nav.editing && focus.section < SECTIONS.len() {
                        let target = if focus.section == 0 {
                            snap.macro_targets[focus.column]
                        } else {
                            SECTIONS[focus.section].pages[focus.page][focus.column].target
                        };
                        let cur_val =
                            self.section_vals[focus.section][focus.page][focus.column] as i32;
                        let new_val = if let Some(steps) = target.steps() {
                            let cur_idx = target.index(cur_val as u8) as i32;
                            let new_idx = (cur_idx + inp.encoder_delta)
                                .clamp(0, steps as i32 - 1);
                            target.index_pct(new_idx as usize) as i32
                        } else {
                            cur_val + inp.param_delta * 4
                        };
                        let new_val = new_val.clamp(0, 100) as u8;
                        self.section_vals[focus.section][focus.page][focus.column] = new_val;
                        target.emit_commands(new_val, |cmd| emit(UiAction::Command(cmd)));
                    } else {
                        nav.rotate(inp.encoder_delta, self.frame);
                    }
                }
                self.param_nav = *nav;
            }
            ScreenMode::Presets(nav) => {
                let categories = control::presets::preset_categories();
                if categories.is_empty() {
                    if inp.encoder_dbl_click || inp.encoder_click {
                        self.mode = ScreenMode::Params(self.param_nav);
                    }
                    return;
                }

                if inp.encoder_dbl_click {
                    if !nav.back() {
                        self.mode = ScreenMode::Params(self.param_nav);
                    }
                    return;
                }

                if inp.encoder_click {
                    if let PresetClick::Load(preset) =
                        nav.click(categories, snap.preset_idx)
                    {
                        emit(UiAction::SelectPreset(preset));
                    }
                } else if inp.encoder_delta != 0 {
                    nav.rotate(inp.encoder_delta, categories);
                }
            }
            ScreenMode::System(nav) => {
                let active = usb_role_store::active();
                if inp.encoder_dbl_click {
                    // Cancel a pending choice or leave the screen for the carousel.
                    if !nav.back() {
                        self.param_nav.show_groups(self.frame);
                        self.mode = ScreenMode::Params(self.param_nav);
                    }
                    return;
                }
                if inp.encoder_click {
                    if let Some(SystemClick::ApplyUsbRole(role)) = nav.click(active) {
                        if role != active {
                            emit(UiAction::SetUsbRole(role));
                            self.toast = Some(("USB SAVED — REBOOT", self.frame + 50));
                        }
                    }
                } else if inp.encoder_delta != 0 {
                    nav.rotate(inp.encoder_delta);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 8×8 status glyphs (MSB = left pixel)
// ---------------------------------------------------------------------------

const GLYPH_WIFI_ON: [u8; 8] = [
    0b00111100,
    0b01000010,
    0b10011001,
    0b00100100,
    0b01000010,
    0b00011000,
    0b00011000,
    0b00000000,
];

const GLYPH_WIFI_WAIT: [u8; 8] = [
    0b00100100,
    0b00000000,
    0b00011000,
    0b00000000,
    0b00000000,
    0b00011000,
    0b00011000,
    0b00000000,
];

const GLYPH_MIDI: [u8; 8] = [
    0b00111100,
    0b01011010,
    0b10100101,
    0b10000001,
    0b10100101,
    0b01000010,
    0b00111100,
    0b00000000,
];

const GLYPH_VOICE: [u8; 8] = [
    0b00001000,
    0b00011010,
    0b01111001,
    0b01111011,
    0b01111001,
    0b00011010,
    0b00001000,
    0b00000000,
];

// ---------------------------------------------------------------------------
// Pure screen renderer
// ---------------------------------------------------------------------------

pub fn render(state: &UiState, snap: &SystemSnapshot, canvas: &mut Canvas) {
    canvas.clear();
    // OTA is a device-wide modal: audio is muted, so the display shows only
    // upload progress until the reboot.
    if rinsynth_esp32_hw::ota::is_active() {
        render_ota(canvas);
        return;
    }
    // Bottom row is the same on every screen: the 4 physical buttons map to
    // DIST / CHRS / DLY / REV kill switches (filled = FX active).
    let fx = state.fx_on(snap);
    match state.mode {
        ScreenMode::Splash => render_splash(state.frame, snap, canvas),
        ScreenMode::Params(nav) => match nav.level {
            ParamLevel::Home => render_home(state, snap, canvas, fx),
            ParamLevel::Groups => render_param_sections(state, nav, snap, canvas, fx),
            ParamLevel::Section => render_params(state, nav, snap, canvas, fx),
        },
        ScreenMode::Presets(nav) => render_presets(nav, snap, canvas, fx),
        ScreenMode::System(nav) => render_system(nav, canvas, fx),
    }

    // Transient toast overlay (Wi-Fi radio toggle feedback, ~2 s).
    if let Some((msg, until)) = state.toast {
        if state.frame < until {
            let w = Canvas::str_width(msg, 1) + 10;
            let x0 = (WIDTH as i32 - w) / 2;
            canvas.fill_rect(x0, 26, w, 12, true);
            canvas.draw_str_centered(28, msg, 1, false);
        }
    }
}

fn render_splash(frame: u32, _snap: &SystemSnapshot, c: &mut Canvas) {
    // Mirrored wordmark zoom: oversized/cropped type settles into the
    // 124×23 mark, accelerates back toward the viewer, then hands off Home.
    c.load_frame(logo_frame(frame as usize));
}

fn render_ota(c: &mut Canvas) {
    let (rx, total) = rinsynth_esp32_hw::ota::progress();
    c.draw_str_centered(8, "FIRMWARE UPDATE", 1, true);
    c.draw_str_centered(20, "AUDIO MUTED", 1, true);
    let pct = if total > 0 {
        ((rx.min(total)) * 100 / total) as i32
    } else {
        0
    };
    c.rect(8, 34, (WIDTH - 16) as i32, 12, true);
    if pct > 0 {
        c.fill_rect(9, 35, ((WIDTH - 18) as i32 * pct / 100), 10, true);
    }
    let mut buf = [0u8; 24];
    let msg = if total > 0 {
        let mut n = 0;
        for &b in b"RECV ".iter()
            .chain(format_num(rx / 1024, &mut [0u8; 8]).iter())
            .chain(b"/".iter())
            .chain(format_num(total / 1024, &mut [0u8; 8]).iter())
            .chain(b" KB".iter())
        {
            if n < buf.len() {
                buf[n] = b;
                n += 1;
            }
        }
        core::str::from_utf8(&buf[..n]).unwrap_or("...")
    } else {
        "RECEIVING..."
    };
    c.draw_str_centered(52, msg, 1, true);
}

fn format_num(mut v: usize, buf: &mut [u8; 8]) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &buf[i..]
}

fn render_home(state: &UiState, snap: &SystemSnapshot, c: &mut Canvas, fx: [bool; 4]) {
    // Top status strip mirrors the physical hierarchy: health/context at the
    // top, preset identity in the center, knobs above the physical FX row.
    match snap.status {
        Status::Ready => {
            c.draw_icon8(2, 2, &GLYPH_WIFI_ON, true);
            c.draw_str(12, 2, "WEB", 1, true);
        }
        Status::Booting => {
            if (state.frame / 8) % 2 == 0 {
                c.draw_icon8(2, 2, &GLYPH_WIFI_WAIT, true);
            }
            c.draw_str(12, 2, "AP..", 1, true);
        }
        Status::Error => {
            c.fill_rect(1, 1, 29, 9, true);
            c.draw_str(3, 2, "!WEB", 1, false);
        }
    }

    if snap.midi_flash {
        c.fill_rect(36, 1, 34, 9, true);
        c.draw_icon8(38, 2, &GLYPH_MIDI, false);
        c.draw_str(48, 2, "MIDI", 1, false);
    } else if snap.midi_connected {
        c.draw_icon8(38, 2, &GLYPH_MIDI, true);
        c.draw_str(48, 2, "MIDI", 1, true);
    } else {
        c.draw_icon8(38, 2, &GLYPH_MIDI, true);
        c.draw_str(48, 2, "--", 1, true);
    }

    if snap.overload_flash {
        c.fill_rect(76, 1, 51, 9, true);
        c.draw_str(80, 2, "!SHED!", 1, false);
    } else {
        c.draw_icon8(74, 2, &GLYPH_VOICE, true);
        let mut vbuf = [0u8; 10];
        let vstr = format_voices_bpm(snap.active_voices, snap.voice_cap, snap.bpm, &mut vbuf);
        c.draw_str(84, 2, vstr, 1, true);
    }
    c.hline(0, 11, WIDTH as i32, true);

    let mut hdr_buf = [0u8; 22];
    let hdr = format_preset_header(
        snap.preset_idx,
        snap.preset_category,
        snap.is_mono,
        snap.arp_on,
        &mut hdr_buf,
    );
    c.draw_str_centered(14, hdr, 1, true);

    let name = snap.preset_name;
    if name.chars().count() <= 10 {
        c.draw_str_centered(24, name, 2, true);
    } else {
        let total_w = Canvas::str_width(name, 2);
        let max_scroll = (total_w - 120).max(0);
        let cycle = (max_scroll as u32) + 40;
        let pos = state.frame % (cycle * 2);
        let phase = if pos < cycle { pos } else { cycle * 2 - pos };
        let offset = (phase as i32 - 20).clamp(0, max_scroll);
        c.draw_str(4 - offset, 24, name, 2, true);
    }
    c.hline(0, 40, WIDTH as i32, true);

    // Performance slots sit directly above the physical FX buttons, matching
    // the knob row that will occupy that space on the enclosure.
    for col in 0..4 {
        let x0 = (col as i32) * 32;
        let label = snap.macro_labels[col];
        let lw = Canvas::str_width(label, 1);
        c.draw_str(x0 + (32 - lw) / 2, 41, label, 1, true);

        c.rect(x0 + 3, 49, 26, 4, true);
        let fill = ((state.section_vals[0][0][col] as i32) * 24) / 100;
        if fill > 0 {
            c.fill_rect(x0 + 4, 50, fill.clamp(1, 24), 2, true);
        }
        if col < 2 && POTS_ENABLED {
            let tick_x = x0 + 4 + ((state.pot_pos[col] as i32) * 23) / 100;
            c.set_pixel(tick_x, 52, true);
        }
        if col < 3 {
            c.vline(x0 + 31, 41, 12, true);
        }
    }

    draw_fx_row(c, fx);
}

const ICON_SYS: [u8; 8] = [
    0b00100100,
    0b00111100,
    0b11000011,
    0b01011010,
    0b01011010,
    0b11000011,
    0b00111100,
    0b00100100,
];

fn group_name(idx: usize) -> &'static str {
    SECTIONS.get(idx).map_or("SYS", |s| s.name)
}

fn group_icon(idx: usize) -> &'static [u8; 8] {
    SECTIONS.get(idx).map_or(&ICON_SYS, |s| &s.icon)
}

fn render_param_sections(
    _state: &UiState,
    nav: ParamNavigation,
    snap: &SystemSnapshot,
    c: &mut Canvas,
    fx: [bool; 4],
) {
    let selected = nav.focus.section.min(GROUP_COUNT - 1);

    c.fill_rect(0, 0, WIDTH as i32, 11, true);
    c.draw_str(3, 2, "PARAMS", 1, false);
    if let Some(idx) = snap.preset_idx {
        let preset = (idx + 1).min(99);
        let pbuf = [
            b'P',
            b'0' + ((preset / 10) as u8),
            b'0' + ((preset % 10) as u8),
        ];
        if let Ok(ps) = core::str::from_utf8(&pbuf) {
            c.draw_str(46, 2, ps, 1, false);
        }
    }
    let vbuf = [b'V', b'0' + (snap.active_voices.min(9) as u8)];
    if let Ok(vs) = core::str::from_utf8(&vbuf) {
        c.draw_str(72, 2, vs, 1, false);
    }
    if snap.overload_flash {
        c.draw_str(92, 2, "!", 1, false);
    } else if snap.midi_connected || snap.midi_flash {
        c.draw_str(92, 2, "U", 1, false);
    }
    draw_list_position(c, selected, GROUP_COUNT);

    let prev = (selected + GROUP_COUNT - 1) % GROUP_COUNT;
    let next = (selected + 1) % GROUP_COUNT;
    for (idx, x0) in [(prev, 12), (selected, 50), (next, 88)] {
        let focused = idx == selected;
        if focused {
            c.fill_rect(x0, 15, 28, 28, true);
        } else {
            c.rect(x0, 18, 28, 22, true);
        }
        c.draw_icon8(x0 + 10, if focused { 20 } else { 22 }, group_icon(idx), !focused);
        let name = group_name(idx);
        let lw = Canvas::str_width(name, 1);
        c.draw_str(x0 + (28 - lw) / 2, 32, name, 1, !focused);
    }

    let params = SECTIONS
        .get(selected)
        .map_or(0, |sec| sec.pages.iter().map(|page| page.len()).sum::<usize>());
    if selected == SYS_GROUP {
        c.draw_str_centered(45, "SETTINGS", 1, true);
    } else {
        let mut buf = [0u8; 8];
        let mut n = 0;
        if params >= 10 {
            buf[n] = b'0' + ((params / 10).min(9) as u8);
            n += 1;
        }
        buf[n] = b'0' + ((params % 10) as u8);
        n += 1;
        for &ch in b" PARAMS" {
            buf[n] = ch;
            n += 1;
        }
        if let Ok(text) = core::str::from_utf8(&buf[..n]) {
            c.draw_str_centered(45, text, 1, true);
        }
    }

    draw_fx_row(c, fx);
}

fn render_params(
    state: &UiState,
    nav: ParamNavigation,
    snap: &SystemSnapshot,
    c: &mut Canvas,
    fx: [bool; 4],
) {
    let sec_idx = nav.focus.section;
    let page_idx = nav.focus.page;
    let cursor = nav.focus.column;
    let sec = &SECTIONS[sec_idx];
    let page = sec.pages[page_idx];

    // Header: section/page, current preset, and whether rotation navigates or edits.
    c.fill_rect(0, 0, WIDTH as i32, 11, true);
    c.draw_str(3, 2, sec.name, 1, false);
    if sec_idx == 0 {
        let cat_len = snap.preset_category.len().min(4);
        c.draw_str(42, 2, &snap.preset_category[..cat_len], 1, false);
        if let Some(idx) = snap.preset_idx {
            let preset = (idx + 1).min(99);
            let pbuf = [
                b'P',
                b'0' + ((preset / 10) as u8),
                b'0' + ((preset % 10) as u8),
            ];
            if let Ok(ps) = core::str::from_utf8(&pbuf) {
                c.draw_str(72, 2, ps, 1, false);
            }
        }
        let vbuf = [b'V', b'0' + (snap.active_voices.min(9) as u8)];
        if let Ok(vs) = core::str::from_utf8(&vbuf) {
            c.draw_str(92, 2, vs, 1, false);
        }
        if snap.overload_flash {
            c.draw_str(104, 2, "!", 1, false);
        } else if snap.midi_connected || snap.midi_flash {
            c.draw_str(104, 2, "U", 1, false);
        }
    } else {
        let pbuf = [
            b'P',
            b'G',
            b' ',
            b'0' + ((page_idx + 1) as u8),
            b'/',
            b'0' + (sec.pages.len() as u8),
        ];
        if let Ok(ps) = core::str::from_utf8(&pbuf) {
            c.draw_str(42, 2, ps, 1, false);
        }
        c.draw_icon8(80, 2, &sec.icon, false);
        if snap.is_mono {
            c.draw_str(90, 2, "M", 1, false);
        }
        if snap.arp_on {
            c.draw_str(96, 2, "A", 1, false);
        }
        if snap.overload_flash {
            c.draw_str(102, 2, "!", 1, false);
        } else if snap.midi_connected || snap.midi_flash {
            c.draw_str(102, 2, "U", 1, false);
        }
    }
    c.draw_str(110, 2, if nav.editing { "EDT" } else { "NAV" }, 1, false);

    // Parameter columns (x = 0, 32, 64, 96), y = 13..51.
    for (col, slot) in page.iter().enumerate() {
        let x0 = (col as i32) * 32;
        let val = state.section_vals[sec_idx][page_idx][col];
        let focused = col == cursor;

        if focused {
            c.fill_rect(x0 + 1, 13, 30, 9, true);
        }
        let label = if sec_idx == 0 {
            snap.macro_labels[col]
        } else {
            slot.label
        };
        let lw = Canvas::str_width(label, 1);
        c.draw_str(x0 + (32 - lw) / 2, 14, label, 1, !focused);

        c.rect(x0 + 9, 24, 14, 18, true);
        let fill_h = ((val as i32) * 16) / 100;
        if fill_h > 0 {
            let fy = 24 + 17 - fill_h;
            c.fill_rect(x0 + 10, fy, 12, fill_h, true);
        }

        if col < 2 && POTS_ENABLED {
            let ty = 24 + 16 - ((state.pot_pos[col] as i32) * 15) / 100;
            c.hline(x0 + 6, ty, 3, true);
        }

        let mut nbuf = [0u8; 4];
        let target = if sec_idx == 0 {
            snap.macro_targets[col]
        } else {
            slot.target
        };
        let nstr = target
            .value_label(val)
            .unwrap_or_else(|| format_u8(val, &mut nbuf));
        let nw = Canvas::str_width(nstr, 1);
        c.draw_str(x0 + (32 - nw) / 2, 44, nstr, 1, true);

        if col < 3 {
            c.vline(x0 + 31, 12, 40, true);
        }
    }

    draw_fx_row(c, fx);
}

fn render_presets(nav: PresetNavigation, snap: &SystemSnapshot, c: &mut Canvas, fx: [bool; 4]) {
    let categories = control::presets::preset_categories();
    c.fill_rect(0, 0, WIDTH as i32, 11, true);

    match nav.level {
        PresetLevel::Category { selected } => {
            c.draw_str(3, 2, "PRESETS", 1, false);
            draw_list_position(c, selected, categories.len());
            let window = list_window(selected, categories.len(), 4);
            for (row, idx) in (window..categories.len().min(window + 4)).enumerate() {
                let y = 14 + (row as i32) * 10;
                let focused = idx == selected;
                if focused {
                    c.fill_rect(0, y, WIDTH as i32, 9, true);
                }
                c.draw_str(4, y + 1, if focused { ">" } else { " " }, 1, !focused);
                c.draw_str(14, y + 1, &categories[idx].name, 1, !focused);
            }
        }
        PresetLevel::Items {
            category,
            selected,
        } => {
            let cat = &categories[category];
            c.draw_str(3, 2, &cat.name, 1, false);
            draw_list_position(c, selected, cat.preset_indices.len());
            let window = list_window(selected, cat.preset_indices.len(), 4);
            for (row, idx) in (window..cat.preset_indices.len().min(window + 4)).enumerate() {
                let preset_idx = cat.preset_indices[idx];
                let y = 14 + (row as i32) * 10;
                let focused = idx == selected;
                if focused {
                    c.fill_rect(0, y, WIDTH as i32, 9, true);
                }
                let marker = if snap.preset_idx == Some(preset_idx) {
                    "*"
                } else if focused {
                    ">"
                } else {
                    " "
                };
                c.draw_str(4, y + 1, marker, 1, !focused);
                if let Some(summary) = control::preset_summary(preset_idx) {
                    c.draw_str(14, y + 1, &summary.name, 1, !focused);
                }
            }
        }
    }

    draw_fx_row(c, fx);
}

/// System settings reached from the `SYS` carousel card. The USB role
/// picker is a two-value chip row; confirming applies on next boot.
fn render_system(nav: SystemNavigation, c: &mut Canvas, fx: [bool; 4]) {
    let active = usb_role_store::active();
    c.fill_rect(0, 0, WIDTH as i32, 11, true);
    c.draw_str(3, 2, "SYSTEM", 1, false);

    match nav.step {
        SystemStep::Browse => {
            c.fill_rect(0, 14, WIDTH as i32, 9, true);
            c.draw_str(4, 15, "> USB ROLE", 1, false);
            let label = active.label();
            c.draw_str(WIDTH as i32 - 4 - Canvas::str_width(label, 1), 15, label, 1, false);
            c.draw_str_centered(30, "CLICK TO CHANGE", 1, true);
        }
        SystemStep::PickUsbRole { selection } => {
            c.draw_str(4, 15, "USB ROLE", 1, true);
            for (i, role) in [UsbRole::Host, UsbRole::Device].iter().enumerate() {
                let x0 = 20 + (i as i32) * 60;
                let picked = role == &selection;
                if picked {
                    c.fill_rect(x0, 28, 48, 14, true);
                } else {
                    c.rect(x0, 28, 48, 14, true);
                }
                let label = role.label();
                c.draw_str(x0 + (48 - Canvas::str_width(label, 1)) / 2, 32, label, 1, !picked);
            }
            c.draw_str_centered(46, "CLICK APPLY  2X CANCEL", 1, true);
        }
    }

    draw_fx_row(c, fx);
}

fn list_window(selected: usize, count: usize, visible: usize) -> usize {
    if count <= visible {
        0
    } else {
        selected.saturating_sub(visible / 2).min(count - visible)
    }
}

fn draw_list_position(c: &mut Canvas, selected: usize, count: usize) {
    let mut buf = [0u8; 8];
    let mut n = 0;
    let push_u8 = |v: usize, buf: &mut [u8; 8], n: &mut usize| {
        if v >= 10 {
            buf[*n] = b'0' + ((v / 10).min(9) as u8);
            *n += 1;
        }
        buf[*n] = b'0' + ((v % 10) as u8);
        *n += 1;
    };
    push_u8(selected + 1, &mut buf, &mut n);
    buf[n] = b'/';
    n += 1;
    push_u8(count, &mut buf, &mut n);
    if let Ok(text) = core::str::from_utf8(&buf[..n]) {
        c.draw_str(104, 2, text, 1, false);
    }
}

/// Bottom row on every screen: the 4 physical buttons are FX kill switches
/// (DIST / CHRS / DLY / REV). Filled box = stage active, hollow = killed.
fn draw_fx_row(c: &mut Canvas, fx_on: [bool; 4]) {
    const LABELS: [&str; 4] = ["DIST", "CHRS", "DLY", "REV"];
    for (i, &lbl) in LABELS.iter().enumerate() {
        let x0 = (i as i32) * 32;
        let on = fx_on[i];
        if on {
            c.fill_rect(x0 + 1, 54, 30, 10, true);
        } else {
            c.rect(x0 + 1, 54, 30, 10, true);
        }
        let lw = Canvas::str_width(lbl, 1);
        let lx = x0 + (32 - lw) / 2;
        c.draw_str(lx, 56, lbl, 1, !on);
    }
}

fn format_u8<'a>(v: u8, buf: &'a mut [u8; 4]) -> &'a str {
    let mut n = 0;
    if v >= 100 {
        buf[n] = b'1';
        buf[n + 1] = b'0';
        buf[n + 2] = b'0';
        n = 3;
    } else if v >= 10 {
        buf[n] = b'0' + (v / 10);
        buf[n + 1] = b'0' + (v % 10);
        n = 2;
    } else {
        buf[n] = b'0' + v;
        n = 1;
    }
    core::str::from_utf8(&buf[..n]).unwrap_or("0")
}

fn format_voices_bpm<'a>(
    active: usize,
    cap: usize,
    bpm: u16,
    buf: &'a mut [u8; 10],
) -> &'a str {
    buf[0] = b'0' + (active.min(9) as u8);
    buf[1] = b'/';
    buf[2] = b'0' + (cap.min(9) as u8);
    buf[3] = b' ';
    let b = bpm.clamp(20, 999);
    let mut n = 4;
    if b >= 100 {
        buf[n] = b'0' + ((b / 100) as u8);
        n += 1;
    }
    buf[n] = b'0' + (((b / 10) % 10) as u8);
    n += 1;
    buf[n] = b'0' + ((b % 10) as u8);
    n += 1;
    core::str::from_utf8(&buf[..n]).unwrap_or("0/5")
}

fn format_preset_header<'a>(
    idx: Option<usize>,
    cat: &str,
    is_mono: bool,
    arp_on: bool,
    buf: &'a mut [u8; 22],
) -> &'a str {
    let mut n = 0usize;
    let mut push = |bytes: &[u8]| {
        for &b in bytes {
            if n < buf.len() {
                buf[n] = b;
                n += 1;
            }
        }
    };
    match idx {
        Some(i) => {
            let num = (i + 1).min(99);
            push(&[b'P', b'0' + ((num / 10) as u8), b'0' + ((num % 10) as u8), b' ']);
        }
        None => push(b"BOOT "),
    }
    push(b"[");
    push(&cat.as_bytes()[..cat.len().min(6)]);
    push(b"] ");
    push(if is_mono { b"MONO" } else { b"POLY" });
    if arp_on {
        push(b" +ARP");
    }
    core::str::from_utf8(&buf[..n]).unwrap_or("SYNTH")
}

fn ui_task_loop(display: &mut impl Display, inputs: &mut Option<PhysicalInputs<'static>>) -> ! {
    let mut state = UiState::new();
    let mut canvas = Canvas::new();
    info!("oled-ui: task running @ 25 FPS (Home -> Groups/Params, dbl-click = back/presets)");
    loop {
        let inp = inputs
            .as_mut()
            .map_or_else(InputFrame::default, |src| src.poll());
        let snap = SystemSnapshot::collect();
        state.step(&inp, &snap, |action| match action {
            UiAction::Command(cmd) => control::push_cmd(cmd),
            UiAction::SelectPreset(idx) => control::set_program_change(idx),
            UiAction::ToggleWifiRadio => {
                web::toggle_wifi_radio();
            }
            UiAction::SetUsbRole(role) => usb_role_store::request(role),
        });
        render(&state, &snap, &mut canvas);
        display.flush(&canvas);
        FreeRtos::delay_ms(FPS_DELAY_MS);
    }
}

/// Initialize the SPI OLED, FX kill buttons, and PCNT rotary encoder —
/// all pins are caller-selected (breadboard vs `devboard` PCB pinout in
/// main.rs), then spawn the Core 0 UI task.
#[allow(clippy::too_many_arguments)]
pub fn init<SPI, SCLK, MOSI, RES, DC, CS>(
    spi: SPI,
    sclk: SCLK,
    mosi: MOSI,
    res: RES,
    dc: DC,
    cs: CS,
    btn0: impl InputPin + Send + 'static,
    btn1: impl InputPin + Send + 'static,
    btn2: impl InputPin + Send + 'static,
    btn3: impl InputPin + Send + 'static,
    enc_clk: impl InputPin + Send + 'static,
    enc_dt: impl InputPin + Send + 'static,
    enc_sw: impl InputPin + Send + 'static,
) where
    SPI: SpiAnyPins + Send + 'static,
    SCLK: OutputPin + Send + 'static,
    MOSI: OutputPin + Send + 'static,
    RES: OutputPin + Send + 'static,
    DC: OutputPin + Send + 'static,
    CS: OutputPin + Send + 'static,
{
    let mut inputs = match PhysicalInputs::new(
        btn0, btn1, btn2, btn3, enc_clk, enc_dt, enc_sw,
    ) {
        Ok(inp) => Some(inp),
        Err(e) => {
            warn!("oled-ui: physical inputs init failed: {e:?}");
            None
        }
    };

    match Sh1106Spi::new(spi, sclk, mosi, res, dc, cs) {
        Ok(mut drv) => {
            info!("oled-ui: SH1106 SPI + inputs initialized");
            if let Err(e) = std::thread::Builder::new()
                .stack_size(8 * 1024)
                .name("oled-ui".into())
                .spawn(move || ui_task_loop(&mut drv, &mut inputs))
            {
                warn!("oled-ui: failed to spawn task: {e}");
            }
        }
        Err(e) => warn!("oled-ui: SPI display init failed: {e:?}"),
    }
}
