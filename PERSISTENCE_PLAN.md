# Persistence plan — session restore + user patches

Goal (agreed 2026-11-28): the synth powers back on **exactly as it was left**
— same patch, tweaks, mode, tempo — and the player can **save their own
patches** as named presets, from the device and the web UI.

Already persisted today: Wi-Fi credentials (`nvs/wifi`), USB OTG role
(`nvs/usb`/`role`, applied at boot), demo-cancel state implicitly.

## Two layers

```text
LIVE STATE   last-used patch snapshot, auto-saved, restored at boot
             (survives power cycles; not user-visible as a preset)

USER BANK    named patches the player explicitly saves
             (visible in the preset browser as a USER category,
              managed from the web UI)
```

## Constraints (drive every design choice)

- **Flash writes stall the whole chip** — erase/program blocks XIP on both
  cores for tens of ms. An 80 ms stall mid-performance is an audio dropout.
  → writes must be rare, deferred, and coalesced. Never on a slider tick.
  Optionally only save while the patch is settled; document that a save can
  produce a brief glitch until proven acceptable on hardware.
- **NVS partition is 24 KB** — one ~4.5 KB JSON patch fits comfortably, a
  named collection does not. Session blob → NVS; user patches → a real
  filesystem partition.
- **Schema must not brick the bank** — Preset serde already defaults missing
  fields; keep a `schema_version` in every stored record so future fields
  migrate instead of failing the load.
- **Same split as always** — capture/apply policy in the host-testable
  `control`/`startup` layer; NVS/SPIFFS access only in binary-side adapters.

## Live state — the power-on resume

**Source of truth:** a `live_patch: Preset` mirror in `control`, updated by
the same `handle_query_one`/`push_cmd` dispatch that already services the
web UI and OLED. Every `SynthCommand::Param`/FX/arp/mono/voice command maps
onto a `Preset` field, so the mirror stays coherent regardless of which
adapter issued the change. Commands that aren't patch state (NoteOn, pitch
bend, mod wheel) don't touch it. Preset load *replaces* the mirror with the
loaded patch.

**Save policy:**

1. Any patch-mutating command marks the mirror dirty with a timestamp.
2. A low-priority Core 0 helper commits the mirror to NVS
   (`state`/`patch` = Preset JSON + version) once it has been dirty-but-
   untouched for ~3 s of quiescence, and throttled to ≥ 1 write / 10 s.
3. Optional explicit flush on preset-load completion and clean shutdown
   paths (there is no shutdown hook — skip).

**Boot policy:** `startup` mounts nothing — `control` already owns the
boot preset. If a valid `state/patch` blob exists, `apply_preset` it after
the demo path *in place of* `Init+` (the demo still runs unless canceled,
then lands on the restored patch instead of `Init+`). Restored patch shows
preset header `[LAST]` / a marker rather than a numbered factory slot if
it no longer matches the referenced factory preset; keep `preset_idx`
persisted alongside so the browser still highlights what was loaded.

## User patches — the named bank

**Storage:** new `patches` flash partition (512 KB SPIFFS —
`esp_vfs_spiffs`) in `partitions.csv`; 16 MB flash has huge headroom
(app ≈ 2.1 MB). One file per patch: `/patches/u_NNN.json` — the identical
`Preset` schema as the factory bank, so load/save share the model serde.
SPIFFS provides wear leveling; microSD on the devboard PCB is the eventual
"shared with desktop" upgrade — same files, different adapter.

**Catalog:** `load_bank` appends mounted `/patches/u_*.json` after the 85
factory presets; a preset is "user" when `category == "USER"` or its
index ≥ `factory_count`. The existing category catalog and preset browser
get a `USER` category for free. Index space stays `u8`-sized (255 slots
total; cap user patches at ~100).

**Save flow:**

- **Web (primary, has a keyboard):** PRESETS tab gets `SAVE CURRENT AS…`
  with a name field → `GET /save_patch?name=…` → writes the live mirror
  JSON + `"USER"` category → appends to the catalog → the patch appears
  immediately and loads normally.
- **OLED (minimal):** SYS screen gains `SAVE PATCH` → saves the live
  mirror as `USER <NN>` (auto-numbered, rename later from web). Naming on
  the encoder is a deliberate non-feature until someone wants it.

**Management (web):** list, rename (`?i=&name=`), delete, overwrite-in-
place. Download/upload JSON for sharing with the desktop RustInSynth bank
later — same schema, so it's plumbing, not design.

## Phases (each independently shippable)

1. **P1 — live mirror + NVS session restore.** `live_patch` in control,
   dirty/debounce writer, boot restore, `[LAST]` header. Deliverable:
   power cycle → synth sounds exactly like it was left.
2. **P2 — `patches` partition + save/load.** SPIFFS mount at boot, user
   files appended to the bank, `SAVE PATCH` from SYS + web, `USER`
   category in the OLED browser and web preset list.
3. **P3 — web management.** rename/delete/overwrite + JSON download.
4. **P4 — extras.** OLED char-picker naming, upload, microSD storage
   backend on the devboard, performance-slot map persistence (four future
   pots' assignments travel with the patch or as a global map — decide
   when the slot model lands).

## Open decisions for when we build it

- Restore-live-state vs restore-preset-plus-tweaks display: `[LAST]` shows
  the tweaked state honestly; the original preset index stays recorded for
  the browser marker.
- Whether the boot demo still plays when a restored patch exists — likely
  yes, it cancels on the first touch as today.
- Performance-slot bindings: per-patch (`Preset` field) vs a global map
  applied over any patch — decide with the ControlTarget work, not now.
