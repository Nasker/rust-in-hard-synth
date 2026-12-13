//! OTA firmware update engine — thin adapter over `esp_ota_*`.
//!
//! Modal by design: `ACTIVE` is set for the whole upload, and the Core-1
//! render loop reads it once per block to output silence — flash sector
//! erases stall XIP on both cores, so rendering during an update would only
//! produce crackle. The modal window ends in reboot on success or in an
//! abort that hands the sound back untouched.
//!
//! `OTA_WITH_SEQUENTIAL_WRITES` erases incrementally as bytes arrive, so the
//! XIP stall spreads over the transfer instead of front-loading one big
//! erase. The upload runs inside the httpd task — it can never be a victim
//! of its own stall.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use esp_idf_sys::*;
use log::{error, info};
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Idle = 0,
    Receiving = 1,
    Verifying = 2,
    RebootPending = 3,
    Failed = 4,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Receiving => "receiving",
            Self::Verifying => "verifying",
            Self::RebootPending => "reboot-pending",
            Self::Failed => "failed",
        }
    }
}

const INVALID_HANDLE: esp_ota_handle_t = u32::MAX;
/// First byte of every esp app image — rejects ELF uploads early.
const APP_IMAGE_MAGIC: u8 = 0xE9;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static STATE: AtomicU8 = AtomicU8::new(State::Idle as u8);
static RECEIVED: AtomicUsize = AtomicUsize::new(0);
static EXPECTED: AtomicUsize = AtomicUsize::new(0);
static HANDLE: Mutex<esp_ota_handle_t> = Mutex::new(INVALID_HANDLE);
static TARGET_SUBTYPE: AtomicU8 = AtomicU8::new(0);

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub fn state() -> State {
    match STATE.load(Ordering::Relaxed) {
        1 => State::Receiving,
        2 => State::Verifying,
        3 => State::RebootPending,
        4 => State::Failed,
        _ => State::Idle,
    }
}

pub fn progress() -> (usize, usize) {
    (
        RECEIVED.load(Ordering::Relaxed),
        EXPECTED.load(Ordering::Relaxed),
    )
}

fn subtype_label(sub: u8) -> &'static str {
    match sub {
        0x10 => "ota_0",
        0x11 => "ota_1",
        _ => "?",
    }
}

/// Log the running slot and confirm this image so a bad build auto-reverts
/// on the next reset. Call once audio + Wi-Fi are healthy.
pub fn mark_boot_valid() {
    unsafe {
        let run = esp_ota_get_running_partition();
        if !run.is_null() {
            let label = core::ffi::CStr::from_ptr((*run).label.as_ptr())
                .to_str()
                .unwrap_or("?");
            info!(
                "ota: running {} @0x{:x} ({} bytes)",
                label,
                (*run).address,
                (*run).size
            );
            // First boot after a fresh partition-table flash: blank otadata
            // makes the bootloader fall back to slot scanning, which never
            // establishes a pending-verify state. Seed otadata so rollback
            // semantics work from the first real update on.
            let mut img_state = 0u32;
            let st = esp_ota_get_state_partition(run, &mut img_state);
            if st != ESP_OK || img_state == esp_ota_img_states_t_ESP_OTA_IMG_UNDEFINED {
                match esp!(esp_ota_set_boot_partition(run)) {
                    Ok(_) => info!("ota: otadata seeded -> this slot is the boot slot"),
                    Err(e) => error!("ota: set_boot_partition failed: {:?}", e),
                }
            }
        }
        match esp!(esp_ota_mark_app_valid_cancel_rollback()) {
            Ok(_) => info!("ota: image marked valid — rollback cancelled"),
            Err(e) => info!(
                "ota: mark_valid: {:?} (expected when not pending-verify)",
                e
            ),
        }
    }
}

/// Open the next OTA slot for a streaming write. Sets the audio-mute flag.
pub fn begin(expected: usize) -> Result<(), EspError> {
    let mut h = HANDLE.lock().unwrap();
    *h = INVALID_HANDLE; // previous session ended/aborted — allow retry
    EXPECTED.store(expected, Ordering::Relaxed);
    RECEIVED.store(0, Ordering::Relaxed);
    let part = unsafe { esp_ota_get_next_update_partition(core::ptr::null()) };
    if part.is_null() {
        STATE.store(State::Failed as u8, Ordering::Relaxed);
        return Err(EspError::from(ESP_ERR_NOT_FOUND).unwrap());
    }
    let mut handle: esp_ota_handle_t = INVALID_HANDLE;
    unsafe {
        esp!(esp_ota_begin(
            part,
            OTA_WITH_SEQUENTIAL_WRITES as usize,
            &mut handle
        ))?;
        TARGET_SUBTYPE.store((*part).subtype as u8, Ordering::Relaxed);
        let label = core::ffi::CStr::from_ptr((*part).label.as_ptr())
            .to_str()
            .unwrap_or("?");
        info!(
            "ota: begin -> {} @0x{:x} ({} bytes), expect {}",
            label,
            (*part).address,
            (*part).size,
            expected
        );
    }
    *h = handle;
    STATE.store(State::Receiving as u8, Ordering::Relaxed);
    ACTIVE.store(true, Ordering::Relaxed);
    Ok(())
}

