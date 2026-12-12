# Guition JC3636K718C — hardware reference

The board this firmware targets: **Guition JC3636K718C-I-Y1(RD)**, a 1.85-inch
round ESP32-S3 display on a rotary knob, bought from the GUITION Official Store
on AliExpress (item 1005011771382178). The listing says 320×320; the panel is
really **360×360**.

Pin map cross-checked on 2026-11-24 against four independent working sources
that all agree (see [Sources](#sources)). Nothing here has been measured on
our own unit yet.

## Chip and memory

| Item | Value |
| --- | --- |
| SoC | ESP32-S3R8 (bare chip on the PCB, not a WROOM module) |
| Flash | 16 MB, external W25Q128 |
| PSRAM | 8 MB **octal**, in the S3R8. GPIO33–37 are taken by it. |
| USB | Native USB-Serial-JTAG on GPIO19/20 (shows as `/dev/cu.usbmodem*`). No CP2102 / CH340. |
| Crystal | 40 MHz. No 32 kHz crystal. |

**Flash with `--flash-mode keep` (or `dio`), never `qio`.** M0LTE found that
rewriting the bootloader header to QIO makes the board reset-loop.

The factory firmware runs USB HID, so the first flash needs download mode:
switch off, push a pin into the hole next to the USB-C (BOOT), switch on with
it held, let go. The base slide switch must be on.

## Display — ST77916 over QSPI

| Signal | GPIO |
| --- | --- |
| SCK | 11 |
| CS | 12 |
| D0 / D1 / D2 / D3 | 13 / 14 / 15 / 16 |
| RST | 17 |
| TE | 18 (wired, unused by the vendor demos) |
| Backlight | 21, high = on, PWM-able (vendor uses 20 kHz) |

There is no DC pin. QSPI framing (same as ESP-IDF `esp_lcd_st77916`):

- **Register write:** opcode `0x02` on one line, 24-bit address `0x00 CMD 0x00`,
  parameters on one line.
- **Pixel write:** opcode `0x32` on one line, address `0x00 2C 00` (first chunk)
  or `0x00 3C 00` (continue), RGB565 **big-endian** pixels on four lines.

Bring-up order: hardware reset (high 10 ms, low 10 ms, high, wait 120 ms) →
full vendor init table (`src/st77916_init.rs`) → `0x3A 0x55` (RGB565) →
`0x21` INVON (the panel is wired inverted) → `0x11` sleep out, 120 ms →
`0x29` display on → clear to black → backlight on. A truncated init table
gives a noisy image that fades; use the full one. No row/column offset, no
mirroring needed. Known-good clock: 40 MHz.

## Touch and I2C bus

| Item | Value |
| --- | --- |
| Touch IC | CST816 at I2C **0x15** |
| SDA / SCL | 9 / 10 (external 2.2 k pull-ups) |
| INT / RST | 7 / 8 |
| Haptic | DRV2605L at **0x5A** on the same bus. EN tied high, I2C-only. |

## Knob

A **mechanical** encoder with **30 detents per revolution**.

**Not quadrature.** Each detent pulls one line low for about 50–80 ms:

| Direction | GPIO |
| --- | --- |
| Clockwise | 1 |
| Anticlockwise | 2 |

Both have 10 k pull-ups to 3V3. Decode with two falling-edge inputs, not PCNT.
**There is no push switch** in the knob.

## Other peripherals

| Peripheral | Pins / notes |
| --- | --- |
| LED ring | WS2812 (GRB) on **GPIO0**, 13 LEDs in vendor code (schematic shows 12). GPIO0 is also the BOOT strap. |
| Audio DAC | PCM5100A, I2S: BCK 3, WS 45, DOUT 42. No MCLK. |
| Speaker amp | NS4150B enable on **GPIO46**, high = on (vendor calls it AUDIO_MUTE, low = mute). |
| Microphone | PDM: CLK 5, DATA 4. Tested 2026-11-25: mono, **right slot**, 16 kHz on I2S0 (only I2S0 has the PDM-to-PCM filter, so the DAC is on I2S1). Its samples carry a large constant offset (~-27 dBFS) the hardware high-pass leaves in: remove it in software. Voice peaks ~-20 dBFS close up. |
| Battery | GPIO6 (ADC1_CH5), system rail × ½ (10 k/10 k). 12 dB attenuation. |
| microSD | SDMMC 4-bit: CLK 39, CMD 38, D0 40, D1 41, D2 48, D3 47. The firmware uses it in **SPI mode** on SPI3 (esp-hal has no SDMMC host): SCK 39, MOSI = CMD 38, MISO = D0 40, CS = D3 47, D1 / D2 held up. Works (spare dial, 2026-12-12). |

Every bonded-out GPIO is used; there are no spares.

**Strapping pins:** GPIO45 must be low at reset, GPIO46 must not be pulled up,
GPIO0 is BOOT. Don't drive them during reset.

## Sources

- **madpsy/ubersdr_dial** — UberSDR Dial firmware, tested on this exact
  colour variant. `src/hw/board.cpp` (pin map from the vendor demo
  `pincfg.h`), `src/hw/display.cpp` (QSPI framing), `src/hw/st77916_init.h`
  (init table). GPL-3.0. <https://github.com/madpsy/ubersdr_dial>
- **M0LTE/esp32-knob** — every pin traced on the vendor schematics
  (`JC3636K718.pdf`, `JC3636K718_P.pdf`) and tested on a JC3636K718C_I_Y1.
  `docs/hardware.md`. AGPL-3.0. <https://github.com/M0LTE/esp32-knob>
- kaspizzo/lamarzocco `firmware/esp32/main/board_config.h`
- MichalZaniewicz/esphome-guition-jc3636k718c-va (ESPHome config)
- knobby-mtg/knobby-mtg-life-counter `knobby/board_pins.c`

The vendor bundle `JC3636K718_knob_EN` (schematics, demos, ST77916 INI) is
not on GitHub; ask the seller for the download link.
