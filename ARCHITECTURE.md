# Architecture — rinsynth-esp32

ESP32-S3 standalone synthesizer. Rust app layer over ESP-IDF v5.5.1
(`esp-idf-sys`/`hal`/`svc`, esp 1.97). Audio synthesized on-device → PCM5102
over I2S. Measured 2026-12 from the release build.

## Layering

```text
┌─────────────────────────────────────────────────────────────────┐
│  src/main.rs — composition root: init, wiring, task bring-up      │
├─────────────────────────────────────────────────────────────────┤
│  Binary adapters (hardware, thin — no logic worth testing)        │
│   audio_task.rs  display.rs  input.rs  status.rs  web.rs          │
│   usb_midi.rs  usb_device_midi.rs  usb_role_store.rs  ui.rs       │
├─────────────────────────────────────────────────────────────────┤
│  Library, host-testable (cargo test on the PC, no ESP-IDF)        │
│   control/{command,queue,dispatch,state,presets}.rs               │
│   audio/{render,patches,governor,telemetry,boot_demo}.rs          │
│   ui_navigation.rs  ui_parameters.rs  midi_input.rs  usb_role.rs  │
├─────────────────────────────────────────────────────────────────┤
│  Shared crates (audio-tools workspace)                            │
│   rinsynth-model  (params, presets, events — serde, no DSP)       │
│   rinsynth-dsp    (EmbeddedEngine: voices, FX, mod matrix)        │
├─────────────────────────────────────────────────────────────────┤
│  ESP-IDF v5.5.1 + esp-idf-sys/hal/svc · C shim components/        │
└─────────────────────────────────────────────────────────────────┘
```

Contract: **adapters are thin, policies are pure**. `ui.rs` never decides
what a click means — `ui_navigation.rs` does; `usb_midi.rs`/
`usb_device_midi.rs` never interpret a packet — `midi_input.rs` does.
Everything but the HW layer runs under host `cargo test`.

## Module map (~6.6k LOC firmware, ~21k LOC shared)

| File | Role | Key types |
|---|---|---|
| `src/control/mod.rs` | Two static SPSC rings, producer mutex | `Queue<T,N>` |
| `src/control/queue.rs` | Bounded MPSC ring; full → drop newest | `Queue`, `Consumer` |
| `src/control/dispatch.rs` | `SynthCommand`/`SynthEvent` → actions | pure dispatch |
| `src/control/state.rs` | Atomic control state (pcap, srate…) | `ControlState` |
| `src/control/presets.rs` | Preset catalog + categories | `PresetCatalog` |
| `src/midi_input.rs` | USB-MIDI 4-byte packet decoder + clock | `ClockTracker`, `dispatch()` |
| `src/usb_role.rs` | `UsbRole{Host,Device}` pure type | parse/label |
| `src/audio/governor.rs` | Rate-based voice shedding | `Governor` |
| `src/audio/patches.rs` | BootStress diagnostic patch | — |
| `src/audio/boot_demo.rs` | 660-block boot riff scheduler | — |
| `src/ui_navigation.rs` | Home→Groups→Section→Preset state machine | `ParamLevel`, `UiNav` |
| `src/ui_parameters.rs` | Flattened section/param tables | section ordering |
| `src/ui.rs` | OLED state machine + renderer + actions | `UiState`, `SystemSnapshot` |
| `src/web.rs` | Wi-Fi + httpd + WS + cmd keys + NVS creds | — |
| `src/usb_midi.rs` | USB host: usb-lib + usb-client tasks | → `midi_input` |
| `src/usb_device_midi.rs` | TinyUSB device adapter | → `midi_input` |
| `src/usb_role_store.rs` | NVS `usb`/`role` + deferred reboot | — |
| `src/display.rs` | SH1106 SPI, 1 KB framebuffer, 5×7 font | `Canvas` |
| `src/input.rs` | PCNT encoder, FX buttons, pots stub | `UiInput` |
| `src/status.rs` | `Status`/events → WS2812 color | atomic snapshot |
| `src/audio_task.rs` | Core-1 render loop trampoline | catch_unwind → restart |
| `components/rin_usb_device/` | C-only TinyUSB descriptors | — |

Universal types: `SynthCommand` (web/encoder semantics), `SynthEvent`
(MIDI semantics) — separate queues because a slider tweak and a NoteOn are
different intents. `Preset` from `rinsynth-model` is the patch format.

## FreeRTOS task inventory

