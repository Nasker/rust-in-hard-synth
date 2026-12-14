//! Subtractive-synth surface for the shared `rinsynth_esp32_hw::web` stack:
//! page bytes, preset JSON, and the app-owned `k=` command keys.
//!
//! Shared keys (`on`/`off`/`usb`/`wstop`/`wpow`/`dl`) are handled by the
//! hardware crate before anything reaches `cmd` here.

use rinsynth_model::mod_matrix::{ModDest, ModSlot, ModSource};
use rinsynth_model::params::SynthParam;
use rinsynth_model::presets::Preset;
use rinsynth_model::voice::PolyphonyMode;

use crate::control::{self, push_cmd, SynthCommand};
use rinsynth_esp32_hw::web::{self, query_param, WebApp};

const INDEX_HTML: &str = include_str!("index.html");

static WEBAPP: WebApp = WebApp {
    ap_ssid: "rinsynth-esp32",
    index_html: INDEX_HTML,
    handle_cmd: cmd,
    syx_handler: None,
};

/// Boot-time registration: hand the shared stack our page + command table,
/// then the preset catalog JSON (directory + per-preset UI details).
pub fn init(bank: &[Preset]) {
    web::init_app(&WEBAPP);
    let mut list_json = String::with_capacity(4096);
    list_json.push('[');
    let mut details = Vec::with_capacity(bank.len());
    for (i, p) in bank.iter().enumerate() {
        if i > 0 {
            list_json.push(',');
        }
        list_json.push_str(&format!(
            "{{\"i\":{},\"n\":\"{}\",\"c\":\"{}\"}}",
            i, p.name, p.category
        ));
        details.push(preset_to_ui_json(p));
    }
    list_json.push(']');
    web::init_presets_json(list_json, details);
}

