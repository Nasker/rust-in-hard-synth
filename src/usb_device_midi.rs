//! Class-compliant USB-MIDI device — the computer sees "RustInSynth".
//! Active only when the persisted USB role is `Device`.
//!
//! The C shim (`components/rin_usb_device`) owns TinyUSB descriptors and
//! installation. Its TinyUSB task (Core 0) invokes [`on_rx`] when OUT
//! packets arrive; they go through the shared `midi_input` decoder into the
//! same lock-free queue as USB-host MIDI, so the audio core is untouched.

use esp_idf_sys::{esp_err_t, esp_timer_get_time, ESP_OK};
use log::info;
use rinsynth_esp32::midi_input::{decode_usb_packet, dispatch, ClockTracker};

extern "C" {
    fn rin_usbd_midi_start(rx_cb: Option<extern "C" fn()>) -> esp_err_t;
    fn rin_usbd_midi_mounted() -> bool;
    fn rin_usbd_midi_read(packet: *mut u8) -> bool;
}

// Only touched from the TinyUSB task (single consumer by construction).
static mut CLOCK: ClockTracker = ClockTracker::new();

/// True while a computer has configured the MIDI interface.
pub fn mounted() -> bool {
    unsafe { rin_usbd_midi_mounted() }
}

extern "C" fn on_rx() {
    let mut pkt = [0u8; 4];
    unsafe {
        let clock = &mut *(&raw mut CLOCK);
        let now = esp_timer_get_time();
        while rin_usbd_midi_read(pkt.as_mut_ptr()) {
            if let Some(msg) = decode_usb_packet(pkt) {
                dispatch(msg, clock, now);
            }
        }
    }
}

/// Install TinyUSB on the OTG port. Its service task is pinned to Core 0
/// by `CONFIG_TINYUSB_TASK_AFFINITY_CPU0` in sdkconfig.defaults.
pub fn start() {
    let err = unsafe { rin_usbd_midi_start(Some(on_rx)) };
    if err != ESP_OK {
        log::error!("usb-dev: TinyUSB install failed: {}", err);
        return;
    }
    info!("usb-dev: class-compliant USB-MIDI device ready, waiting for host...");
}