| Task | Core | Prio | Stack | Lifetime | Purpose |
|---|---|---|---|---|---|
| `main` | 0 | 1 | 16 KB | idle after boot | boot sequencing |
| `rinsynth-audio` | **1** | **10** | 24 KB internal | forever | 256-frame render → I2S, 5.8 ms deadline |
| `httpd` | 0 | 6 | 8 KB | forever | HTTP + WebSocket, 12 sockets |
| `oled-ui` | 0 | ~def | 8 KB | forever | ~25 FPS UI loop |
| `usb_lib` + `usb_client` | 0 | 10 | 8 KB ×2 | host role only | USB-MIDI host |
| TinyUSB task | 0 | 5 | 4 KB | device role only | `tud_task` pump |
| `captive_dns` | 0 | ~def | 4 KB | AP only | DNS :53 captive portal |
| `ws_ping` | 0 | ~def | 3 KB | forever | WS PING watchdog, 10 s |
| `wifi-toggle` | 0 | — | 3 KB | transient | non-blocking wifi stop/start |
| `usb-role` reboot | 0 | — | 2 KB | ~600 ms | NVS save → `esp_restart` |
| startup ×2 | 0 | — | 64 KB ×2 | boot only | bank parse + prewarm, then freed |
| `led-status` | 0 | low | 4 KB | forever | WS2812 ~20 Hz |
| IDF: wifi/sys_evt/tcpip/mdns/IDLE/TMR/ipc | 0/1 | — | IDF | forever | framework |

Core 1 is sacred: audio only, `IDLE_TASK_CPU1` WDT check disabled by
design. Everything else is Core 0 below priority 10.

## Data flow

```text
USB host task ─┐
TinyUSB task  ─┤ decode (midi_input)   ┌─ COMMANDS ring (256)
Web /cmd & WS ─┼────────────────────► ├─ EVENTS ring   (128)  ─► Core-1 loop
OLED actions ──┤  push_cmd/midi_event └─ ControlState atomics    pops → dsp
FX buttons  ───┘                                                       │
I2S status, governor, clock BPM ◄── atomics + telemetry ◄────────────┘
                            ↓ OLED snapshot / WS status / LED
```

No locks on the Core-1 path: producers mutex-serialize among themselves,
consumer pop is lock-free, everything else is atomics or `OnceLock`.

## Memory — measured

### Flash (16 MB)

```text
nvs        0x6000   — usb role + wifi creds
phy_init   0x1000
otadata    0x2000   — OTA boot slot selector + rollback state
ota_0      3.5 MB   — app slot A
ota_1      3.5 MB   — app slot B (OTA writes here, then swaps)
storage    ~8.9 MB  — SPIFFS, unused (PERSISTENCE_PLAN P2 target)
```

OTA: `POST /ota` streams a `.bin` into the non-running slot
(`src/ota.rs`); `OTA_ACTIVE` mutes the Core-1 render during the transfer
(XIP erase stalls both cores — rendering would only crackle). New images
boot pending-verify and self-mark valid after audio+Wi-Fi are healthy
(`ota::mark_boot_valid`); `BOOTLOADER_APP_ROLLBACK_ENABLE` auto-reverts a
bad build. `espflash.toml` pins `partitions.csv` — a bare `espflash flash`
would otherwise regenerate a single-factory table and destroy the layout.

ELF section breakdown (`size -A`):

```text
.flash.text      1,555,552 B   IDF + Wi-Fi + Rust app + TinyUSB
.flash.rodata      388,016 B   + 11.9 KB noload
  ├─ index.html          ~45 KB   embedded web UI
  ├─ factory_bank        ~85 KB   85 presets compiled as structs
  ├─ logo_splash.dat      60 KB   30×2 KB baked 1bpp frames
  └─ strings/tables
.iram0.text         116 KB     code copied to internal RAM at boot
```

### RAM (512 KB internal SRAM / 8 MB PSRAM)

```text
Internal SRAM — the scarce resource
├─ .iram0.text         ~117 KB  DSP hot path + Wi-Fi IRAM code
├─ .dram0.data+.bss     ~60 KB  statics (rings, control state, IDF)
├─ DMA reserve          ~32 KB  SPIRAM_MALLOC_RESERVE_INTERNAL
├─ task stacks         ~40-50K  audio 24 KB incl. ~11 KB engine struct
│                               (LeanVoice[8] deliberately ON the stack —
│                               keeps voices off the octal bus)
├─ IDF/driver internals ~50 KB
└─ free (measured)      ~80-95 KB idle

PSRAM (octal 80 MHz, malloc fallback >1 KB)
├─ engine alloc         ~585 KB  reverb/delay buffers + preset Vec
├─ Wi-Fi/lwIP           variable TRY_ALLOCATE_WIFI_LWIP → PSRAM first
└─ free                ~7.4 MB
```

Deliberate asymmetry: **voices/filters internal, long delay lines PSRAM** —
per-sample access can't cross the octal bus, streamed buffers can.
Flash writes never happen on the audio path (XIP stall freezes both cores).

## Invariants worth knowing

- **One USB role per boot** — host tasks OR TinyUSB task, never both.
- **`devboard` feature flag** — same image, dev-board pin map. GPIO33–37
  are octal-PSRAM pins, never assignable.
- **`.iram0.text` ~117 KB** — DSP stays fast only while it fits; watch it.
- **Transient 64 KB boot threads** — largest heap spikes, die before Wi-Fi.
- **Internal RAM headroom ~80-95 KB** — keep it that way; the October
  exhaustion incident (`AGENTS.md`) was what this headroom fixed.
