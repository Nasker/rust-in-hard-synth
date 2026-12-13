<# rinsynth-esp32 — Agent Context

ESP32-S3 standalone synthesizer in Rust (esp-idf-svc / cargo-esp). Audio is
synthesized on-device and output through a PCM5102 DAC. The single USB OTG
port runs one persisted role per boot — USB-MIDI host (default) or a
class-compliant USB-MIDI device. Browser control over Wi-Fi SoftAP +
HTTP/WebSocket.

Related repos:
- DSP + model: `/home/oscarmartinez/Documents/PlatformIO/Projects/audio-tools`
  (independent workspace; shared crates live under `crates/`;
  `rinsynth-dsp/src/embedded.rs` = lean static-dispatch engine,
  `rinsynth-dsp/src/effects.rs` = Distortion→Chorus→PingPongDelay→Reverb chain)
- Desktop/plugin consumer: `/home/oscarmartinez/Documents/PlatformIO/Projects/RustInSynth`
- Legacy C reference synth: `/home/oscarmartinez/Documents/PlatformIO/Projects/synth/main/synth.c`

## Hardware

- ESP32-S3 rev v0.2, 16 MB flash, 8 MB octal PSRAM
- PCM5102: BCK=GPIO6, LRCK/WS=GPIO4, DIN=GPIO5, MCLK=GPIO7 (breadboard);
  `devboard`: BCK=GPIO21, LRCK/WS=GPIO45, DIN=GPIO0, MCLK=GPIO39
- I2S: 44100 Hz, stereo 16-bit, 256-frame blocks (~5.805 ms deadline)
- UART/flash: `/dev/ttyACM0` (CH340). USB OTG port role is persisted in
  NVS `usb`/`role` (`0`=host default, `1`=device); see "USB OTG role" below
- OLED 1.3" SH1106 (SPI2): SCK=GPIO9, MOSI=GPIO10, RES=GPIO11, DC=GPIO12,
  CS=GPIO13 (breadboard); `devboard`: SCK=41, MOSI=40, RES=42, DC=2, CS=1
- Rotary encoder (PCNT): CLK=GPIO38, DT=GPIO39, SW=GPIO40 (breadboard);
  `devboard`: CLK=GPIO15, DT=GPIO47, SW=GPIO9
- FX buttons L→R: GPIO41, GPIO42, GPIO2, GPIO1 (breadboard);
  `devboard`: GPIO8, GPIO18, GPIO17, GPIO16 (PCB SW1/SW2/SW4/SW5 row)
- Dev-board pots (4×, ADC1): GPIO4, GPIO5, GPIO6, GPIO7 — PCB
  `pcb-rust-in-synth` wires these; ADC read path not yet implemented
- Dev-board DIN-5 MIDI IN only (PCB): RX=GPIO14 (H11L1S optocoupler
  output); no MIDI OUT; UART MIDI driver not yet implemented
- Dev-board microSD (PCB, SPI): CS=GPIO10, MOSI=GPIO11, SCK=GPIO12,
  MISO=GPIO13 — driver not yet implemented
- Dev-board PCM1860 ADC I2S input (PCB): DOUT=GPIO38 — I2S RX path not
  yet implemented. GPIO33-37 are octal-PSRAM pins on the N16R8 and must
  never be assigned (that's why I2S moved off 35/36/37); GPIO46 left
  unassigned (input-only strapping pin — encoder DT moved off it because
  it has no internal pull-up), GPIO48 stays the RGB status LED
- Dev-board audio I/O: PCM1860 ADC (VINL1/AUDIO_IN_L, VINR1/AUDIO_IN_R),
  PCM5102 DAC (OUTL/AUDIO_OUT_L, OUTR/AUDIO_OUT_R) →
  4× Neutrik NRJ6HF-1 6.35mm jacks (J1-J4) on the audio sheet
- Task layout: audio render pinned to Core 1; USB (host task OR TinyUSB
  device task, never both) + Wi-Fi/HTTP on Core 0; MIDI→audio via
  lock-free SPSC ring (`control::push_midi_event`)

## Build / flash / test

```bash
cd ~/Documents/PlatformIO/Projects/audio-tools && cargo test --workspace
cd ~/Documents/PlatformIO/Projects/rinsynth-esp32 && cargo build --release
# dev-board pinout (FX btn 3/4 on GPIO15/16): cargo build --release --features devboard
~/.cargo/bin/espflash flash --port /dev/ttyACM0 --monitor target/xtensa-esp32s3-espidf/release/rinsynth-esp32
# if auto-reset fails: hold BOOT, tap RESET, release BOOT; use --before no-reset
```

## Engine status (what works)

- 4-voice+ polyphony (pool of 6), 4× PolyBLEP oscillators/voice (`MAX_OSCS=4`),
  TPT SVF (Zavalishin), amp+filter+env3 ADSRs, LFO1/LFO2, glide, velocity
- Control-rate ModMatrix (every 64 samples); Osc4 usable as audio-rate FM/RM source
- Bus peak limiter + soft clip; voice stealing protects held bass notes
- USB-MIDI: Note On/Off, PitchBend, CC, Program Change; full 30-CC map incl.
  CC70/ProgramChange = preset select (85 factory presets)
- SoftAP `rinsynth-esp32` @ http://192.168.71.1 — themed Web UI (SYNTH /
  ROUTING MATRIX / PRESETS / WIFI-NET tabs), captive portal (DNS :53 + probe
  handlers), AP+STA mode with NVS-persisted credentials

