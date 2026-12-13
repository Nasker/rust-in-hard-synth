# Physical UI plan — state-driven OLED + contextual controls

Vision (discussed 2026-11-03): a small OLED + rotary encoder + pots + buttons
whose meaning depends on the current screen state. Display layout mirrors
the physical control row, so each on-screen parameter sits next to the pot
that owns it — no printed legend needed. Same "navigation + contextual
pages" model as Nord/Peak/Hydrasynth.

## Screen state machine

```
        boot
         │
         ▼
   ┌───────────┐   riff ends or
   │  SPLASH   │   any nav input
   │ animation │──────────────┐
   └───────────┘              ▼
                     ┌──────────────┐ first detent/click
                     │ PERFORMANCE  │──────────────┐
                     │   HOME       │ dbl=presets  ▼
                     └──────┬───────┘       ┌──────────────┐ click
                            ▲              │ PARAM GROUPS │──────────┐
                            │              │ PERF..ARP    │ rotate   ▼
                            └── 5s idle ───└──────┬───────┘   ┌──────────┐
                                 or double-click    │          │ PARAM    │ rotate
                                                    │          │ PAGE     │ click edit
                                                    │          └─────┬────┘
                                                    └──────── dbl ───┘
                     ┌──────────────┐
                     │ CATEGORIES   │ rotate = category
                     └──────┬───────┘ click = enter
                            ▼
                     ┌──────────────┐
                     │   PRESETS    │ rotate = preset
                     │ in category  │ click = load, stay browsing
                     └──────────────┘
```

- **SPLASH** — 60-frame mirrored wordmark zoom while boot playback begins:
  oversized/cropped type settles to the normal mark, accelerates back toward
  the viewer, then transitions directly to PERFORMANCE HOME. Navigation input
  can skip it.
- **PERFORMANCE HOME** — the default information surface: Wi-Fi/MIDI/voice/
  BPM status at the top, preset number/category/Mono-Poly/ARP and preset name
  in the center, and four category/preset-relevant performance slots directly
  above the physical FX button row. This bottom placement matches the future
  knob row under the screen. Rotation or click reveals the group carousel;
  double-click opens the preset browser.
- **PARAM GROUPS** — temporary carousel. The first detent only reveals it;
  subsequent detents move `PERF → OSC → FILT → ENV → LFO → FX → VOICE →
  ARP → SYS`. Click enters the highlighted group. Double-click or 5 s
  without a detent returns to PERFORMANCE HOME.
- **PARAM PAGE** — rotation moves one parameter across the selected
  section's variable-length pages. Click toggles value edit; double-click
  exits edit/section back to the carousel.
- **SYSTEM (SYS card)** — infrequent device settings, deliberately kept
  out of the parameter sections. `USB ROLE` picks the OTG port's job on
  next boot: `HOST` (keyboards/controllers plug in — the default) or
  `DEVICE` (the synth enumerates as a class-compliant USB-MIDI device on
  a computer). Confirming a different role persists it to NVS `usb/role`
  and reboots; double-click cancels and returns to the carousel.

- **PRESET BROWSER** — entered deliberately by double-click from
  PERFORMANCE HOME. Categories are
  shown first, then presets inside the selected category. Presets load only
  on click and the browser stays open for auditioning. Double-click backs
  out one level; from categories it restores the previous parameter state.
- **No long-press navigation** — long press is reserved for the temporary
  Wi-Fi RF diagnostic. Mono/Poly lives in the VOICE parameter page instead
  of a hidden gesture.

## Architecture — same SRP/interface-first split as `status.rs`

```
┌─ producers ──────────────────────────────────────────────┐
│ PCNT encoder / ADC1 pots / GPIO buttons → UiEvent stream │
└────────────────────┬─────────────────────────────────────┘
                     ▼
┌─ ui_state (PURE — no hardware, host-testable) ───────────┐
│  state machine + focus + page tables.                    │
│  In: UiEvent, SystemStatus(status.rs), engine readouts   │
│  Out: Screen model (what to draw) + ParamChange list     │
└────────┬───────────────────────────────┬─────────────────┘
         ▼                               ▼
┌─ renderer ─────────────┐    ┌─ control sink ─────────────┐
│ Screen → framebuffer    │    │ ParamChange → web::push_cmd │
│ glyphs/text/parameter   │    │ (existing serialized ring — │
│ bars → SSD1306 driver   │    │  same path the browser uses)│
└────────────────────────┘    └─────────────────────────────┘
```