pub fn write(chunk: &[u8]) -> Result<(), EspError> {
    if chunk.is_empty() {
        return Ok(());
    }
    if RECEIVED.load(Ordering::Relaxed) == 0 && chunk[0] != APP_IMAGE_MAGIC {
        fail();
        return Err(EspError::from(ESP_ERR_INVALID_ARG).unwrap());
    }
    let h = *HANDLE.lock().unwrap();
    if h == INVALID_HANDLE {
        return Err(EspError::from(ESP_ERR_INVALID_STATE).unwrap());
    }
    let r = unsafe { esp!(esp_ota_write(h, chunk.as_ptr().cast(), chunk.len())) };
    if r.is_err() {
        fail();
        return r;
    }
    RECEIVED.fetch_add(chunk.len(), Ordering::Relaxed);
    Ok(())
}

/// Validate SHA-256 + image trailer, then select the written slot for boot.
pub fn finish() -> Result<(), EspError> {
    STATE.store(State::Verifying as u8, Ordering::Relaxed);
    let h = {
        let mut lock = HANDLE.lock().unwrap();
        let h = *lock;
        *lock = INVALID_HANDLE;
        h
    };
    if h == INVALID_HANDLE {
        fail();
        return Err(EspError::from(ESP_ERR_INVALID_STATE).unwrap());
    }
    unsafe {
        if let Err(e) = esp!(esp_ota_end(h)) {
            error!("ota: image rejected ({:?})", e);
            fail();
            return Err(e);
        }
        let part = esp_partition_find_first(
            esp_partition_type_t_ESP_PARTITION_TYPE_APP,
            TARGET_SUBTYPE.load(Ordering::Relaxed) as esp_partition_subtype_t,
            core::ptr::null(),
        );
        if part.is_null() {
            fail();
            return Err(EspError::from(ESP_ERR_NOT_FOUND).unwrap());
        }
        if let Err(e) = esp!(esp_ota_set_boot_partition(part)) {
            fail();
            return Err(e);
        }
    }
    STATE.store(State::RebootPending as u8, Ordering::Relaxed);
    info!(
        "ota: {} bytes verified -> boots {} on next reset",
        RECEIVED.load(Ordering::Relaxed),
        subtype_label(TARGET_SUBTYPE.load(Ordering::Relaxed))
    );
    Ok(())
}

/// Any write-side failure: release the handle, unmute, mark Failed. A retry
/// just calls `begin` again — it resets byte counters and re-opens the slot.
fn fail() {
    let mut h = HANDLE.lock().unwrap();
    if *h != INVALID_HANDLE {
        unsafe {
            let _ = esp_ota_abort(*h);
        }
        *h = INVALID_HANDLE;
    }
    ACTIVE.store(false, Ordering::Relaxed);
    STATE.store(State::Failed as u8, Ordering::Relaxed);
}

/// Deferred reboot — same pattern as `usb_role_store::request`: give the
/// HTTP response time to flush before `esp_restart`.
pub fn reboot_later(delay_ms: u32) {
    let _ = std::thread::Builder::new()
        .name("ota-reboot".into())
        .stack_size(2048)
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms as u64));
            unsafe { esp_restart() }
        });
}

pub fn status_json() -> String {
    let (rx, total) = progress();
    let running = unsafe {
        let run = esp_ota_get_running_partition();
        if run.is_null() {
            "?"
        } else {
            core::ffi::CStr::from_ptr((*run).label.as_ptr())
                .to_str()
                .unwrap_or("?")
        }
    };
    format!(
        "{{\"state\":\"{}\",\"received\":{},\"total\":{},\"target\":\"{}\",\"running\":\"{}\"}}",
        state().label(),
        rx,
        total,
        subtype_label(TARGET_SUBTYPE.load(Ordering::Relaxed)),
        running
    )
}