## Resolved: Web UI unresponsiveness (root-caused & fixed on hardware 2026-10-23)

Two distinct root causes were found and fixed; the UI stall no longer
reproduces under sustained load.

### Root cause 1 — internal-RAM exhaustion (the page-load stall)

`CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL=16384` forced every heap alloc ≤16 KB —
including all lwIP/Wi-Fi buffers — into the ~180 KB internal pool. Only ~13 KB
remained free at idle; each TCP response pinned ~7-9 KB of DMA-capable TX
pbufs, and 2-3 concurrent transfers emptied the pool. Symptom on the wire:
any downlink frame >~1315 B was silently dropped, so the 38 KB index stalled
after ~1 TCP window while small requests still worked.

Fix (`sdkconfig.defaults`):
- `CONFIG_SPIRAM_TRY_ALLOCATE_WIFI_LWIP=y` — Wi-Fi/lwIP mallocs prefer PSRAM
  (Wi-Fi copies TX pbufs into its own internal DMA buffers at send time, so
  this is safe)
- `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL=16384→1024`
- `CONFIG_SPIRAM_MALLOC_RESERVE_INTERNAL=32768` (untouched — DMA reserve)
- `CONFIG_ESP_WIFI_AMPDU_TX_ENABLED=n` — not the root cause (large frames
  died with or without it); kept off to simplify the TX path
- `CONFIG_LWIP_MAX_SOCKETS=10→16`, `max_open_sockets=7→12`

Result: free internal RAM ~13 KB → ~50 KB, index loads in ~120 ms.

### Root cause 2 — WS stream desync on control frames (the 10s death)

`httpd` reads each frame's first byte itself, then calls the URI handler only
for data frames (`ws_type < CLOSE`) unless `handle_ws_control_frames` is set.
Without it, a client PONG's remaining bytes stayed in the socket, desynced the
stream, and the next parse failed "not properly masked" → session killed. It
was latent until the server-side PING watchdog made browsers reply PONG — so
every WS connection died ~10 s in. Fixed by `handle_ws_control_frames: true`
on the `/ws` URI (handler consumes whole frames; CLOSE handled by httpd too).

### Other hardening from the same round

- `ws_ping` watchdog: every 10 s, `httpd_queue_work` sends a server PING to
  each WS session (fd re-validated inside the work fn); send failure →
  `httpd_sess_trigger_close`; client PONGs refresh session LRU
- TCP keep-alive on httpd sockets (idle 10 s, 2×5 s probes); `lru_purge_enable`
- `recv_wait_timeout` 5→2 s, `send_wait_timeout` 5→3 s
- JS: dropped the `bufferedAmount`→`/cmd` fetch fallback (fetch-storm under
  congestion); dirty params go out as ONE `;`-batched WS frame per 25 ms tick;
  `handle_query` splits `;`; WS frame cap 256→1024 B
- `usb_midi` SPSC ring had two producers (usb_client + httpd tasks) — pushes
  serialized under `PUSH_LOCK`, consumer pop stays lock-free
- Telemetry: `mon:` log every ~10 s prints free internal heap + httpd session
  count (watch it during soaks)

### Verified on hardware