- **ui_state is pure Rust** — unit-testable on the host, no ESP deps.
  This is the interface-first part: `fn step(&mut self, ev: UiEvent) ->
  (Screen, Vec<ParamChange>)`.
- **Param changes reuse `SynthCommand`** — the physical UI is another
  Core 0 producer on `control::push_cmd`, keeping the Core 1 audio consumer
  lock-free and avoiding transport-owned application APIs.
- **Sections/pages are static data** — a `PAGE_TABLE: &[Section]` of
  `{glyph, name, pages: &[[PageSlot; N]]}` where `PageSlot =
  {param: SynthParam, label}` — adding a page is data, not code.
  `SynthParam` already carries identity/ranges via the model crate.
- **Display refresh decoupled from control rate** — UI task ~25-30 fps;
  parameter edits go out immediately, animation is cosmetic.

## Concrete hardware layout (confirmed)

- **4 pots** along the TOP of the screen → every parameter page is exactly
  4 columns, each column aligned under its pot. Label/value live above
  the pot line.
- **4 buttons** along the BOTTOM → **FX kill switches** (decided
  2026-11-06 — contextual nav softkeys were redundant; the encoder
  already navigates). Fixed mapping on every screen:
  `DIST · CHRS · DLY · REV`. Kill = push the stage's mix to 0 with the
  last mix remembered for restore (enable = mix > 0); distortion uses
  its dedicated enable flag. The bottom row of the display shows the
  same four slots — filled = stage active, hollow = killed — so the
  strip doubles as a live FX-state readout before the buttons exist.
- **Rotary encoder with click** on the right side → primary navigation:
  rotate = move focus / adjust value, click = edit/enter/load,
  double-click = preset browser or back, long-press = temporary Wi-Fi
  diagnostic. Rotation is **velocity-scaled for continuous parameters**
  (`InputFrame.param_delta`) while discrete navigation stays 1:1 — fast
  spins sweep quickly, slow turns dial one step at a time, values never
  teleport.
