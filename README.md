# Knob Dial (esp-rs)

A FlexRadio tuning dial on the Guition **JC3636K718C**: a 1.85-inch round
360×360 touch screen on a rotary knob, ESP32-S3 inside. Firmware in Rust on
the [esp-rs](https://github.com/esp-rs) stack (`esp-hal` 1.2, `esp-radio`,
Embassy, `no_std`).

> **Status:** runs on the board: screen, Wi-Fi, settings page, Flex
> tuning and the LED ring work. Touch pages and the TCI link are not yet
> confirmed.
> See HANDOVER.md for the bring-up checklist.

## What it does

- **Knob** tunes the active slice. Spin faster for bigger steps.
- **Touch page bar** (TUNE · VOL · BAND · MODE) picks what the knob does:
  - **TUNE:** frequency. Tap the frequency to change the step (10 Hz, 100 Hz,
    1 kHz, 10 kHz).
  - **VOL:** slice AF level.
  - **BAND:** 160 m to 6 m. Each band remembers where you left it.
  - **MODE:** LSB, USB, CW, DIGU, DIGL, AM, SAM, FM.
- **Screen:** a VFO scale round the rim that slides as you tune, band and
  mode pills, the frequency, the page's control, link status with a dot,
  battery level and the dial's IP. Navy and teal.
- **Battery:** percentage and icon (amber below 30 %, red below 15 %, a bolt
  while charging). The board has no charge-status pin, so "charging" is
  guessed from the voltage.
- **LED ring:** shows the page (tuning position, volume level, band, mode).
  Red all round when there's no link. Each LED lights in turn at start-up.
- **Haptic tick** on each detent and a click on each touch.

## Two ways to reach the radio

| Link | Talks to | Needs |
| --- | --- | --- |
| **Flex direct** | The 6600's SmartSDR API, TCP 4992 | The radio's IP, or the same subnet for discovery. Works with any GUI client (AetherSDR, SmartSDR, Maestro). No PC needed. |
| **AetherSDR TCI** | AetherSDR's TCI WebSocket, port 50001 | AetherSDR running, and its TCI server on: in the **TCI** applet click **Disabled** so it reads **Enabled**. |

Pick one on the settings page.

## Setup

1. **First power-on**, or **hold the screen for 5 seconds while the dial is
   running**: it restarts into a hotspot **`vu2cpl-knob-dial-setup`**,
   password **`vu2cpl1234`**, and its screen says so. Your saved settings
   stay until you save new ones. (Holding the screen *while switching on*
   doesn't work: the touch chip calibrates a finger that is already down.)
2. Join it from a phone or the Mac. The setup page should open by itself; if
   not, open **http://192.168.71.1**. Turn off any VPN on
   the phone first: a VPN can route the page somewhere else.
3. Enter the **Trusted** Wi-Fi (the network the Mac is on, not the IoT
   `<iot-wifi>`, which is firewalled away from the radio), choose the link, fill
   in the radio IP (`<flex-ip>`; discovery doesn't cross VLANs) or the
   AetherSDR computer's IP, and click **Save and restart**.
4. Afterwards the same page is at **http://&lt;dial IP&gt;/** on the shack
   network (the IP is shown at the bottom of the screen). Leave the password
   box empty to keep the stored one.

## Build and flash (macOS)

One-time toolchain (ESP32-S3 is Xtensa, so it needs Espressif's Rust fork):

```bash
cargo install espup espflash --locked
```

```bash
espup install --targets esp32s3
```

Build and flash (picks the port from a menu, never pinned):

```bash
./flash.sh
```

Serial log only:

```bash
./monitor.sh
```

**First flash:** the factory firmware runs USB HID, so put the board in
download mode first: switch off, push a pin into the hole next to the USB-C
port (BOOT) and hold it, switch on, let go.

Never flash with `--flash-mode qio`; this board reset-loops with it. The
scripts use espflash's default (DIO), 16 MB flash and `partitions.csv`.

## Layout

| Path | What |
| --- | --- |
| `src/bin/main.rs` | Pin setup, Wi-Fi, task spawning |
| `src/display.rs` | ST77916 QSPI driver and PSRAM framebuffer |
| `src/st77916_init.rs` | Vendor panel init table (generated, don't edit) |
| `src/hw.rs` | Knob, CST816 touch, DRV2605 haptic, LED ring |
| `src/ui.rs` | Screen layout, animation, pages, knob behaviour (runs on the second core) |
| `src/radio/flex.rs` | Flex SmartSDR API link |
| `src/radio/tci.rs` | AetherSDR TCI link |
| `src/portal.rs` | Settings web page, setup hotspot DHCP and DNS |
| `src/settings.rs` | Settings in the `dialcfg` flash partition |
| `src/battery.rs` | Battery voltage on GPIO6, percent and charging guess |
| `docs/hardware.md` | Board pin map and sources |

## Credits

The board pin map, ST77916 init table and haptic settings come from
**madpsy**'s [UberSDR Dial](https://github.com/madpsy/ubersdr_dial) firmware
(GPL-3.0) for the same board. Pin checks against the schematic come from
**M0LTE**'s [esp32-knob](https://github.com/M0LTE/esp32-knob). The Flex API
approach follows this shack's own esp32-vukeyer, and the TCI verbs follow
aethersdr-ulanzi-plugin.