- 15/15 + 10/10 index fetches, ~120 ms each; heap flat, sessions→0
- 60 s WS soak: 187 batched `;` commands, 6 watchdog pings PONG'd, no reset
- Multi-client: 3 concurrent WS + 526 preset fetches + 2 RST-aborted stale
  sessions — all cleaned up, heap recovered to baseline
- Audio: render ≤ ~5.3 ms/block idle, ~6.7 ms peak under WS load, 0 I2S
  write errors (PSRAM bus contention raises render max slightly — watch it)

### Still to verify

- Real browser drag-a-thon (minutes of slider drags on a phone)
- AP+STA mode after the PSRAM change; captive-DNS under load
- USB host enumeration sometimes logs `ESP_ERR_NO_MEM` endpoint allocs before
  reporting the interface ready — monitor separately

`httpd_sock_err ... recv : 104/128` + "not properly masked" after a client
closes without a WS CLOSE frame is expected teardown noise, not a bug.

## DSP budget audit + overload control (2026-10-23)

The "awful distortion depending on patch/voices" was **I2S underrun crackle**,
not bus clipping: at 6 voices + heavy FX the render passed the 5.805 ms
deadline and DMA starved (measured up to ~10 ms). A `peak:` meter in the
per-second telemetry now shows the post-limiter level directly (>1.0 would be
i16-conversion clipping — observed 0.2-0.3 under load, so the limiter works).

### Measured cost (instrumented build, cyc/sample; budget = 5442 @240 MHz)

- Per voice ≈ 900 cyc/sample (osc ~590 for 4 PolyBLEPs, filt ~200, env ~105)
- FX chain flat ~1115 cyc/sample idle → ~1400 with Tube distortion on;
  Fuzz/Bitcrush are much cheaper (one preset measured fx=303 total)
- Control/mod-matrix ~90-180 cyc/sample
- Profiler probes add ~150 cyc/sample total overhead — an uninstrumented
  build has ~5% more headroom
- Extrapolated worst case (6 voices + all FX + distortion): ~6800 cyc/sample
  ≈ 7.3 ms — **over deadline** → that is why 6-voice complex patches crackled

### CPU governor (`src/audio/governor.rs`, called by `src/audio_task.rs`)

- Warm-up: no shedding for the first `WARMUP_BLOCKS` (~10 s) — Wi-Fi/HTTP
  bring-up starves the render core and would otherwise shed before the
  user plays a note.
- Shedding is **rate-based, not streak-based**: `dyn_cap -= 1` (floor 1)
  only on sustained overload — ≥12 consecutive lates (~70 ms solid
  overrun) or ≥16 of the last 64 blocks late (~25%). A transient
  Wi-Fi/PSRAM burst can no longer collapse polyphony to mono (the old
  4-consecutive-late rule did exactly that, then took ~5 s/voice back).
  NOTE: a governor-driven half-rate-render tier was tried and REVERTED —
  the 22.05 kHz quality drop was plainly audible; user prefers shedding.
- Restore: ~2 s of on-time blocks AND the worst block < 75% of the
  deadline AND < 4 lates in the rolling window → cap +1.
- `shed_voice()` keeps firing while *active* voices exceed the cap,
  fading the least-important voice over ~70 ms. Priority: quietest
  release tail (>100 ms), then quietest held non-bass above the cap,
  then quietest held non-bass anywhere; Attack voices are never
  held-candidates (fresh notes mid-ramp read as quiet but are the most
  audible loss). `LeanVoice.cfgd_release` stores the configured release,
  restored on `note_on`.
- CAUTION: `ADSREnvelope::release()` recomputes its decrement from the
  *current* amplitude — re-releasing a fading voice restarts a full
  fade, which pinned the governor in a zombie-shed loop until the
  <=100 ms skip was added. Keep the shed fade below that threshold or
  adjust both.
- BootStress (`src/audio/patches.rs`) enables four oscillators, Osc4→Osc1Pitch
  audio-rate FM, three modulation slots, Tube distortion and all stereo FX.
  It is a demanding diagnostic patch, not proof that every possible patch fits.
- User ceiling: `Poly` slider (1-6) → `pcap` → `SynthCommand::VoiceCap` →
  control-state atomic; governor clamps to it. Default 5, pool size 6.
- The current boot showcase (`src/audio/boot_demo.rs`) is a single 660-block
  harmonic-minor sweep followed by strummed i→V→iv. Sweep steps are 20 blocks;
  chord rolls are 6 blocks per tone. First two chords release after 64 blocks,
  the final iv after 150. Timed releases avoid excessive tail overlap.
