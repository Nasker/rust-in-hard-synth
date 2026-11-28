#pragma once

#include <stdbool.h>
#include <stdint.h>
#include "esp_err.h"

#ifdef __cplusplus
extern "C" {
#endif

/** Called from the TinyUSB task whenever MIDI OUT packets are available. */
typedef void (*rin_usbd_midi_rx_cb_t)(void);

/** Install TinyUSB as a class-compliant USB-MIDI device on the OTG port. */
esp_err_t rin_usbd_midi_start(rin_usbd_midi_rx_cb_t rx_cb);

/** True while a host has configured the MIDI interface. */
bool rin_usbd_midi_mounted(void);

/** Pop one 4-byte USB-MIDI event packet; false when the FIFO is empty. */
bool rin_usbd_midi_read(uint8_t packet[4]);

#ifdef __cplusplus
}
#endif
