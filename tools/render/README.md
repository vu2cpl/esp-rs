# dial-render

Draws the dial's screens into 360x360 PNGs (masked round) on the Mac, from
the same drawing code the firmware uses (`view/`), so a screen can be
checked before it is flashed.

Run it from **outside** the repo folder, so the firmware's
`.cargo/config.toml` (Xtensa target, build-std) and `rust-toolchain.toml`
(`esp`) don't apply:

```bash
cd /Volumes/HUB_NVME/claude-scratch/esp-rs && RUSTFLAGS="" CARGO_TARGET_DIR=/Volumes/HUB_NVME/claude-scratch/esp-rs/render-target cargo +stable run --release --manifest-path ~/projects/esp-rs/tools/render/Cargo.toml -- out
```

It writes one PNG per screen plus `sheet.png` (all HA screens with captions)
and `tx.png` (the TX screen with sample transmissions: LP-700 with an SPE warning and an SPE error, then the SPE as the meter, the radio as the meter, and no meter), `flex.png` (Flex TRX with the panadapter behind the screen, the TALK button, the VOL page and the ZOOM page at 96 kHz), `flex-controller.png` (Flex Controller, ZOOM greyed), `mic-tx.png` (the screen while the dial itself transmits, without and with a meter: LP-700, SPE, radio), plus the
UberSDR screens (`uber.png`, including Receiver mode and OWRX Receiver on 2 m, `u7`), its backgrounds (`backgrounds.png`) and the
menu, sheets and the five-way start-up chooser, the menu as seen from Controller, Receiver and the Flex, the receiver list (`m13`-`m16`), the VPN switch (`m17`, `m18`), the Wi-Fi row and list (`m19`, `m20`), the LP-700 / SPE On / Off row and sheet (`m21`, `m22`), the Disconnect row in Receiver and Flex TRX (`m23`, `m24`) and the Disconnected screen (`m25`, `m26`), OWRX Receiver's list, menu, Disconnected screen and Band list free, locked and empty (`m27`-`m32`), the SmartLink rows, sheet and radio list (ready, signing in, failed) (`m33`-`m37`), the grouped menu, the knob going round, the Radio and Display groups, the filter / NR / RF power knob screens and the RX antenna and AGC sheets (`m50`-`m59`) (the lists drawn as rollers), the mic test, and the music player: playing, paused, no card, the track list and its menu row (`m60`-`m64`) (`menu.png`), into the folder given (default `out`). The HA content is sample data in
`src/sample_ha.txt` (made-up devices), in the format HA's template returns (`src/ha_pages.example.j2`).

It also checks that the UberSDR screen's partial redraw (frequency rows
only, after a small tuning step) gives exactly the same pixels as a full
redraw, and stops with an error if not.