- Demo completion/cancellation switches to Init+ unless a factory preset was
  selected, releases demo pitches and cancels pending strums. USB NoteOn or
  browser note input cancels it; preset selection alone does not.
- `CONFIG_ESP_TASK_WDT_CHECK_IDLE_TASK_CPU1=n` — Core 1 is a dedicated RT
  render loop that legitimately starves IDLE1; the WDT backtrace itself
  stalled render ~20 ms. Real overruns are reported via `late:` instead.

### Distortion: already ported, now exposed

The desktop `EffectsChain` (Distortion→Chorus→Delay→Reverb) already runs in
`EmbeddedEngine`; 18 factory presets enable distortion (Tube/Fuzz/Bitcrush/
Fold all used) with no UI control — that alone read as "distorts awfully".
- UI: DISTORTION group in the effects column — On/Off, type buttons
  (Tube/Fuzz/Crush/Fold), Drive + Mix sliders; preset JSON carries
  `dt_e/dt_t/dt_d/dt_m` so loading a preset updates the controls
- Hot path: `tanh` → Padé [3/3] (|err|≤0.02, saturates |x|>3), Fold `sin` →
  `sine_lut` (explicit TAU wrap first — sine_lut only wraps ±1 turn),
  per-sample `sqrt` level compensation cached in `set_drive`
- Per-stage profiling: `profile::add` instrumentation in `embedded.rs`
  (env/ctrl/osc/filt/fx counters, `pstage!` = one predictable branch when the
  hook is off; `PROFILE_HOOK` const in main.rs installs the Xtensa `ccount`
  reader — set false to reclaim probe overhead in production)

### RF interference (audible ~10 Hz click — confirmed, mitigated)

A periodic click audible in the DAC output was confirmed to be Wi-Fi TX
bursts coupling into the analog path: dead silent during a `wstop`
radio-off window. AP beacons fire ~every 102 ms (hardcoded 100-TU in
esp-idf-svc) — hence ~8-10 Hz. Mitigations: `esp_wifi_set_max_tx_power(40)`
(10 dBm) at boot — ~10x less burst energy; `wpow`/`wstop` cmd keys allow
live tuning (wpow = quarter-dBm 4..80). If it persists: decouple the
PCM5102 rail (ferrite bead + 100 nF/10 µF at VCC) and keep USB/I2S
wiring away from the module antenna.

### Remaining DSP notes

- Voice pool is inline: `EmbeddedEngine.voices` is `[LeanVoice; MAX_VOICE_POOL=8]`
  with `pool_len` bounding the usable subset (fw uses 6). NOT a `Vec` — a
  ~3.9 KB heap alloc would land in PSRAM (>1 KB prefers SPIRAM under
  `SPIRAM_MALLOC_ALWAYSINTERNAL=1024`) and force every per-sample voice
  access over the octal bus. The engine struct lives on the audio task's
  24 KB internal-RAM stack (~11 KB used after the change). Reverb/delay
  buffers stay in PSRAM — too big for internal and only streamed.
- SVF bypass: `LeanVoice.filter_bypass` skips the per-sample TPT update
  when the filter is audibly transparent — lowpass, cutoff at top clamp,
  reso ≈ 0, AND no effective modulator (fenv ≈ 0, no LFO/mod-matrix route
  to cutoff/reso; the implicit mod-wheel LFO1→cutoff route counts only
  when wheel+depth > 0.01). ~150 cyc/sample/voice saved (filt 402→96 on
  2 voices). Filter state resets on re-entry; conditions re-evaluated
  each control tick so it never flaps mid-note.
- In the instrumented build the governor settles ~cap 2-3 under 4-osc +
  all-FX load; uninstrumented should hold ~4. Half-rate rendering is now a
  runtime A/B: `SynthRate` UI buttons / `srate` cmd flip the engine 44100 ↔
  22050 at the block boundary (`vm.set_sample_rate` re-derives coefficients
  in place; 128 synth frames + Catmull-Rom 2x upsample, ~half render cost).
- `peak:` telemetry answers "is it still clipping" at a glance; `late:`
  answers "is it still underrunning". Both reset each ~1 s window.
