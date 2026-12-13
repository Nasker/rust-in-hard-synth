//! Persisted USB OTG role (NVS namespace `usb`, key `role`) and the role
//! this boot is running. The role applies only at boot, so changing it
//! saves the new value and restarts the chip.

use core::sync::atomic::{AtomicU8, Ordering};
use esp_idf_sys::*;
use log::{info, warn};
use rinsynth_esp32::usb_role::UsbRole;

static ACTIVE: AtomicU8 = AtomicU8::new(0);

/// Role the OTG port was started with on this boot.
pub fn active() -> UsbRole {
    UsbRole::from_u8(ACTIVE.load(Ordering::Relaxed))
}

/// Read the persisted role (default `Host`) and mark it active for this boot.
/// Requires NVS flash to be initialized (done by the Wi-Fi bring-up).
pub fn load_for_boot() -> UsbRole {
    let mut v = UsbRole::Host.to_u8();
    unsafe {
        let mut h: nvs_handle_t = 0;
        if nvs_open(c"usb".as_ptr(), nvs_open_mode_t_NVS_READONLY, &mut h) == ESP_OK {
            let _ = nvs_get_u8(h, c"role".as_ptr(), &mut v);
            nvs_close(h);
        }
    }
    let role = UsbRole::from_u8(v);
    ACTIVE.store(role.to_u8(), Ordering::Relaxed);
    info!("usb-role: {} (persisted)", role.label());
    role
}

fn save(role: UsbRole) -> bool {
    unsafe {
        let mut h: nvs_handle_t = 0;
        if nvs_open(c"usb".as_ptr(), nvs_open_mode_t_NVS_READWRITE, &mut h) != ESP_OK {
            return false;
        }
        let ok = nvs_set_u8(h, c"role".as_ptr(), role.to_u8()) == ESP_OK && nvs_commit(h) == ESP_OK;
        nvs_close(h);
        ok
    }
}

/// Persist `role` and reboot into it. A no-op when it is already active.
/// The restart runs on a helper thread after a short delay so the caller
/// (HTTP response, OLED confirmation frame) can complete first.
pub fn request(role: UsbRole) {
    if role == active() {
        return;
    }
    if !save(role) {
        warn!("usb-role: failed to persist {}", role.label());
        return;
    }
    info!("usb-role: switching to {} — rebooting", role.label());
    let _ = std::thread::Builder::new()
        .stack_size(2048)
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(600));
            unsafe { esp_restart() };
        });
}
