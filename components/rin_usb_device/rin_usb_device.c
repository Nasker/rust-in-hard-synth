/*
 * Class-compliant USB-MIDI device shim for rinsynth-esp32.
 *
 * TinyUSB descriptors are built from C macros, so they live here; the Rust
 * adapter (`src/usb_device_midi.rs`) owns lifecycle and MIDI decoding.
 * Incoming packets are handed to a Rust callback from the TinyUSB task
 * (pinned to Core 0 via CONFIG_TINYUSB_TASK_AFFINITY_CPU0) — nothing here
 * touches the audio core.
 */

#include <stdio.h>
#include "esp_log.h"
#include "esp_mac.h"
#include "tinyusb.h"
#include "rin_usb_device.h"

static const char *TAG = "usb-dev";

enum { ITF_NUM_MIDI = 0, ITF_NUM_MIDI_STREAMING, ITF_COUNT };
enum { EP_EMPTY = 0, EPNUM_MIDI };

#define RIN_CFG_TOTAL_LEN (TUD_CONFIG_DESC_LEN + TUD_MIDI_DESC_LEN)

static const uint8_t s_midi_cfg_desc[] = {
    // Config number, interface count, string index, total length, attribute, power (mA)
    TUD_CONFIG_DESCRIPTOR(1, ITF_COUNT, 0, RIN_CFG_TOTAL_LEN, 0, 100),
    // Interface number, string index, EP OUT & EP IN address, EP size
    TUD_MIDI_DESCRIPTOR(ITF_NUM_MIDI, 4, EPNUM_MIDI, (0x80 | EPNUM_MIDI), 64),
};

static char s_serial[13];

static const char *s_str_desc[5] = {
    (const char[]){0x09, 0x04}, // 0: English (0x0409)
    "RustInSynth",              // 1: Manufacturer
    "RustInSynth",              // 2: Product
    s_serial,                   // 3: Serial (chip MAC)
    "RustInSynth MIDI",         // 4: MIDI interface
};

static rin_usbd_midi_rx_cb_t s_rx_cb;

// TinyUSB weak callback: OUT endpoint data is available (TinyUSB task).
void tud_midi_rx_cb(uint8_t itf)
{
    (void)itf;
    if (s_rx_cb) {
        s_rx_cb();
    } else {
        uint8_t pkt[4];
        while (tud_midi_n_packet_read(0, pkt)) {
        }
    }
}

esp_err_t rin_usbd_midi_start(rin_usbd_midi_rx_cb_t rx_cb)
{
    uint8_t mac[6] = {0};
    esp_read_mac(mac, ESP_MAC_WIFI_STA);
    snprintf(s_serial, sizeof(s_serial), "%02X%02X%02X%02X%02X%02X",
             mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
    s_rx_cb = rx_cb;

    tinyusb_config_t cfg = {
        .device_descriptor = NULL, // NULL = Espressif VID + TinyUSB auto-PID
        .string_descriptor = s_str_desc,
        .string_descriptor_count = sizeof(s_str_desc) / sizeof(s_str_desc[0]),
        .external_phy = false,
        .configuration_descriptor = s_midi_cfg_desc,
        .self_powered = false, // bus-powered; no VBUS monitor GPIO needed
        .vbus_monitor_io = -1,
    };
    esp_err_t err = tinyusb_driver_install(&cfg);
    if (err == ESP_OK) {
        ESP_LOGI(TAG, "USB-MIDI device installed (serial %s)", s_serial);
    }
    return err;
}

bool rin_usbd_midi_mounted(void)
{
    return tud_midi_n_mounted(0);
}

bool rin_usbd_midi_read(uint8_t packet[4])
{
    return tud_midi_n_packet_read(0, packet);
}