- Gain staging, SVF resonance & de-zippering:
  - `OSC_GAIN = 0.085` (~-9.3 dB vs the old single-voice `0.25`) with linear
    velocity (`0.0..1.0`). Oscillator levels use `osc_level_gain`: a gentle
    audio taper `x * (0.4 + 0.6 * x)` on pitched waveforms and a quadratic
    taper `x * x * 0.65` on `WaveformType::Noise` so low slider values
    (`0.01..0.15`) provide whisper-quiet "air" while `1.0` reaches full
    equal-loudness output.
  - `TptSvf`: `in_gain = 1.0 / (1.0 + 1.1 * r * r)` pads high-Q inputs, and
    the bandpass resonator state (`ic1`) uses a division-free C1-continuous
    cubic soft saturator above `0.24` (asymptotes to `±0.40`, replacing the
    old step-discontinuous clamp at `0.60`), keeping low-frequency resonant
    fundamentals inside the per-voice budget.
  - Post-FX `Master Volume` uses an audio-taper makeup curve
    `v * (0.75 + 0.75 * v)` (`0.0..1.0 -> 0.0..1.5`, up to `+3.5 dB` boost at
    full throw before the `0.90`-knee C1 `soft_clip`).
  - Parameter de-zippering & per-sample LFO ramps: `smooth_master_gain`
    glides per-sample (`0.0015` one-pole, ~15 ms), `smooth_cutoff` glides at
    control rate, and per-oscillator stereo `gains` + `amp_lfo` ramp linearly
    every audio sample (`gain_steps` / `amp_lfo_step` across the 64-sample
    `CONTROL_DIV` interval with a 0.45 slew factor) so LFO modulation on
    Balance/Pan or Volume/Tremolo never produces 689 Hz staircase "shizzle".
  - NOTE: a synth-wide smoothing pass (smooth PW/detune/unison/FM-RM/
    pitch/cutoff/reso/fenv-amount/width/sustain slews, waveform-change
    gain dips, filter-mode crossfade, FX enable gates, distortion-type
    crossfade, fractional delay reads, reverb room/damping convergence —
    commits 107131a + 4c5f056 in RustInSynth) was REVERTED to a92f640 on
    2026-10-30. It added enough per-sample/per-tick cost to push render
    past the deadline on dense patches, and the user prefers occasional
    switch clicks over any polyphony headroom loss. Kept: per-sample
    `gain_steps`/`amp_lfo_step` LFO ramps (b5def12) and oscillator level
    tapers (a92f640) — those predate the pass and were confirmed wanted.
    Do not reintroduce broad parameter smoothing without a DSP budget
    plan.

### Tempo Sync (LFO 1, LFO 2, Delay, and USB-MIDI Clock)

- `EmbeddedEngine` stores `bpm` (20..300, default 120), `lfo1_sync`/`lfo1_beats`,
  and `lfo2_sync`/`lfo2_beats` alongside `EffectsChain`'s `delay_sync`/`delay_beats`.
- When synced, LFO rate in Hz is `(bpm / 60.0) / beats` and delay time in seconds
  is `beats * 60.0 / bpm` (computed on parameter/BPM/preset change — zero extra
  per-sample DSP cost). Disabling sync restores the stored unsynced Hz rate.
- Web UI & command keys: `bpm`, `l1_s`/`l1_b`, `l2_s`/`l2_b`, `dl_s`/`dl_b`,
  plus a browser **TAP** tempo button (`#tap-bpm`) and 10 beat divisions
  (`4 Bars`=16 .. `1/32`=0.125, including `1/8D`=0.75 and `1/16D`=0.375).
- USB-MIDI Timing Clock (`0xF8`, 24 PPQN) is tracked in `src/midi_input.rs`
  (`ClockTracker`) over 6-tick (1/16-note) windows with an EMA filter and
  auto-updates `vm.set_bpm(...)`.

### Mono Mode + Unison (key stack, legato, voice stacking)

- `EmbeddedEngine` honors `preset.polyphony_mode` (and the `poly` cmd key /
  Mode buttons in the UI) via `set_polyphony_mode`: no-op when unchanged, and
  on a real switch the key stack is cleared + all voices released (desktop
  `VoiceManager` semantics).
- Mono uses a fixed-capacity last-note-priority `key_stack` (16 entries) —
  releasing the sounding note falls back to the previous held note with its
  original velocity (legato retrigger; portamento still glides), releasing a
  non-top held note changes nothing.
