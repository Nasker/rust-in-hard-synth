# OTA firmware updates — feasibility & plan

Upload a new `rinsynth-esp32.bin` from the web UI over Wi-Fi; the device
verifies it, marks it bootable, reboots into it, and self-reverts if the new
image fails to reach a healthy state. No computer, no cable.

## Feasibility — verdict: fits with room to spare

### Flash

16 MB total. Current layout wastes nothing and keeps nothing spare:

```text
nvs 0x6000 · phy 0x1000 · factory 4M · storage 8M (SPIFFS, empty)
```

Proposed OTA layout (two app slots + otadata — the IDF standard):

```text
nvs        0x6000    (24 KB)
phy_init   0x1000    (4 KB)
otadata    0x2000    (8 KB)   — boot slot selector + rollback state
ota_0      3.5 MB             — current app
ota_1      3.5 MB             — incoming update
storage    ~8.9 MB            — SPIFFS keeps its full PERSISTENCE_PLAN budget
```

App image is 2.1 MB → **3.5 MB slots leave ~67% growth headroom** before
the table ever needs touching again. (2×4 MB also fits but starves SPIFFS
below its 8 MB plan target — 3.5 MB is the right split.)

### RAM

OTA needs **no dedicated heap** beyond a 4 KB staging buffer:

- `esp_ota_begin` → repeated `esp_ota_write(chunk)` → `esp_ota_end` streams
  directly to flash; the handler reuses an on-stack/`static` buffer.
- `SHA-256` verification runs inside `esp_ota_end` — no full-image buffer.
- Internal RAM stays ~80-95 KB free; nothing allocates on Core 1's path.

### The one real constraint: XIP stalls during erase

Flash erase/program stalls instruction fetch on **both** cores
(~30-100 ms per erased sector, repeated throughout the upload). Rendering
audio during an update guarantees crackles, and the governor would shed
voices for no reason. So OTA is a modal state:

```text
OTA_START → audio_task sees atomic flag → writes I2S silence, stops
            consuming render (voices stay alive in memory, just muted)
OTA_DONE  → esp_ota_end OK → set boot partition → esp_restart
OTA_FAIL  → esp_ota_abort → clear flag → audio resumes, nothing lost
```

Wi-Fi/lwIP tolerate the stalls (TCP retransmits); the httpd upload task
is doing the writing so it's never a victim of its own stall.

### Rollback — free safety from the bootloader

`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y` makes a new image boot as
**pending verify**. The app must call
`esp_ota_mark_app_valid_cancel_rollback()` once healthy; if it crashes or
never marks itself (WDT, panic, dead air), the next reset boots the
previous slot automatically. Health definition, reusing what we already
have: audio task created + Wi-Fi up + reached `Init+` ≈ 8 s in.

## Implementation plan

### Phase 1 — partition table + bootloader (one-time UART flash)

- `partitions.csv`: replace `factory` with `otadata` + `ota_0`/`ota_1`
  (3.5 MB each), keep `storage` at remaining ~8.9 MB.
- `sdkconfig.defaults`: `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y`.
- First OTA-capable build goes on via `espflash --partition-table` on the
  bench — chicken-and-egg: OTA can never change the partition table itself.
- `main.rs`: after audio task + Wi-Fi healthy → mark app valid
  (`esp_ota_mark_app_valid_cancel_rollback`). Log `esp_ota_get_running_partition`.

### Phase 2 — OTA engine (`src/ota.rs`, thin adapter)

- `ota::begin()` → `esp_ota_begin(next_slot, OTA_SIZE_UNKNOWN)`;
  `ota::write(&[u8])`; `ota::finish()` → `esp_ota_end` + validate +
  `esp_ota_set_boot_partition`; `ota::abort()`.
- `static OTA_ACTIVE: AtomicBool` checked once per audio block in
  `audio_task` → silence path (zero alloc, zero DSP cost when set).
- Progress: `OTA_BYTES: AtomicUsize` (+ optional `OTA_TOTAL`) for UI.
- Host-testable seam kept: state machine (Idle → Receiving →
  Verifying → RebootPending / Failed) as a pure enum in the lib.

### Phase 3 — web transport + UI

- `POST /ota` — `application/octet-stream` body, `httpd_req_recv` into a
  4 KB buffer loop → `ota::write`. Reject while another OTA is in flight;
  on drop/error → `ota::abort` + clear mute.
- `GET /ota/status` → JSON `{state, received, total, slot}` polled by the
  UI during upload (WS is fine to keep for everything else; polling is
  simpler under flash stalls).
- Web UI: SYSTEM tab card — file picker for `.bin`, size warning if
  >3.5 MB, progress bar, "Reboot now" confirm → `POST /ota/reboot`
  (deferred `esp_restart`, same pattern as `usb_role_store::request`).
- OLED: during `OTA_ACTIVE` the SYSTEM screen shows a progress bar —
  cheap reassurance while the synth is silent.

### Phase 4 — image pipeline + docs

- `.bin` production: `espflash save-image` (or `esptool.py elf2image`)
  from the release ELF → `rinsynth-esp32.bin`; sanity check first byte
  `0xE9` magic. Wrap as a documented command (or `xtask`/script) so the
  artifact is reproducible.
- `AGENTS.md` section: layout, health-check semantics, "first flash of
  this table needs UART" caveat.

### Explicit non-goals (v1)

- No HTTPS/URL pull (`esp_https_ota`) — upload only; no cert baggage.
- No signed images — plain `esp_ota` SHA validation. Secure boot/v2 is a
  different project decision.
- No delta updates — full-image only (2-3 MB ≈ 20-60 s on this Wi-Fi).
- No dual-bank SPIFFS — storage stays single; OTA never touches it.

## Risks & mitigations

| Risk | Mitigation |
|---|---|
| Erase stalls underrun I2S | modal silence flag (mandatory) |
| Bricked via bad image | bootloader rollback + self-verify at Init+ |
| Corrupted upload | `esp_ota_end` SHA check + size guard |
| Upload drop mid-write | `esp_ota_abort`, resume = start over |
| User uploads ELF, not .bin | magic-byte check on first chunk → 415 error |
| Two slots diverge (which is current?) | log + `/wifi` reports running slot |

## Sequencing with other work

- Independent of `PERSISTENCE_PLAN` P1 (NVS session restore) — can ship
  first or in parallel. Its 8 MB SPIFFS budget is preserved by this layout.
- Composes with `usb_role`: reboot-after-apply is already the UX pattern.
- Feature branch from `develop`; single UART flash of the new table is the
  only hardware-dependent step.