/// App-owned command keys: one `;`-separated segment, already stripped of the
/// shared `usb`/`on`/`off`/`wstop`/`wpow`/`dl` builtins. Always returns true —
/// unknown keys are simply ignored (same semantics the old giant match had).
fn cmd(seg: &str) -> bool {
    let key = query_param(seg, "k").unwrap_or("");
    let val = query_param(seg, "v").unwrap_or("");

    if key == "mslot" {
        let slot_idx: u8 = query_param(seg, "s").and_then(|v| v.parse().ok()).unwrap_or(0);
        let slot = ModSlot {
            enabled: query_param(seg, "en") == Some("1"),
            source: *MOD_SOURCES
                .get(query_param(seg, "src").and_then(|v| v.parse().ok()).unwrap_or(0))
                .unwrap_or(&ModSource::Off),
            dest: *MOD_DESTS
                .get(query_param(seg, "dst").and_then(|v| v.parse().ok()).unwrap_or(0))
                .unwrap_or(&ModDest::Off),
            amount: query_param(seg, "amt")
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(0.0)
                .clamp(-1.0, 1.0),
        };
        push_cmd(SynthCommand::ModSlot(slot_idx, slot));
        return true;
    }

    let Ok(v) = val.parse::<f32>() else {
        return true;
    };
    match key {
        "o1w" => push_cmd(SynthCommand::Param(SynthParam::Osc1Waveform, v)),
        "o2w" => push_cmd(SynthCommand::Param(SynthParam::Osc2Waveform, v)),
        "o3w" => push_cmd(SynthCommand::Param(SynthParam::Osc3Waveform, v)),
        "o4w" => push_cmd(SynthCommand::Param(SynthParam::Osc4Waveform, v)),
        "o1l" => push_cmd(SynthCommand::Param(SynthParam::Osc1Level, v)),
        "o2l" => push_cmd(SynthCommand::Param(SynthParam::Osc2Level, v)),
        "o3l" => push_cmd(SynthCommand::Param(SynthParam::Osc3Level, v)),
        "o4l" => push_cmd(SynthCommand::Param(SynthParam::Osc4Level, v)),
        "o1pw" => push_cmd(SynthCommand::Param(SynthParam::Osc1Pw, v)),
        "o2pw" => push_cmd(SynthCommand::Param(SynthParam::Osc2Pw, v)),
        "o3pw" => push_cmd(SynthCommand::Param(SynthParam::Osc3Pw, v)),
        "o4pw" => push_cmd(SynthCommand::Param(SynthParam::Osc4Pw, v)),
        "o2s" => push_cmd(SynthCommand::Param(SynthParam::Osc2Semitones, v)),
        "o2c" => push_cmd(SynthCommand::Param(SynthParam::Osc2Cents, v)),
        "o3s" => push_cmd(SynthCommand::Param(SynthParam::Osc3Semitones, v)),
        "o3c" => push_cmd(SynthCommand::Param(SynthParam::Osc3Cents, v)),
        "o4s" => push_cmd(SynthCommand::Param(SynthParam::Osc4Semitones, v)),
        "o4c" => push_cmd(SynthCommand::Param(SynthParam::Osc4Cents, v)),
        "o1pn" => push_cmd(SynthCommand::Param(SynthParam::Osc1Pan, v)),
        "o2pn" => push_cmd(SynthCommand::Param(SynthParam::Osc2Pan, v)),
        "o3pn" => push_cmd(SynthCommand::Param(SynthParam::Osc3Pan, v)),
        "o4pn" => push_cmd(SynthCommand::Param(SynthParam::Osc4Pan, v)),
        "fmode" => push_cmd(SynthCommand::FilterMode(v as u8)),
        "cut" => push_cmd(SynthCommand::Param(SynthParam::FilterCutoff, v)),
        "res" => push_cmd(SynthCommand::Param(SynthParam::FilterResonance, v)),
        "fenv" => push_cmd(SynthCommand::Param(SynthParam::FilterEnvAmount, v)),
        "fatk" => push_cmd(SynthCommand::Param(SynthParam::FilterAttack, v)),
        "fdec" => push_cmd(SynthCommand::Param(SynthParam::FilterDecay, v)),
        "fsus" => push_cmd(SynthCommand::Param(SynthParam::FilterSustain, v)),
        "frel" => push_cmd(SynthCommand::Param(SynthParam::FilterRelease, v)),
        "wth" => push_cmd(SynthCommand::Param(SynthParam::StereoWidth, v)),
        "atk" => push_cmd(SynthCommand::Param(SynthParam::Attack, v)),
        "dec" => push_cmd(SynthCommand::Param(SynthParam::Decay, v)),
        "sus" => push_cmd(SynthCommand::Param(SynthParam::Sustain, v)),
        "rel" => push_cmd(SynthCommand::Param(SynthParam::Release, v)),
        "prt" => push_cmd(SynthCommand::Param(SynthParam::PortamentoTime, v)),
        "e3a" => push_cmd(SynthCommand::Env3Attack(v)),
        "e3d" => push_cmd(SynthCommand::Env3Decay(v)),
        "e3s" => push_cmd(SynthCommand::Env3Sustain(v)),
        "e3r" => push_cmd(SynthCommand::Env3Release(v)),
        "mw" => push_cmd(SynthCommand::ModWheel(v)),
        "ldst" => push_cmd(SynthCommand::Param(SynthParam::LfoDestination, v)),
        "lwf" => push_cmd(SynthCommand::Param(SynthParam::LfoWaveform, v)),
        "lrt" => push_cmd(SynthCommand::Param(SynthParam::LfoRate, v)),
        "ldep" => push_cmd(SynthCommand::Param(SynthParam::LfoDepth, v)),
        "l2wf" => push_cmd(SynthCommand::Lfo2Wf(v as u8)),
        "l2rt" => push_cmd(SynthCommand::Lfo2Rate(v)),
        "l2dep" => push_cmd(SynthCommand::Lfo2Depth(v)),
        "bpm" => push_cmd(SynthCommand::Bpm(v)),
        "l1_s" => push_cmd(SynthCommand::Lfo1Sync(v != 0.0)),
        "l1_b" => push_cmd(SynthCommand::Lfo1Beats(v)),
        "l2_s" => push_cmd(SynthCommand::Lfo2Sync(v != 0.0)),
        "l2_b" => push_cmd(SynthCommand::Lfo2Beats(v)),
        "dl_s" => push_cmd(SynthCommand::DelaySync(v != 0.0)),
        "dl_b" => push_cmd(SynthCommand::DelayBeats(v)),
        "dt_e" => push_cmd(SynthCommand::DistEnable(v != 0.0)),
        "dt_t" => push_cmd(SynthCommand::DistType(v as u8)),
        "dt_d" => push_cmd(SynthCommand::DistDrive(v)),
        "dt_m" => push_cmd(SynthCommand::DistMix(v)),
        "ch_r" => push_cmd(SynthCommand::ChorusRate(v)),
        "ch_d" => push_cmd(SynthCommand::ChorusDepth(v)),
        "ch_m" => push_cmd(SynthCommand::ChorusMix(v)),
        "dl_t" => push_cmd(SynthCommand::DelayTime(v)),
        "dl_fb" => push_cmd(SynthCommand::DelayFb(v)),
        "dl_m" => push_cmd(SynthCommand::DelayMix(v)),
        "ar_e" => push_cmd(SynthCommand::ArpOn(v != 0.0)),
        "ar_m" => push_cmd(SynthCommand::ArpMode(v as u8)),
        "ar_r" => push_cmd(SynthCommand::ArpRate(v)),
        "ar_o" => push_cmd(SynthCommand::ArpOct(v as u8)),
        "ar_h" => push_cmd(SynthCommand::ArpHold(v != 0.0)),
        "rv_r" => push_cmd(SynthCommand::RevRoom(v)),
        "rv_d" => push_cmd(SynthCommand::RevDamp(v)),
        "rv_m" => push_cmd(SynthCommand::RevMix(v)),
        "vol" => push_cmd(SynthCommand::Param(SynthParam::MasterVolume, v)),
        "poly" => push_cmd(SynthCommand::PolyMode(v != 0.0)),
        "uni" => push_cmd(SynthCommand::Unison(v as u8)),
        "udet" => push_cmd(SynthCommand::UniDetune(v)),
        "uspr" => push_cmd(SynthCommand::UniSpread(v)),
        "pcap" => push_cmd(SynthCommand::VoiceCap(v as u8)),
        "srate" => push_cmd(SynthCommand::SynthHalf(v != 0.0)),
        _ => {}
    }
    let _ = control::dropped_commands(); // queue pressure observability hook
    true
}

