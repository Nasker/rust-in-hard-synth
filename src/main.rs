//! ESP32-S3 synth composition root: acquire hardware and start task adapters.
//!
//! Prepare immutable metadata and start Core 1 audio before Wi-Fi fragments
//! internal SRAM. USB host installation stays on Core 0 to keep its ISR off
//! the audio core. DSP and control policies live in the host-testable library.

use esp_idf_hal::i2s::config::{
    Config, DataBitWidth, SlotMode, StdClkConfig, StdConfig, StdGpioConfig, StdSlotConfig,
};
use esp_idf_hal::i2s::I2sDriver;
use esp_idf_hal::peripherals::Peripherals;
use log::info;
use rinsynth_esp32::{audio::SAMPLE_RATE, control, usb_role::UsbRole};

mod audio_task;
mod display;
mod input;
mod ota;
#[path = "generated/logo_splash.rs"]
mod logo_splash;
mod startup;
mod status;
mod ui;
mod usb_device_midi;
mod usb_midi;
mod usb_role_store;
mod web;

fn main() -> anyhow::Result<()> {
    esp_idf_sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    info!(
        "rinsynth-esp32 {} — dsp engine render",
        env!("CARGO_PKG_VERSION")
    );
    let bank = startup::load_bank()?;
    let p = Peripherals::take()?;

    // Onboard WS2812 RGB (GPIO48, free per the pin budget) — blue blink
    // until the web server is up, then dim green.
    status::init(p.pins.gpio48);

    // Pinout selection. Breadboard (default) keeps the prototype wiring.
    // The `devboard` feature (cargo build --features devboard) matches the
    // pcb-rust-in-synth board: all signals moved onto header-safe GPIOs —
    // nothing on GPIO26-32 (flash/PSRAM), GPIO33-37 (octal PSRAM), or
    // USB/UART; GPIO0/45 stay usable since outputs can't strap, and
    // GPIO46 is left unassigned (input-only, strapping pin).
    //
    // devboard: OLED SCK=41 SDA=40 RES=42 DC=2 CS=1 | FX btns L→R
    // 8/18/17/16 | enc CLK=15 DT=47 SW=9 | I2S BCK=21 DIN=0 MCLK=39
    // WS=45 ADC_DOUT=38 | pots 4/5/6/7 | MIDI RX=14 | SD 10/11/12/13.
    #[cfg(feature = "devboard")]
    ui::init(
        p.spi2,
        p.pins.gpio41, // OLED SCK
        p.pins.gpio40, // OLED SDA/MOSI
        p.pins.gpio42, // OLED RES
        p.pins.gpio2,  // OLED DC
        p.pins.gpio1,  // OLED CS
        p.pins.gpio8,  // FX btn 1
        p.pins.gpio18, // FX btn 2
        p.pins.gpio17, // FX btn 3
        p.pins.gpio16, // FX btn 4
        p.pins.gpio15, // encoder CLK
        p.pins.gpio47, // encoder DT
        p.pins.gpio9,  // encoder SW
    );
    #[cfg(not(feature = "devboard"))]
    ui::init(
        p.spi2,
        p.pins.gpio9,
        p.pins.gpio10,
        p.pins.gpio11,
        p.pins.gpio12,
        p.pins.gpio13,
        p.pins.gpio41,
        p.pins.gpio42,
        p.pins.gpio2,
        p.pins.gpio1,
        p.pins.gpio38,
        p.pins.gpio39,
        p.pins.gpio40,
    );
    let std_cfg = StdConfig::new(
        Config::default(),
        StdClkConfig::from_sample_rate_hz(SAMPLE_RATE),
        StdSlotConfig::philips_slot_default(DataBitWidth::Bits16, SlotMode::Stereo),
        StdGpioConfig::default(),
    );
    let modem = p.modem;
    #[cfg(feature = "devboard")]
    let tx = I2sDriver::new_std_tx(
        p.i2s0,
        &std_cfg,
        p.pins.gpio21,       // BCK
        p.pins.gpio0,        // DOUT -> PCM5102 DIN
        Some(p.pins.gpio39), // MCLK
        p.pins.gpio45,       // LRCK/WS
    )?;
    #[cfg(not(feature = "devboard"))]
    let tx = I2sDriver::new_std_tx(
        p.i2s0,
        &std_cfg,
        p.pins.gpio6,       // BCK
        p.pins.gpio5,       // DOUT -> PCM5102 DIN
        Some(p.pins.gpio7), // MCLK
        p.pins.gpio4,       // LRCK/WS
    )?;

    // Prepare immutable metadata and start audio before Wi-Fi fragments
    // internal SRAM. Retain the 24 KB audio stack; remeasure its high-water
    // mark on hardware after changes to the runtime or buffer layout.
    control::presets::init(&bank);
    web::init_presets_json(&bank);
    startup::prewarm_dsp()?;
    audio_task::start(tx, bank);

    if let Err(e) = web::start(modem) {
        log::error!("web: failed to start SoftAP/HTTP server: {:?}", e);
        status::set(status::Status::Error);
    } else {
        status::set(status::Status::Ready);
    }

    // The single OTG controller runs one role per boot, persisted in NVS:
    // `Host` attaches keyboards/controllers, `Device` presents a class-
    // compliant MIDI device to a computer. Both paths keep their ISR/task
    // activity on Core 0 so USB never preempts the Core 1 render loop.
    match usb_role_store::load_for_boot() {
        UsbRole::Host => usb_midi::start(),
        UsbRole::Device => usb_device_midi::start(),
    }

    // OTA health gate: audio task running + Wi-Fi/HTTP up = this image is
    // good. Skipping this leaves the slot "pending verify" so the next
    // reset rolls back to the previous image.
    ota::mark_boot_valid();

    // Main task idles from here on — keep it out of the audio path.
    loop {
        esp_idf_hal::delay::FreeRtos::delay_ms(60_000);
    }
}