- **Display**: 1.3" SPI monochrome OLED — almost certainly **SH1106**
  (SSD1306 is the 0.96" variant). Driver consequences:
  - **Page-addressing only** (no horizontal mode like SSD1306) — flush
    must iterate 8 pages × 132 cols; a dirty-rect that isn't page-aligned
    still costs a full page row. Framebuffer = 128×64/8 = 1 KB static.
  - **+2 column RAM offset** — its internal RAM is 132 wide; column 0 of
    the visible panel starts at RAM column 2. One offset in the flush
    routine, invisible to everything above it.
  - SPI + DMA on GPIO 9–13 → full-frame 1 KB writes are cheap; ~25-30 fps
    refresh is trivial headroom.

## PERF slots — category defaults now, explicit mappings later

`PERF` is the first parameter page. Its four columns resolve the controls a
player is most likely to want on the current patch. The future four pots and
the first encoder-editable columns share this slot model.

Resolution order:
1. **User override** for a performance slot (future).
2. **Preset metadata** — explicit four-slot mapping (future schema field).
3. **Category defaults** — Bass → CUTOFF/RESO/FENV/DECAY, Lead →
   CUTOFF/RESO/GLIDE/FENV, Pad → ATTACK/CUTOFF/REVMIX/CHOMIX, etc.
4. **Global fallback** — Cutoff / Resonance / Delay Mix / Reverb Mix.

Slot assignment should be editable from both the web UI and the device, and
MIDI CC mapping should bind to the same transport-neutral target identifiers.
Until preset save exists, user assignments are session-level state.

## Arpeggiator — a SECTION page + a note-generator (CPU cost ~zero)

An arp is **not DSP** — it's a block-boundary note scheduler, the same
mechanism the boot riff already uses. No per-sample cost; the CPU budget
is untouched. Design:

- **`Arpeggiator` as a pure portable struct** (rinsynth-dsp or -model —
  same testable-pure philosophy as `ui_state`): tracks held notes,
  emits `NoteEvent`s on a schedule derived from `bpm` + division. The
  audio loop calls `arp.tick(block, bpm) -> events` and feeds them to
  `vm.receive_event` — held-note tracking means NoteOff semantics just
  work, and it functions in poly or mono (mono+arp = classic bass lines).
- **ARP page = 4 params**: ON/OFF · MODE (up/down/up-down/random) ·
  RATE (tempo-synced division: 1/4..1/32 incl. dotted/triplet) ·
  OCTAVES (1-3). Gate-length is a future 5th if wanted — the page model
  handles multi-page trivially.
- Preset fields `arp_on/arp_mode/arp_rate/arp_oct` (serde-defaulted off)
  so arp state travels with patches — a "Dream Seq"-style preset can
  ship arpeggiated out of the box.
- Steal interaction: arp notes are notes — they join the voice pool and
  obey the governor like any other. Poly+arp at 5 voices is the
  honest ceiling, same as hands.

## Decisions to pin down (the interesting ones)

1. **Pot takeover semantics** — absolute pots vs. page-switched params
   mean stale positions. Standard fix is **catch/pickup**: a pot doesn't
   edit until it crosses the current value. Recommend pickup everywhere
   (prevents jumps when entering a page); cheap to implement per-slot.
2. **Button grammar** — RESOLVED (2026-11-06): the 4 bottom buttons are
   FX kill switches `DIST · CHRS · DLY · REV` on every screen, chosen
   over contextual nav softkeys because the encoder already covers
   navigate/confirm/back. `UiState::toggle_fx()` implements the
   kill/restore semantics; `fx_override`/`fx_mix_mem` hold live state,
   and `PresetSummary.fx_on` feeds the OLED row from each preset.
3. **Glyph set** — 16×16 icon tiles: Wi-Fi link, MIDI plug, OSC waveforms,
   filter curve, ENV shape, LFO wave, matrix grid, FX bubbles, voices,
   gear. Small bitmap font (5×7 or 8×8) for text + preset names.
4. **Browser timeout** — optional future policy. If added, timeout should
   return to PARAMS, not load or lose the selected patch. For live use there
   is currently no hidden timeout.
5. **Splash exit** — riff-done OR navigation input. If web isn't up yet,
   PARAMS still provides the local control surface without blocking.
6. **Parameter source of truth** — engine params flow up via existing
   telemetry (or a cheap `web::` snapshot) so the screen shows engine
   truth, not UI-side guesses — matters when browser + pots both edit.

## Hardware budget (per AGENTS.md pin rules)

- Pots: NOT WIRED (2026-11-09) — GPIO2/GPIO1 now host FX buttons; restoring
  pots needs NEW pins plus the ADC path (see input.rs git history).
- Encoder: PCNT on GPIO38/39 + click on GPIO40 — zero CPU
- Buttons ×4: GPIO41,42,2,1 L→R = DIST·CHRS·DLY·REV kills (to GND,
  internal pull-ups — wired & live 2026-11-09; avoids strapping 45/46)
- Display: SH1106 1.3" SPI — GPIO 9 (CLK), GPIO 10 (MOSI), GPIO 11 (RES),
  GPIO 12 (DC), GPIO 13 (CS)
- Status LED: already done (GPIO48)

## Milestones (each independently flashable)

1. **M1 display driver + splash** — framebuffer, font, one animation;
   exits to a stub HOME. Proves the screen + task on hardware.
2. **M2 input layer** — PCNT encoder → UiEvent, ADC1 pots with
   EMA/hysteresis, buttons with debounce. Debug screen echoing events.
3. **M3 ui_state + HOME** — real state machine, status glyphs wired to
   `status.rs` state + `usb_midi` presence, preset name, pot macros.
4. **M4 MENU + SECTION pages** — glyph carousel, page table for every
   section, encoder-adjust + pot pickup semantics.
5. **M5 arpeggiator** — pure `Arpeggiator` note-scheduler (block-boundary,
   tempo-synced), `arp_*` preset fields, ARP section page.
6. **M6 polish** — animations, auto-return, param flash on web-side
   edits, MACRO-ASSIGN editor on HOME.

Non-goals for now: preset save to flash (file system work — performance-slot
assignments and arp settings are session-level until it exists), per-part
screens (multitimbral is still discussion), ADC pot pickup, web-side slot
assignment and MIDI CC mapping.