const MOD_SOURCES: [ModSource; 15] = [
    ModSource::Off,
    ModSource::Lfo1,
    ModSource::Lfo2,
    ModSource::AmpEnv,
    ModSource::FilterEnv,
    ModSource::Env3,
    ModSource::Velocity,
    ModSource::KeyTrack,
    ModSource::ModWheel,
    ModSource::Aftertouch,
    ModSource::PitchBend,
    ModSource::Osc4,
    ModSource::Constant,
    ModSource::Lfo3,
    ModSource::Env4,
];

const MOD_DESTS: [ModDest; 18] = [
    ModDest::Off,
    ModDest::AllPitch,
    ModDest::FilterCutoff,
    ModDest::FilterResonance,
    ModDest::Amplitude,
    ModDest::Osc1Pitch,
    ModDest::Osc2Pitch,
    ModDest::Osc3Pitch,
    ModDest::Osc1Level,
    ModDest::Osc2Level,
    ModDest::Osc3Level,
    ModDest::Osc1Pan,
    ModDest::Osc2Pan,
    ModDest::Osc3Pan,
    ModDest::Osc1Pw,
    ModDest::Osc2Pw,
    ModDest::Osc3Pw,
    ModDest::Lfo1Rate,
];

fn src_to_idx(s: ModSource) -> usize {
    MOD_SOURCES.iter().position(|&x| x == s).unwrap_or(0)
}

fn dst_to_idx(d: ModDest) -> usize {
    MOD_DESTS.iter().position(|&x| x == d).unwrap_or(0)
}