- Mono unison: `unison_voices` (1..6), `unison_detune` (cents, ±edge),
  `unison_spread` (0..1) are Preset fields. `trigger_mono` fires
  `min(unison, voice_cap)` voices with symmetric detune (`uni_mul` folded
  into `set_osc_freqs`), linear stereo taper + 1/sqrt(n) loudness
  compensation (`uni_gain`), and golden-ratio phase decorrelation on fresh
  starts. Unison applies to Mono only — poly allocation/CPU is untouched.
- Web UI & command keys: `poly` (0 Mono / 1 Poly), `uni`, `udet`, `uspr`;
  preset JSON emits `poly`/`uni`/`udet`/`uspr` so loads update the controls.

### Physical Hardware UI (OLED + Rotary Encoder + Pots + Buttons)

- **Shared Core 0 control surface**: `control::push_cmd(SynthCommand)` serializes
  producers while keeping the unique Core 1 audio consumer lock-free. Both the
  physical UI task and HTTP/WS adapter use this transport-neutral API.
  `control::current_bpm()`, `control::current_preset_index()`,
  `control::user_voice_cap()`, and `control::BEAT_DIVISIONS` provide readouts
  and shared constants for the OLED status header.
- **Pin & ADC rules**:
  - Occupied: `GPIO 4, 5, 6, 7` (PCM5102 I2S), `GPIO 19, 20` (USB OTG),
    `GPIO 43, 44` (UART0), `GPIO 26–37` (Flash/Octal PSRAM).
  - **Analog pots MUST use `ADC1` (`GPIO 1–10`)** — `ADC2` (`GPIO 11–20`)
    conflicts with Wi-Fi on ESP32-S3. Use 100 nF decoupling at each wiper +
    software EMA + ~1% hysteresis deadband so Wi-Fi TX bursts don't jitter knobs.
  - **Rotary encoder**: use hardware `PCNT` peripheral (e.g., `GPIO 38, 39`,
    switch on `GPIO 40`) — zero CPU interrupt overhead.
  - **OLED (128×64 1.3" SH1106 SPI, `src/display.rs` + `src/ui.rs`)**: SPI2 DMA
    on `GPIO 9` (CLK), `GPIO 10` (MOSI), `GPIO 11` (RES), `GPIO 12` (DC),
    `GPIO 13` (CS), driven from a low-priority Core 0 task (~25 FPS).
  - **Status LED (`src/status.rs`)**: onboard WS2812 on `GPIO 48` via RMT
    (`TxChannelDriver` + `SimpleEncoder`) behind `trait Indicator`; lock-free
    atomic producer API (`status::set(Status)` / `status::notify(Event)`).
  - Encoder grammar: PERFORMANCE HOME is default; first detent/click reveals
    PARAM GROUPS without moving selection, later detents select sections, click
    enters the highlighted section, and 5 s idle/double-click returns home.
    Inside a section, rotate moves parameters, click toggles value edit, and
    double-click backs out. Double-click at home opens the two-level preset
    browser; long press is the temporary Wi-Fi RF diagnostic.
    `src/ui_navigation.rs` owns host-testable cursor/browser math.
  - Full state-machine / macro / arpeggiator plan lives in `PHYSICAL_UI.md`.
  - **SYSTEM screen** (trailing `SYS` carousel card): device settings that
    reboot or reconfigure hardware. Currently `USB ROLE` (below).

### USB OTG role (`src/usb_role_store.rs` + `src/usb_device_midi.rs`)

- The ESP32-S3 has ONE USB OTG controller: each boot runs it as **host**
  (`usb_midi.rs`, keyboards/controllers plug into the synth — the default)
  or **device** (`usb_device_midi.rs`, the synth enumerates as a
  class-compliant "RustInSynth" USB-MIDI device on a computer).
- The role persists in NVS namespace `usb`, key `role` (`0` host / `1`
  device) and applies only at boot. Changing it via the OLED SYS screen or
  `GET /cmd?k=usb&v=host|device` saves the value and reboots after ~600 ms.
- `src/usb_role.rs` (lib): pure `UsbRole` policy + serialization.
  `src/midi_input.rs` (lib): shared USB-MIDI packet decoding, `ClockTracker`,
  and `dispatch` so host, device and a future DIN-5 UART path behave identically.
- `components/rin_usb_device`: tiny C shim — TinyUSB descriptors + driver
  install (C macros can't be expressed in Rust). RX packets are pushed to a
  Rust callback from the TinyUSB task. Pinned to `espressif/esp_tinyusb
  ~1.7.6` (1.x matches both the IDF tusb_midi example and the headers
  esp-idf-sys 0.38 bindgen expects; 2.x headers are incompatible).
- `sdkconfig.defaults`: `CONFIG_TINYUSB_MIDI_COUNT=1`,
  `CONFIG_TINYUSB_TASK_AFFINITY_CPU0=y` + `=0x0` — the TinyUSB task defaults
  to CPU1 and MUST stay off the render core.
- Descriptors: Espressif VID + TinyUSB auto-PID (0x4008 = MIDI-only),
  strings "RustInSynth" / serial = chip MAC. Self-powered monitoring off
  (bus-powered). VBUS: in host mode the port may source 5 V — check the PCB
  VBUS switch before plugging the port into a computer in device mode.
- `SystemSnapshot.midi_connected` reflects host attach, device mount, or
  any seen MIDI traffic.

## OTA firmware updates (feature/ota)

- Partitions: `otadata` + `ota_0`/`ota_1` (3.5 MB each) + `storage` SPIFFS
  ~8.9 MB. The table itself can never be OTA'd — first flash of a new table
  is a UART job: `espflash flash --partition-table partitions.csv ...`
- `src/ota.rs`: `POST /ota` streams a `.bin` into the next slot via
  `esp_ota_write` (sequential-writes = incremental erase). `OTA_ACTIVE`
  mutes the Core-1 render to silence for the whole transfer — flash
  erases stall XIP on both cores, so rendering would just crackle.
- Rollback: `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y` — a new image boots
  "pending verify" and `main.rs` calls
  `esp_ota_mark_app_valid_cancel_rollback` only after audio + Wi-Fi are
  healthy. An image that never gets there auto-reverts on next reset.
- UI: FIRMWARE UPDATE card on the web WIFI/NET tab; OLED renders a
  full-screen progress modal while `ota::is_active()`.
- Build an uploadable image:
  `espflash save-image --chip esp32s3 --flash-size 16mb target/xtensa-esp32s3-espidf/release/rinsynth-esp32 rinsynth-esp32.bin`
  (first byte must be 0xE9; the /ota handler rejects anything else)
- Next persistence work — session restore (resume-as-left on power-on) and
  named user patches — is planned in `PERSISTENCE_PLAN.md`.

## Firmware boundaries and host verification

- `src/main.rs` is the composition root; `src/startup.rs` owns big-stack model
  initialization/prewarming; `src/audio_task.rs` owns the ESP-IDF audio task.
- `src/lib.rs` exposes HAL-independent firmware policies. `src/audio/` contains
  the boot scheduler/patches, governor, PCM renderer and telemetry. `src/control/`
  owns `SynthCommand`, dispatch, immutable preset metadata, atomics and queues.
- Web, USB and physical UI adapters use `control`, not each other's synth APIs.
  `UiState::step` emits `UiAction`; only the task adapter executes Wi-Fi/preset actions.
- Host tests: `cargo +stable test --lib --target x86_64-unknown-linux-gnu` from
  this repo. ESP-IDF dependencies are target-specific; target build remains
  `cargo build --release`. Shared DSP/model tests run in the sibling audio-tools workspace.
- Queue producers serialize with a mutex; audio exclusively owns each receiver
  and pops without locking. Full queues reject new items and count drops.
  Command overflow no longer advances the consumer index. MIDI NoteOff overflow
  recovery and slider coalescing remain follow-up work.
- This extraction retains DSP-only timing, audio-task logging, unbounded drains,
  observational (not coherent) atomic readouts, and the rate-switch allocation
  exception. Do not mistake structural cleanup for resolving those policies.
- After audio refactors, remeasure hardware render/late counts, internal heap and
  stack high-water mark; host tests and a target build do not prove timing safety.

## Conventions

- No allocations / preset materialization in the audio loop
- Prefer concrete static dispatch in `EmbeddedEngine` (no `dyn`)
- Preset changes update ADSR params in place (never reset active voices)
- Never log Wi-Fi passwords; bound NVS strings
- **Gitflow**: `main` tracks stable/crystallized releases (tagged); active work
  happens on `develop` and `feature/*` branches merged into `develop`.