fn preset_to_ui_json(p: &Preset) -> String {
    let mut m_json = String::with_capacity(256);
    m_json.push('[');
    for i in 0..8 {
        if i > 0 {
            m_json.push(',');
        }
        let s = &p.mod_matrix.slots[i];
        m_json.push_str(&format!(
            "[{},{},{},{:.2}]",
            if s.enabled { 1 } else { 0 },
            src_to_idx(s.source),
            dst_to_idx(s.dest),
            s.amount
        ));
    }
    m_json.push(']');

    format!(
        concat!(
            "{{",
            "\"o1w\":{},\"o2w\":{},\"o3w\":{},\"o4w\":{},",
            "\"o1l\":{:.3},\"o2l\":{:.3},\"o3l\":{:.3},\"o4l\":{:.3},",
            "\"o1pw\":{:.3},\"o2pw\":{:.3},\"o3pw\":{:.3},\"o4pw\":{:.3},",
            "\"o2s\":{},\"o2c\":{},\"o3s\":{},\"o3c\":{},\"o4s\":{},\"o4c\":{},",
            "\"o1pn\":{:.3},\"o2pn\":{:.3},\"o3pn\":{:.3},\"o4pn\":{:.3},",
            "\"cut\":{:.1},\"res\":{:.3},\"fenv\":{:.3},",
            "\"fatk\":{:.3},\"fdec\":{:.3},\"fsus\":{:.3},\"frel\":{:.3},",
            "\"wth\":{:.3},",
            "\"atk\":{:.3},\"dec\":{:.3},\"sus\":{:.3},\"rel\":{:.3},\"prt\":{:.3},",
            "\"e3a\":{:.3},\"e3d\":{:.3},\"e3s\":{:.3},\"e3r\":{:.3},",
            "\"ldst\":{},\"lwf\":{},\"lrt\":{:.3},\"ldep\":{:.3},",
            "\"l2wf\":{},\"l2rt\":{:.3},\"l2dep\":{:.3},",
            "\"bpm\":{:.1},\"l1_s\":{},\"l1_b\":{:.4},\"l2_s\":{},\"l2_b\":{:.4},\"dl_s\":{},\"dl_b\":{:.4},",
            "\"poly\":{},\"uni\":{},\"udet\":{:.1},\"uspr\":{:.2},",
            "\"dt_e\":{},\"dt_t\":{},\"dt_d\":{:.3},\"dt_m\":{:.3},",
            "\"ch_r\":{:.3},\"ch_d\":{:.3},\"ch_m\":{:.3},",
            "\"dl_t\":{:.3},\"dl_fb\":{:.3},\"dl_m\":{:.3},",
            "\"rv_r\":{:.3},\"rv_d\":{:.3},\"rv_m\":{:.3},",
            "\"vol\":{:.3},\"m\":{}",
            "}}"
        ),
        p.osc1_waveform as u8,
        p.osc2_waveform as u8,
        p.osc3_waveform as u8,
        p.osc4_waveform as u8,
        p.osc1_level,
        p.osc2_level,
        p.osc3_level,
        p.osc4_level,
        p.osc1_pw,
        p.osc2_pw,
        p.osc3_pw,
        p.osc4_pw,
        p.osc2_semitones,
        p.osc2_cents,
        p.osc3_semitones,
        p.osc3_cents,
        p.osc4_semitones,
        p.osc4_cents,
        p.osc1_pan,
        p.osc2_pan,
        p.osc3_pan,
        p.osc4_pan,
        p.filter_cutoff,
        p.filter_resonance,
        p.filter_env_amount,
        p.filter_attack,
        p.filter_decay,
        p.filter_sustain,
        p.filter_release,
        p.stereo_width,
        p.amp_attack,
        p.amp_decay,
        p.amp_sustain,
        p.amp_release,
        p.portamento_time,
        p.env3_attack,
        p.env3_decay,
        p.env3_sustain,
        p.env3_release,
        p.lfo_destination as u8,
        p.lfo_waveform as u8,
        p.lfo_rate,
        p.lfo_depth,
        p.lfo2_waveform as u8,
        p.lfo2_rate,
        p.lfo2_depth,
        p.tempo_bpm,
        if p.lfo1_sync { 1 } else { 0 },
        p.lfo1_beats,
        if p.lfo2_sync { 1 } else { 0 },
        p.lfo2_beats,
        if p.delay_sync { 1 } else { 0 },
        p.delay_beats,
        if p.polyphony_mode == PolyphonyMode::Poly { 1 } else { 0 },
        p.unison_voices,
        p.unison_detune,
        p.unison_spread,
        if p.distortion_enabled { 1 } else { 0 },
        p.distortion_type.index(),
        p.distortion_drive,
        p.distortion_mix,
        p.chorus_rate,
        p.chorus_depth,
        if p.chorus_enabled { p.chorus_mix } else { 0.0 },
        p.delay_time,
        p.delay_feedback,
        if p.delay_enabled { p.delay_mix } else { 0.0 },
        p.reverb_room_size,
        p.reverb_damping,
        if p.reverb_enabled { p.reverb_mix } else { 0.0 },
        p.master_volume,
        m_json,
    )
}
