# ESP Dial (esp-rs) — Project Handover
*For continuation in a new Claude session*

**Created:** 2026-11-24 · **Last updated:** 2026-12-21 · **Status:** music player from the microSD card (menu → Music player; **works on the spare**, site build over USB, 2026-12-12; main dial not flashed); v0.2.5: two dials can share one Flex (own client id each, 2026-12-02); Radio group in the cog menu (tune power still open); TX screen follows the radio's TX/RX on the Flex link, LED ring during TX, SPE warnings in short words, meter addresses on the settings page, meter On / Off in the dial menu, ZOOM page for the Flex TRX panadapter (span saved), the panadapter now follows tuning, tap to tune, menu Disconnect frees the UberSDR slot / Flex slice, Sleep works in Receiver mode, **OWRX Receiver** (fifth mode: OpenWebRX receivers, public list, Band row), audio before waterfall on every receiver, HTTPS OpenWebRX receivers, UberSDR tunnel uses the LAN at home, **SmartLink in the dial** (own TLS 1.2 client, radio picker in the menu, tested on the 6400) (2026-12-01); menus are rollers like madpsy's receiver picker (2026-11-27); tunes the Flex 6600; new animated screen, battery level (2026-11-24); HA page works on the board, settings save fixed; HA pages now come from HA labels; HA screens redesigned (list, prompt, dimmer, compass, lightning) with a shared view crate and a PNG renderer (2026-11-25); madpsy's UberSDR dial screen rebuilt full-screen in our firmware, tested with the real page; over Bluetooth too; UberSDR audio on the dial's own speaker; madpsy's menu (background, readout, brightness, haptics, screen saver, sleep, start-up choice) on the UberSDR and Flex screens; **Receiver mode**: the dial streams UberSDR over Wi-Fi itself, no page; mic test; **Flex TRX** (own Flex client: RX audio works, PTT + mic TX work but the audio is choppy, open) (2026-11-25)

---

## What this is

Rust firmware (esp-rs: `esp-hal` 1.2.2, `esp-rtos` 0.4, `esp-radio`
1.0.0-beta.1, Embassy, `no_std`) that turns a Guition JC3636K718C 1.85-inch
ESP32-S3 knob display into a tuning dial for Manoj's Flex 6600
(<flex-ip>). Two links, chosen on the settings page: the SmartSDR API
direct to the radio (TCP 4992) or AetherSDR's TCI (port 50001).

Board bought from AliExpress item 1005011771382178, colour
JC3636K718C-I-Y1(RD). Hardware facts and sources: `docs/hardware.md`.

## Current state

- **2026-12-21, install README, SmartLink token:** the same user had the dial
  showing "SmartLink: sign in again" (`smartlink.rs`: Auth0 refused the saved
  refresh token) and didn't know where to sign in. `install/README.md` has a
  new section "SmartLink token (or "SmartLink: sign in again")": `install.py
  --smartlink` on the Mac, paste into the setup page's SmartLink box, Account
  token, then menu → Network → SmartLink radio; Google / Apple accounts can't
  use the password sign-in. `install.py`'s printed hint now names the field
  "Account token" (it said "Token"). Top README links to the section.
- **2026-12-20, install README:** a user on macOS hit three errors running the
  installer (script and `.bin` downloaded separately into different folders;
  script text pasted into zsh; the `.bin` dragged into Terminal) and took the
  `.bin`'s zipper icon for a zip. `install/README.md` now has "Step by step on
  a Mac (new to Terminal)" (repo Download ZIP, `cd` into `install`, run) and a
  "Common mistakes" table; the top README points to it. Manoj mailed the user
  the same steps.
- Repo: https://github.com/vu2cpl/esp-rs (public since 2026-12-02, GPL-3.0-or-later, branch `master`).
- `cargo build --release` is clean (one linker RWX warning, the same as the
  stock esp-generate template). App image 650 KB of an 8 MB slot.
- `espflash save-image` with `partitions.csv` succeeds (dry run, no board).
- **First flash 2026-11-24** (board MAC 44:bd:8d:6e:40:1c, enumerates as
  `/dev/cu.usbmodem13301`, USB 303a). Boot log: PSRAM 8 MB octal OK, setup
  mode AP up. Manoj confirmed the setup screen is readable, right way up,
  correct colours. Checklist items 1-3 done; 4 onwards not yet tested.
- **Second dial (2026-11-25):** a second JC3636K718C, MAC
  **44:bd:8d:6e:40:74**, runs **madpsy's UberSDR Dial v1.10.4** (his
  published images from `docs/flash/`, full erase first, written with
  `espflash write-bin` at 0x0 / 0x8000 / 0xe000 / 0x10000; PlatformIO's
  bundled esptool is too old for the S3). Manoj confirmed the UberSDR
  screen. It takes the same `/dev/cu.usbmodem13301` name when it is the
  only dial plugged in: **check the MAC before every flash**; this repo's
  firmware goes only on …40:1c. It needed BOOT-pin download mode and a
  replug before it showed up on USB.
- `/dev/cu.usbmodem13101` (USB 2192:0010) is held by AetherSDR: a different
  device. Never flash it; check the MAC above with `espflash board-info`
  before flashing.
- espflash's `monitor` hung at "Connecting..." on this board; reading the
  port directly after `espflash reset` worked (see session notes).
- **Network:** the dial must join the **Trusted** Wi-Fi (one VLAN, same as the
  Mac), not `<iot-wifi>`. `<iot-wifi>` is an IoT VLAN, firewalled from the radio,
  so from there the dial reached neither the Flex (on another VLAN)
  nor the Mac (TCI, settings page). First try on `<iot-wifi>` (2026-11-24) sat at
  "Flex: finding radio". Discovery is a broadcast and never crosses VLANs:
  always enter the radio IP <flex-ip>.
- Wi-Fi join works (DHCP address shown on screen). DRV2605L found (id 7).
- **Setup trigger:** hold the screen 5 s while running (sets `force_setup`,
  restarts into the hotspot). The hold-at-power-on check failed on the
  board: the CST816 baselines a finger present at reset. To force setup over
  USB instead: `espflash erase-region --chip esp32s3 --port <dial> 0x800000
  0x10000` (clears all settings).
- **Touch:** the CST816 doesn't reliably keep pulsing INT during a steady
  hold, so a hold looked like a tap and the 5 s setup hold never fired.
  `hw::i2c_task` now polls the chip every 100 ms while a finger is down.
  Not yet confirmed on the board.
- **Setup hotspot is 192.168.71.1**, not the ESP default 192.168.4.1:
  a phone with a VPN on 192.168.4.0/24 up sent 192.168.4.1 to that
  VPN's side instead of the dial.
- 2026-11-24: second flash (5 s hold), settings cleared, setup screen shown
  again. After a reset the USB port sometimes vanishes for a while; check
  the screen rather than assuming a crash.
- **Captive portal (2026-11-24, not yet confirmed by Manoj):** phones said
  "no internet" and didn't open the page. Now: 4 HTTP workers (phones probe
  several URLs at once), any request for another host gets a 302 to
  http://192.168.71.1/, DHCP option 114 (RFC 8910 captive-portal URL), and
  DNS answers only A queries (AAAA etc. get an empty NOERROR).
- **Flex "no slice open" fixed (2026-11-24):** a 6600 slice status line is
  ~1,610 characters; the 1 KB line buffer dropped every one. Now 4 KB, and an
  over-long line is dropped whole with a log warning. After the fix the dial
  connected to <flex-ip> (API 1.4.0.0) from <dial-ip> and dropped
  no lines. **Manoj confirmed "Flex slice A" and the knob tunes the radio**
  (checklist item 6, without `client bind`).
- **Weak signal where the dial sits:** RSSI -91/-92 dBm on `<home-wifi>`;
  the first join after each restart fails (AuthenticationExpired) and the
  dial drops off now and then. Move it nearer the AP if it misbehaves.
- **LED ring works (2026-11-24):** it was on but invisible: levels 10-14
  of 255 with one LED lit. Now lit LEDs run near full, the idle track about
  10 %, and a start-up sweep lights each LED in turn. Manoj: "ok now".
- **New screen (2026-11-24):** layout "A" (VFO scale ticks round the rim,
  sliding as you tune) in the "B" colours (navy #070b12, teal #2fd3b4),
  chosen by Manoj from three mockups. Band/mode pills, BAND and MODE pages
  show neighbours either side, status dot pulses while connecting.
- **Smoothness work (2026-11-24), Manoj: "much better", "now its fine,
  still not perfect":**
  - The UI runs on the **second core** (`esp_rtos::start_second_core`,
    16 KB stack, its own embassy executor). On core 0 a ~40 ms frame of
    drawing plus blocking SPI delayed the knob, Wi-Fi and the Flex link.
  - **QSPI at 80 MHz** (was 40). madpsy ran 80; his 40 is a temporary test
    that didn't fix anything. Full flush ~11 ms. Watch for speckles.
  - Frames up to 50/s (`FRAME` 20 ms). While tuning only rows 0..214 are
    redrawn and sent; the rest only when `bottom_key()` changes.
  - `fill_solid` writes 32-bit words (PSRAM is slow per access).
  - Scale: one plain detent lands at once; accelerated spins slide 55 % per
    frame; band changes spin from a few divisions short.
  - Knob: a detent isn't dropped when its task ran late (pulse already over).
  - Measured: draw ~13 ms, full flush ~11 ms.
- **Band/frequency jumping fixed:** late echoes of older steps arrived after
  the old 400 ms ignore window. Now `RadioState::pending` holds the last
  frequency the dial sent and radio reports are ignored until that one comes
  back (or 2 s pass).
- **Battery (2026-11-24):** GPIO6 ADC1, curve calibration, x2 divider, the
  ESPHome/madpsy volts-to-percent curve. 64 samples per reading, middle 32
  averaged; ~25 s smoothing; shown in 5 % steps with 4 % hysteresis
  (it wandered and dipped into amber before). No charge-status pin:
  "charging" = >= 4.13 V, or rising over 30 s, sticky until it falls twice.
  On USB at 3.80 V it reads 50 % and may not show the bolt.
- **Audio hardware exists but is unused:** PCM5100A DAC (I2S BCK 3, WS 45,
  DOUT 42) and an NS4150B mono speaker amp (enable GPIO46). Manoj asked what
  the socket at the back is; not identified yet (speaker or battery?).
- **USB checks reset the dial:** `espflash board-info` resets it and
  `read-flash` leaves it in the bootloader (page unreachable) until
  `espflash reset`. Don't poke it over USB while Manoj is testing.

- **HA page (2026-11-25, flashed; boot, Wi-Fi, Flex and the settings page checked, HA page itself not yet):** fifth page-bar button
  **HA**. The bar is now five 48 px buttons, pitch 52, x 52..308 (was four
  60 px buttons), the same on every page. `src/ha.rs` polls
  `GET /api/states/<id>` per entity (works with a non-admin token;
  `/api/template` needs admin) every 3 s while the page is shown, not at all
  otherwise (since 2026-12-01; a read as the page opens), and calls `POST /api/services/<domain>/toggle|turn_on|press`
  on a tap in y 100..255. Toggle shows the new state at once, then reads
  it back after 400 ms. Settings: `ha_host`, `ha_port` (8123), `ha_token`
  (blank on the form keeps the stored one), `ha_entities` (comma-separated
  `id[=Label]`, max 12, cleaned on save). Settings text grew to 2 KB, the
  form to 6 KB, the HTTP request buffer to 3 KB. JSON / entity-list / HTTP
  framing helpers were tested on the Mac against real HA responses
  (switch.monitor, script.antenna_toggle, a Hue group, a MiB sensor).
  HA is `<ha-host>:8123` (another VLAN); the Mac on Trusted reaches it, so
  the dial on Trusted should too. On the HA page the scale, pills and
  frequency give way to the entity list; the page bar, link line and
  battery/IP line stay put. With no entities listed the dial checks
  `GET /api/` so the title still shows whether address and token work.
  **Confirmed 2026-11-25:** Manoj saved address + token from the LAN page;
  the dial logged `link Up` against <ha-host>. Then 12 shack entities
  (Flex, SPE, SWR, rotator, lightning, ant/bypass scripts, Monitor,
  battery, grid V) saved and polled with no errors; Manoj tapped Antenna
  and HA ran `script.antenna_toggle` (the antenna outlet went off, as he
  meant). Screen look and ring not yet reported by Manoj.

- **HA pages from HA labels (2026-11-25, flashed; Lights page confirmed on the board):**
  Manoj chose: several HA pages, a confirm tap for risky entities only, the
  knob for rotator heading and light brightness, and entities picked **in
  HA**. So the dial's entity list (`ha_entities`) is gone. Every HA label
  named `Dial: <page>` is a page; the dial POSTs `ha_pages.local.j2` (was `src/ha_pages.j2`) to
  `/api/template` once per poll and gets `P|page` / `E|id|name|state|unit|extra`
  lines back (about 1 KB for 3 pages). Up to 6 pages, 24 entities, sorted by
  name; "Shack ..." prefixes and "(...)" tails are dropped. Tap **HA** again
  for the next page. Lights / input_booleans / fans / media players toggle on
  one tap; switches, scripts, scenes, buttons, covers need a second tap
  within 3 s ("TAP AGAIN", ring LED red). An `input_number`: tap, knob sets
  it (fast spins x4 / x10, wraps when the range is 360), tap sends
  `input_number.set_value` and, for `<x>_target` with a `script.<x>_go`,
  `script.turn_on` with `variables.heading` (the rotator GO script takes
  `heading`). A dimmable light (supported_color_modes beyond `onoff`):
  long press, knob sends `light.turn_on brightness_pct` (latest only, via a
  Signal), tap or 10 s idle ends. UI core stack raised to 24 KB (the HA
  snapshot is ~4 KB).
  **Labels created in HA by Claude on Manoj's OK** (WebSocket
  `config/label_registry/create` + `config/entity_registry/update`, with the
  shack token): **Dial: Lights** (foyer_light, porch, living, upstairs,
  bedroom_1, bedroom; the last three dim), **Dial: Shack** (ant / bypass
  toggle scripts, switch.monitor, input_number.rotator_target,
  sensor.rotator_heading, script.rotator_stop), **Dial: Status** (the
  8 sensors from the old list).
  **Template needs an admin token** (HA rule). From 04:41 to 04:49 UTC
  the dial's template POST got a TCP reset before any reply (read error at
  0 ms) while `GET /api/` worked, and the dial showed "HA: token not
  admin". That was a wrong guess: Manoj's token is an admin user's and he
  changed nothing, and by 05:13 the same build read all 3 pages / 20
  entities on every poll. Cause not found (the Mac on the same VLAN never
  saw it). Now "not admin" shows only on a real 401/403, other failures
  show "not reachable", and a reply cut off mid-way is dropped rather than
  parsed (a cut reply would show only the first page). Manoj toggled
  Lights entities from the dial. He saw only the Lights page: tap **HA**
  again to step to Shack / Status. Confirm taps, rotator and dimming not
  yet reported.

- **HA screens redesigned (2026-11-25, flashed; Manoj: "works"):** Manoj
  found the one-entity view plain and hard to use, and couldn't specify a
  design in words, so screens are now reviewed as PNGs first. New crate
  **`view/`** (`dial-view`, no_std): `model.rs` (HA types + `parse`, moved
  from ha.rs), `theme.rs` (colours, fonts, text helpers, moved from ui.rs),
  `icons.rs` (bulb/power/play/scene/gauge/compass/bolt drawn with
  primitives), `ha_view.rs` (drawing, plus the bottom bar every page
  shares), `ha_input.rs` (knob/tap rules returning an `Action`). New tool
  **`tools/render/`** draws the same code into 360x360 PNGs on the Mac from
  `tools/render/src/sample_ha.txt` (its README has the command; run from
  outside the repo so the Xtensa config doesn't apply). Screens:
  - top pill `< Shack 1/5 >`, same place on all HA views; tap left/right
    half for previous/next page; `< back` inside an opened item;
  - list: 4 rows, icon disc, name, state chip; knob moves, tap acts on
    the row under the finger; scroll dots on the right;
  - yes/no prompt for switches, scripts, scenes, buttons (NO default, knob
    picks, closes as NO after 5 s); replaces "TAP AGAIN";
  - dimmable light: a tap opens it (brightness arc round the rim, big %),
    the knob dims at once, a tap is on/off;
  - rotator (`input_number.*_target` in degrees with a `_go` script): a tap
    opens a 16-point compass, teal wedge = `sensor.*heading*`, amber =
    target; knob sets, centre tap = GO; while turning the centre is STOP
    (`script.<x>_stop`, new `ha::Op::Stop`);
  - a page named "Lightning" is drawn as its own screen: storm state,
    last strike, threshold / reconnect, big ANT (state = first switch on
    the page, action = script with "ant") and BYPASS (binary_sensor
    `*bypass`, script with "byp") buttons, each behind the prompt;
  - long press backs out. Page names may start with a number for order
    (`Dial: 1 Shack`); the number is hidden. Template now also sends
    timestamps as local HH:MM, drops " Socket" from names, and a STOP flag.
  Memory: ENT_MAX 40 (was 24). Template body and the 6 KB reply buffer are
  `ConstStaticCell`s; the UI's own copy of the HA state lives in **PSRAM**
  after the framebuffer (main.rs), and the UI core stack is back to 16 KB.
  Why: with the copy in DRAM and a 24 KB UI stack, `.bss` left core 0 only
  8 KB of stack and the board hung at boot (first a stack-guard panic while
  spawning the HA task, then a silent hang mid log line). Core 0 now has
  33.6 KB again (`xtensa-esp32s3-elf-size -A` → `.stack`).
  **Not done yet:** the HA label/name changes for the new pages (`Dial: 1
  Shack` … `Dial: 5 Home`, dashboard names such as 13.8V, LZ1AQ, Flex
  Radio) were blocked by the permission check; Manoj to approve or do them
  in HA. Until then the dial shows the old Lights / Shack / Status labels.

- **TX screen (2026-11-25, flashed, seen working on his FT8 TX ~365 W):**
  `src/meters.rs` keeps two listen-only WebSocket feeds (LP-700-Server
  `<meters-host>:8089/ws` telemetry; spe-remote `<meters-host>:8888/ws`
  JSON, its binary screen frames skipped). TX = LP-700 avg or peak > 2 W,
  or SPE `tx_status` TX; the screen holds 3 s after. `view/src/tx_view.rs`
  draws it over any page above the page bar (taps above the bar ignored
  during TX). Colours copied from his LP-700-App (avg cyan, peak orange,
  SWR green < 1.5, yellow < 2, red) and MacExpert (grey panels, white big
  number, power ramp cyan->green->yellow->orange->red, cyan chips); Apple
  dark system colours. Full scale picks 10..2000 W from the peak and only
  grows during one transmission. **Rim drawn as radial strokes:** 90
  embedded-graphics Arcs took ~1 s a frame (each scans its bounding
  square); strokes draw in ~20-35 ms. Core-0 stack 21.5 KB after the two
  tasks (socket buffers 1 KB rx / 128 B tx). The server addresses, the
  SPE warnings and the LED ring during TX were done on 2026-12-01 (see
  that entry); the TX/RX switch then moved to the radio's own state.
  A 1 kW transmission was missed once (HA reads failed at the same time:
  likely a Wi-Fi drop): feed timeout is now 10 s (was 30 s), reconnect
  pause 1..10 s (was 2..30 s), and each connect is logged.

- **Wi-Fi joins the strongest AP (2026-11-25, flashed):** the rotator GO
  failed and the dial felt sluggish. The log showed the GO sent but every
  HA call failing with `Connect`, and both meter feeds resetting. Cause:
  the default fast scan joined the first `<home-wifi>` AP it heard, at
  -89 dBm. `StationConfig` now uses `ScanMethod::AllChannels` (esp-radio
  then sorts by signal; since 2026-12-01 the join also names the strongest
  AP's BSSID and channel, see that day); after the flash it joined another AP (ch 7) and
  a minute of log had no errors. Connect logs the AP's BSSID and channel;
  a drop logs the reason and RSSI. It does not roam while connected: if a
  far AP is kept after a move, a reboot picks again. The dial does not
  answer ping (don't use ping to judge its link; use the serial log).
- **UberSDR over USB (2026-11-25, flashed, works):** `src/radio/uber.rs`
  speaks madpsy's controller protocol over the USB-Serial/JTAG port: frames
  `0 COBS(type,payload,crc16) 0` sent through esp-println's lock so log
  lines can't split them; RX via esp-hal's async `UsbSerialJtagRx`. A
  second `RadioState` (`radio::UBER`), `USE_UBER` picks what the UI shows
  and drives; tuning is relative (step set with 64+i when it changes, then
  detents), the page's STATE is shown as-is. Page HELLO -> dial switches
  to UberSDR; 3 s silence -> back to the Flex; tap on the link line
  toggles. Manoj tested in Chrome: "it works, tuning follows". **But he
  wants madpsy's dial UI itself** (waterfall, SNR ring, six pages, menu):
  decided 2026-11-25 to rebuild that UI in our firmware (not dual-boot).
  Testing tip: `uber/fakepage.py` in scratch plays the page's side; it
  needs the port free (Chrome closed on it).
  Follow-up (flashed): the tap on the link line "worked once, not now":
  a page that went quiet and came back re-took the dial. Now only a fresh
  connect (power-up or after the page's BYE) switches to UberSDR; a HELLO
  after a gap keeps the operator's choice (`WANT_UBER`). The link line
  reads "UberSDR: <name>" with a violet dot while UberSDR is in use, and
  the tap zone covers the link and battery/IP lines (y 300-352).
- **UberSDR screen rebuilt (2026-11-25, flashed, Manoj tested with the
  real page in Chrome: "all good"):** while UberSDR is in use the whole
  screen is madpsy's dial UI (like the TX screen takes over):
  `view/src/uber_view.rs` draws waterfall + spectrum (from the page's
  spectrum lines), SNR rim, frequency, mode/band/step pills and his
  colours, including his yellow. Text uses LVGL's own Montserrat
  12/14/16/40/48 and FontAwesome symbols, converted from LVGL 9.2.2 by
  `tools/lvfont/convert.py` into `view/src/lvfont/` (4 bpp, same advances,
  kerning and placement as LVGL). The cog switches back to the Flex; the
  link line on our pages switches back to UberSDR. Renders: `tools/render`
  writes the UberSDR screens too.
  **Speed:** the first build drew a frame in ~139 ms and the page link
  timed out ("page gone"). Now ~45 ms full frame, ~8.7 ms flush:
  - PSRAM at **80 MHz** (`PsramConfig.ram_frequency`; default was 40).
  - Integer-only drawing: rounded boxes (`rbox`, isqrt edge coverage in
    1/16 px), rim from a precomputed table in PSRAM (`rim_table`,
    `RIM_WORDS`), waterfall buffers stored big-endian and copied row by
    row (`Surface::put_row_be`). Float calls (sqrtf, fabsf, clamp) are
    very slow on the S3; avoid them per pixel. A blended PSRAM pixel costs
    ~0.25 µs.
  - Partial redraw: `ui.rs` fingerprints everything but the frequency;
    a tuning step that doesn't move the marker/passband redraws only
    `FREQ_ROWS` (40-116) through `lvfont::Clip`; a new spectrum line, a
    marker move or any other change redraws all; the meter at most
    10/s. The renderer asserts the clipped redraw equals a full one.
  - `uber.rs` logs `uber: rx N B, frames, bad, long, errors` every 5 s.
    About 1 bad frame in 150 is seen now and then (skipped; not chased).
  Not done yet: drag pan and squelch drag on the spectrum, his menu, the
  band/mode pickers, Bluetooth.
- **UberSDR over Bluetooth (2026-11-25, flashed; page connection not yet
  tried):** `src/radio/ble.rs` serves madpsy's GATT service
  (`89540001-…`: input notify, state / name / spec writes) with
  trouble-host **0.7** (the release on bt-hci 0.9, which esp-radio
  1.0.0-beta.1 uses; 0.8 needs bt-hci 0.10). esp-radio features `ble` +
  `coex`. Writes go into `uber.rs` as frames (`BLE_IN`), input records
  come back as notifications (`BLE_OUT`, `VIA_BLE`); connect = HELLO,
  disconnect = BYE, no silence timeout over BLE. Advertises the service
  UUID, scan response "VU2CPL ESP Dial". Boot log: `ble: up ..., heap
  free 40164 B`; Wi-Fi, LP-700 and SPE still connect.
  **RAM:** BLE did not link at first (`.bss` 23 KB past the end of DRAM).
  Freed: the settings page workers' memory (`portal::HttpMem`, ~15 KB
  each: socket buffers, request, page text) now lives in PSRAM after the
  rim table, set up with `write_bytes(0)`; Flex and TCI share one
  `radio_task`. Core-0 stack is now 52 KB (was 16.6 KB before BLE).
  Settings page checked after the move (200, full form).
- **Bluetooth tuning made quick (2026-11-25, flashed, Manoj: "feels quick
  now"):** first BLE test was "sluggish". Log: the page sends the
  waterfall in **8-point pieces** (20-byte writes, 20 per line) from the
  first line, so the link carries <1 line/s and the page's single write
  queue keeps state updates waiting ~0.5 s. The page (`dial.js`
  `setSpectrum`) falls back to 8-point pieces after one failed 172-byte
  write; that write never reaches the dial (no Prepare/Execute Write in
  the dial's GATT log), so Chrome/macOS fails it locally. Cause not found
  (Claude in Chrome would not sign in; a bleak test from the Mac is
  killed by macOS Bluetooth permissions). Mitigations in the firmware:
  - the UberSDR screen shows the knob's frequency at once (`u_pred` in
    `ui.rs`: page step per detent on the page's grid), until the page
    reports it or 1.5 s after the last detent;
  - over BLE the dial asks for 2 waterfall lines/s (USB 5);
  - asks for a 7.5-15 ms interval (Mac grants 15 ms) 3 s after connect,
    as madpsy's dial does at connect; Bluetooth gets coex priority
    (`coex_preference_set`) while the page is connected;
  - logs `ble: 5 s: N state, N spec writes (B), ATT MTU` while connected.
  **Waterfall fixed the same day:** the cause was the characteristic
  properties. Ours had WRITE only; madpsy's have WRITE | WRITE_NR (input
  READ | NOTIFY). With WRITE alone, Chrome on macOS failed each 172-byte
  `writeValueWithResponse` before sending it (seen with a write logger
  injected into the page via Claude in Chrome). Now the same properties
  as his; whole lines go (~90 ms a write, ~4 lines/s; the page skips
  lines while the link is busy), and the dial asks for 5 lines/s again.
  The BLE address's low byte was bumped (+2) so macOS drops its cached
  GATT table: bump it again whenever the table changes.
  **Jerky waterfall (same day, Manoj: "much better"):** lines arrive over
  BLE in bursts and gaps, and the dial drew a burst in one frame. Now
  `ui.rs` queues them (`u_q`, 6 lines) and draws one at a time at the
  average arrival gap x 0.9 (`u_gap_ms`, eased), catching up when more
  than 3 wait. Cost: about one line of delay. **Page quirk:** any failed
  spectrum write (e.g. the dial restarting while connected) puts the page
  into 8-point pieces until the page is reloaded; then it looks jerky
  again. After flashing or a dial restart, reload the page before
  connecting.
- **UberSDR audio on the dial (2026-11-25, flashed; Manoj: "excellent
  audio"):** `src/audio.rs`. While the page is connected (USB or BLE) the
  dial opens its own session to UberSDR at <ubersdr-host>:8080 (`SERVER`,
  fixed for now): `POST /connection` with a fresh UUID, then
  `/ws?...&format=pcm-zstd&version=3`, retuned with `{"type":"tune",...}`
  as the page's state changes, `{"type":"ping"}` every 20 s. `pcm-zstd`
  (the v2 page's lossless option) instead of Opus: 12 kHz mono i16 BE after
  a 37-byte header, one zstd frame per 20 ms, ~27 kB/s; decoded with
  `ruzstd` (no_std). Output: PCM5100A on I2S0 (BCK GPIO3, WS GPIO45, DATA
  GPIO42, GPIO46 high = unmute; pins from madpsy's `board.cpp`), 48 kHz
  stereo 32-bit slots, linear interpolation x4, 300 ms jitter buffer
  (1.5 s ring in PSRAM, plays 1 % faster above 500 ms, jumps back above
  900 ms). Volume and mute follow the page's (Manoj's choice); gain =
  (volume/100)^2. Gotcha: **the server refuses a session ("Invalid
  session") whose `/connection` had no User-Agent** (`websocket.go`
  checks the UA mapping), so the dial sends `VU2CPL-ESP-Dial/0.1`. Core-0
  `.stack` went 49.9 -> 34.5 KB (12 KB I2S DMA buffer in internal RAM).
  Log: `audio: buffer N ms, N underruns in 10 s`. The dial takes one of
  UberSDR's listener slots while it plays.
- **madpsy's menu, start-up choice, saver, sleep (2026-11-25, flashed,
  Manoj: "works"):** `src/ui/menu.rs` (logic) + `view/src/uber_menu.rs`
  (drawing, his sizes). Cog on the UberSDR screen; on Flex / HA pages the
  bottom status line (a drawn cog at its right, `ha_view::menu_cog`) opens
  the same menu, top row switching receiver (`radio::set_uber`, which also
  sets `STAY_UBER`: page-gone keeps the UberSDR waiting screen). Settings
  fields in `settings.rs` (bg, wf_smooth, readout, brightness, saver_*,
  sleep_mins, start_mode); backlight is LEDC PWM now (`Panel::brightness`).
  Gotchas found on the board:
  - **A flash write from core 1 crashes the dial** (esp-storage auto-park
    parks core 0 mid-Wi-Fi/BLE: exception). All saves go through
    `shared::save_soon` -> `save_task` on core 0. The Hold-5 s setup restart
    uses it too.
  - **A flash write while the page is on Bluetooth fails its writes** (the
    radio stalls ~0.1 s): the page drops to 8-byte waterfall pieces for
    good, then loses the link. `save_task` waits until `VIA_BLE` is false;
    the setting is used at once meanwhile.
  - **Smooth (10 lines/s) over Bluetooth** with the Wi-Fi audio did the
    same: `uber::wf_rate()` caps it at 5 while on Bluetooth.
  - **Core 1 stack overflowed** drawing the UberSDR screen at 16 KB ("stack
    guard on AppCpu"): now 20 KB; HA's 6 KB reply buffer moved to PSRAM to
    pay for it (core 0 `.stack` 32.4 KB). Deep sleep adds ~3 KB of IRAM.
  - **Touches land 20-35 px low** near the edges: the cog / chip boxes go
    down to y 360, HA's page arrows also answer taps just under them at the
    sides, a tap above / below the menu list closes it.
  - Taps are logged (`tap x,y: ...`, `menu: tap ...`), swipes too
    (`Event::Swipe`, from `hw::i2c_task`; a moving finger is never a long
    press).
- **Receiver mode (2026-11-25, flashed, Manoj: "works"):** third start-up
  choice RECEIVER (RADIO / CONTROLLER / RECEIVER, `start_mode` 0/1/2). The
  dial is its own UberSDR client over Wi-Fi, no Chrome page, no BLE:
  `src/radio/receiver.rs`, after madpsy's `sdr.cpp` + `local_radio.cpp`.
  - The UberSDR screen's input codes go to `receiver::IN` while
    `receiver::LOCAL` (`uber::input` routes; page frames ignored). It keeps
    tune / mode / filter / zoom / step / volume / squelch / lock / band
    memory and publishes `UberState` (new `wifi` flag: Wi-Fi icon), so the
    screen and `audio.rs` follow as with the page.
  - Spectrum: own session, `POST /connection`, then
    `/ws/user-spectrum?...&mode=binary8&version=2`; `zoom` / `set_rate` /
    `ping` messages; gzip JSON config inflated with miniz_oxide (gzip header
    skipped by hand); SPEC full (0x05) and delta (0x06) frames -> 160-column
    lines (max of bins, interpolated, 1-2-1 smoothed) onto `uber::LINES`.
    The server rounds binBandwidth (195.3 -> 200): use its config.
  - Top line shows the receiver's callsign (`receiver.callsign` from
    `/api/description`, HTTP/1.0 so no chunks), Manoj's ask.
  - Squelch = the server's audio gate (`set_audio_gate`, -999 off); SNR
    and dBFS from the pcm-zstd v3 header (power f32 at 25, noise at 29).
  - Tuning saved (`rx_hz/rx_mode/rx_zoom/rx_vol`) 5 s after the last change.
  - `RecvMem` (~31 KB) in PSRAM after HA's buffer; StackResources 16;
    core 0 `.stack` now 29.0 KB (was 32.4).
  - Gotcha: a Sec-WebSocket-Key must decode to 16 bytes, else UberSDR
    answers 400.
  - Switching: the menu's first two rows (`menu::switch_row`) offer the
    two modes the dial is not in (Flex / Controller / Receiver) and call
    `radio::start(mode)`; no restart (added 2026-11-25, Manoj: "works").
    Page-gone in `uber.rs` leaves the state alone while in Receiver mode.
  - A few audio underruns seen right after start; watch for crackles.
- **Flex TRX (2026-11-25, flashed, NOT finished):** Manoj asked for "a
  small Flex client with TX": mic for SSB, vukeyer maybe for CW, FT8 only
  on the Mac. He named the modes: the old Flex mode is **Controller**, the
  new one **Flex TRX**; both stay. `start_mode` 0 Flex Controller, 1 Uber
  Controller, 2 Uber Receiver, 3 Flex TRX (`radio::start`, `mode_now`);
  chooser has four (two rows), menu's first three rows switch.
  - **What works (he confirmed):** RX audio, tuning, PTT keys the radio,
    TX screen comes up (the radio's interlock state also drives it).
  - **Open: TX audio is choppy / low average power.** Only part of the
    mic's packets (188/s needed) leave the dial in time; sends stall in
    ~100 ms steps. Receive audio in TRX is also less smooth than UberSDR's.
  - **2026-11-26: the receive stream goes off while PTT is held (flashed,
    not yet tried on the air).** Dry test, alternating 20 s with and without
    the radio's `remote_audio_rx` stream: with it only ~200 of 376 mic
    packets per 2 s get out, without it ~340 (twice, on b/g and on b/g/n).
    It is 1.6 Mbit/s (silence while transmitting), and the dial's link is
    weak. `flex.rs` now sends `stream remove 0x<id>` before `xmit 1` and
    creates the stream again after `xmit 0` (`Conn::rx_asked`); audio is
    back ~0.9 s after asking. The old comment "with nothing arriving the
    Wi-Fi sends a third" was wrong.
    - **The dial's antenna is weak:** it reads its AP (<home-wifi>,
      <ap-1>, ch 7; the only one of his SSID it hears) at -70 to
      -80 dBm, and a neighbour's AP at -86 where the Mac beside it reads
      -64. The Mac's own link is -66 dBm on 5 GHz. Manoj is metres from
      the AP: do not blame his Wi-Fi or room.
    - **Still open:** even with the stream off the uplink has bad
      stretches. Four 85 s dry runs with no receive stream: 27 % (b/g/n;
      the whole link was bad: Flex, HA, LP-700 connects failed too), 86 %
      (b/g), 94 % (b/g/n), 96 % (b/g) of the packets sent. b/g against
      b/g/n shows no clear difference; RSSI does not predict the bad runs.
      Not yet tried: Bluetooth off with the stream off (yesterday's test
      had the stream on), A-MPDU off, a higher AP-side view (which rate,
      retries), an Opus transmit stream (`remote_audio_tx`, ~10x fewer
      bytes, needs an encoder).
    - **Yesterday's dry test had a bug:** its 10 ms timer was moved before
      the wait, and every packet from the radio (187/s) dropped the future,
      so no blocks came at all once the radio streamed. Fixed; yesterday's
      dry-test numbers taken with the radio streaming are not to be trusted.
    - The log line now has `N waits M ms` (sends over 5 ms) and `rssi`;
      the Wi-Fi task logs what the dial hears once after connecting
      (`wifi: hears ...`) and reads the RSSI every 2 s.
    - **Each reset of the dial in TRX orphans its slice.** After eight test
      flashes all 4 slots were orphans and the dial got no slice and no
      audio; its own sweep did not clear them (it has no slice then; look
      at `c.swept` timing). `python3 tools/flex/cleanup.py` cleared them.
    - While the dial sends its transmit packets the loop in `flexaudio.rs`
      waits in `send_to`, so receive packets are dropped at the dial
      (10 % got through in the dry test). Not a problem now the stream is
      off during PTT.
  - **2026-11-26, CW and frequency:** the vukeyer keys the dial's slice
    in CW (Manoj tried it; works). "Low power" (2 W of 8, 220 W from the
    SPE) was **the LP-700 not on peak hold**, not the slice, the missing
    panadapter or the break-in delay (all three were suspected, wrongly).
    So meter readings from that morning's SSB try say nothing either.
    His drive is rfpower 6-8 per band: the SPE gives ~500 W for 7 W.
    **Never connect from the Mac with the dial's client id while the dial
    is connected:** the radio drops the dial (`duplicate_client_id=1`).
    The transmit settings (CW speed, break-in delay) are the radio's, not
    per client: AetherSDR sets its own when it connects.
    **Frequency memory (flashed):** each TRX session gets a new slice at
    the radio's default (14.1345 USB). `flex.rs` now tunes it back to
    where our slice last was (`LAST_HZ`, `LAST_MODE`, RAM only: lost at
    power-off; `Conn::restored`).
  - **2026-11-26, panadapter on the TUNE page (flashed; Manoj approved the
    render, not yet his verdict on the dial):** the dial **keeps its
    panafall** now. `flex.rs`: on our `display pan` status it sends
    `display pan set <id> xpixels=240 ypixels=50 fps=8` and keeps the pan
    centred on our slice, 48 kHz wide (`center=.. bandwidth=0.048000`, at
    most every 100 ms); on our `display waterfall` status it sends
    `display panafall set <wf id> line_duration=1`, which slows the
    waterfall stream to nothing (**larger values are faster**: 80 = 65
    kB/s, 100 = 128 kB/s; "can't be slowed" on 2026-11-25 was wrong).
    Pan frames are VITA class 0x8003: payload = start bin, bins here, bin
    size (2), bins in frame (u16 each), frame number (u32), then u16 y
    pixels (0 = top). 240 points = one 524-byte packet, 8 a second, ~4
    kB/s. `flexaudio.rs` `pan_packet` -> `PAN`; `view/src/flex_view.rs`
    draws the strip (`pan`) and now also the scale, pills and frequency
    (`top`, moved out of `ui.rs` so `tools/render` can draw the Flex
    screen: `flex.png`). In TRX the TUNE page redraws rows 0..264 per frame
    (80 frames / 10 s, draw 15 ms + flush 10 ms). Receive audio is
    unaffected (1882 packets / 10 s, 0 underruns). Core 0 `.stack` 20.5 KB.
    **Why keeping the pan matters:** a slice whose panafall was removed
    outlives its client (the orphans) and is taken away when another
    client that got panadapter 0x40000000 disconnects (my probe did that
    to the dial's slice). With the pan kept, the slice goes with the dial.
    Probe: `tools/flex/panprobe.py` (its own client id).
  - **2026-11-26, panadapter behind the screen (flashed; approved from
    the render):** Manoj: "bigger and keep it in background like uber
    dial". In Flex TRX every Flex page now has `uber_view::picture`
    (split out of `background`) behind it: the pan frames (now **360
    points, 200 levels**, ~6 kB/s) go through `Ui::feed_pan` (y pixel ->
    dBm with the pan's `min_dbm` / `max_dbm`) into the same `Waterfall`
    the UberSDR screen uses, so spectrum, frequency scale and a waterfall
    made on the dial. `flex_view::top_bg` (pills y 22, frequency y 100 /
    132, no rim ticks), `notes_bg` (step and PTT hint on dark plates),
    `control_plate` behind VOL / BAND / MODE. It follows his Background
    setting; Off gives the small strip (`flex_view::pan`). The frequency's
    touch zone moves with it (`Ui::freq_zone`, y 54..150). 8 frames a
    second, draw 38 ms + flush 12 ms on core 1; audio unaffected (1882
    packets / 10 s). A restart now leaves no orphan slice.
    Later the same day: the frequency is one line there, "14.200" big and
    ".000" (F_SUB, teal) after it on the same baseline, no "Hz" (Manoj:
    under the frequency the Hz digits read like a bandwidth next to the
    picture's scale). The plain Flex screen (Controller, or Background:
    Off) has the same one line at y 160 ("both - do it"):
    `flex_view::freq_line`; `tools/render` writes `flex-controller.png`.
  - **2026-11-26, TALK button and mic TX screen (flashed; approved from
    the renders; his on-air verdict open):** three real SSB transmissions
    with the meter feeds off, the receive stream off and almost nothing
    arriving still sent only 123..360 of 375 packets per 2 s, once 25.
    **The dial's RSSI fell from -75 to -84 / -87 dBm while he held PTT**
    and the packet count fell with it. Reading (not yet proven with a
    hand-on / hand-off test): a finger on the screen and a hand round
    the dial shadow its antenna. So push-to-talk is now **TALK: tap on,
    tap off** (`flex_view::TALK`, `talk_button`; `Ui::ptt_start(x, y)`
    from `tap`), STOP at the same place on the mic screen, any tap above
    the page bar stops; 0.8 s before TALK works again after a stop, 0.4 s
    before a tap can stop. **Hold-to-talk on the frequency is gone:** a
    slow press there keyed the radio by accident twice (0.5 s each)
    after the frequency, and its hold zone, moved up. The 60 s limit and
    the link / page / mode unkey stay.
    **Mic TX screen** (`tx_view::draw_mic`, while `Ui::ptt` is set): red
    ring, TX band mode, frequency, mic level bar, time on air, AUDIO
    SENT % (`flexaudio::SENT_PCT`: packets sent / 187.5 per second over
    the 2 s log window). While it shows, `meters::pause(true)` closes the
    LP-700 and SPE WebSockets (they reopen on unkey): Manoj's idea; the
    recording shows they were not the cause, but nothing needs them then.
    The LP-700 TX screen stays for transmissions the dial did not key.
    Tuning over the picture redraws only rows 60..114 between pan frames
    (`Ui::bg_ok`).
    **How to measure a real transmission:** `python3 tools/logser.py
    <file> 300` in the background (it restarts the dial), ask him to
    transmit, then grep `flex audio: tx` (sent / waits / rssi per 2 s).
  - **2026-11-26, first clean transmissions (TALK, hand off the dial):**
    18.6 s and 7.4 s, **375-379 of 375 packets in every 2 s window, no
    waits, RSSI -60 to -65 dBm** (the dial had also been moved: it read
    -70 to -90 earlier in the day). Manoj: "working fine". So the
    transmit path is sound when the signal is; position and the hand on
    the dial are what broke it. (Lines with ~41 sent were the 10 s line
    zeroing the shared counter: fixed and flashed that evening.)
    Open: about 110 "other" UDP packets a second arrive in receive
    (expected 8 pan frames): find what they are (pan fps not kept at 8?
    meters?). **A total freeze once** after some minutes on receive
    (nothing on the log, USB still up, radio still listing the session;
    reset over USB): cause unknown, a 25 min recording after it stayed
    clean; suspect core 1's stack (20 KB) on the new drawing path.
  - **2026-11-26, the freezes, read with a debugger:** the dial froze twice (once ~15 min after a start, once
    25-29 min after), both times soon after the Mac stopped reading its
    USB log; a 25 min run with the log being read did not freeze. Screen
    stuck, no log output, web page dead, radio still listing the session.
    `openocd` from PlatformIO attaches over the same USB cable without
    resetting the chip:
    `~/.platformio/packages/tool-openocd-esp32/bin/openocd -s .../share/openocd/scripts -c "adapter serial 44:BD:8D:6E:40:1C" -f board/esp32s3-builtin.cfg -c init -c halt`,
    then `xtensa-esp32s3-elf-gdb` (PlatformIO's) `target extended-remote
    :3333`, with an ELF built from **the commit that is on the dial**
    (`git checkout <commit>`, `CARGO_TARGET_DIR=.../target-dbg`).
    Found, in 30 samples: **core 1 always in `esp_rtos::task::idle_hook`;
    core 0 always in the Wi-Fi driver's `ppTask` -> `queue_recv` ->
    `CompatSemaphore::take_with_deadline` (esp-radio-rtos-driver 0.4.2,
    semaphore.rs:727), taking and releasing the semaphore's lock in a
    tight loop** (the lock itself was free: owner 0x100). That loop is
    `try_take` fails -> `wait_with_deadline` -> again; it only ends when
    the task really sleeps. esp-rtos 0.4.0 `timer/mod.rs`
    `schedule_wakeup` has a FIXME for exactly this (repeated calls don't
    sleep). So the Wi-Fi task busy-waits at its high priority and the
    embassy executor on core 0 never runs again. Why it starts is not
    known (the USB log with no reader? weak signal and `esp_wifi_internal_tx
    error 257`?). Not something in this repo's code path.
    **Watchdog tried and taken out the same evening, verdict open:**
    TIMG1's MWDT (6 s, ResetSystem, fed every 0.5 s by `lag_task`) never
    fired. Three starts with it enabled got an IP and then no TCP
    connection in 75-130 s; two of three starts without it connected
    within a minute, **but the third without it also failed for about two
    minutes** (16 `esp_wifi_internal_tx error 257`, feeds reset) and then
    came up. All six starts read the AP at -75 to -78 dBm. So "the
    watchdog breaks networking" (what the commit message of fb1aede says)
    is **not proven**: start-up at that signal is hit and miss by itself.
    Test it again where the dial reads -65 or better. Until then there is
    **no watchdog**: a freeze needs a restart by hand (USB: `espflash
    board-info`; or power). `reset reason:` is logged at start. **If the
    dial hangs while it holds PTT, the radio stays keyed** until its
    session to the dial ends: unkey from AetherSDR or the radio.
    **Slow starts:** at -75 to -78 dBm a start can take 2 minutes to get
    its connections (SYNs time out: embassy-net reports that as
    `ConnectionReset`; the driver runs out of TX buffers, error 257).
    **On the dial now (flashed 2026-11-26 evening):** this state: Wi-Fi
    signal on every screen, the AUDIO SENT counter fix, no watchdog.
  - **2026-11-26 late, third freeze, the cause narrowed (fix built, NOT
    flashed):** frozen ~5 min after a flash, nobody reading the USB log,
    dial untouched. Debugger again (same two-core picture), plus two
    breakpoints: **`__level_1_interrupt` is reached (interrupts work),
    `esp_rtos::timer::timer_tick_handler` is never reached**. TIMG0 timer
    0 (the scheduler's single-shot timer): enabled, alarm enabled, alarm
    value 0xC6507604, interrupt enabled, raw interrupt 0: armed and never
    firing. So the scheduler's wake-up timer is lost and nothing that
    waits on time runs again (embassy timers included); the Wi-Fi task's
    spin is a consequence. esp-rtos 0.4.0 `timer/mod.rs`
    `arm_next_wakeup` arms for `next_wakeup - now` and skips re-arming
    while `next_wakeup` is unchanged: a wake-up already past when armed
    looks like the way to lose it (not proven). **Trigger suspected:**
    esp-println's USB writer waits for the FIFO *inside its lock with
    interrupts off* (50 000 polls) whenever the FIFO is full, i.e.
    whenever no host reads; all three freezes came minutes after the Mac
    stopped reading, and 25 min with a reader had none.
    **Fix built:** `shared::log_init` / `UsbLog` / `usb_write`: our own
    USB log writer (same look), turn-taking by an atomic flag, waits for
    the FIFO with interrupts as the caller has them, gives up after one
    short wait until the host reads again. `uber.rs` frames use it too.
    esp-println stays only for panics (esp-backtrace). **To confirm:**
    flash it, leave the dial running with nobody reading the log for an
    hour. No newer esp-rtos / esp-radio exists on crates.io (0.4.0 /
    1.0.0-beta.1 are the latest), so there is no upstream fix to take.
    **Antenna (Manoj opened the second dial):** a ceramic chip antenna
    marked "C3" at the board's edge, on the side opposite the microSD
    slot, inside the knob's metal ring. That is the ~20 dB.
  - **2026-11-26 evening, fourth freeze: the log writer was NOT the
    cure.** With `shared::UsbLog` flashed the dial froze again within
    ~8 min (idle on receive, nobody reading the log; alive at 18:39,
    frozen by 18:41 IST). That freeze was not examined (a flash already
    under way restarted the dial). What the freezes share: the dial idle
    on receive, untouched; none seen while he was tuning or transmitting
    every minute. To read at the next one, before any reset: TIMG0's
    counter against its alarm (write 0x6001F00C, read 0x6001F004/08
    twice; alarm at 0x6001F010/14, config 0x6001F000) and whether it
    recovers by itself after 1-3 min (the alarm seen was armed 83 s or
    more ahead, as if the nearer wake-ups were missing from the queue).
    **Guard built (NOT flashed):** TIMG1 timer 0, 1 Hz, own interrupt
    (`guard_tick` in `main.rs`): watches `lag_task`'s heartbeat (`BEAT`);
    stale 2 s and 4 s -> `esp_rtos::rearm_alarm()` (force re-arms the
    scheduler's timer; counted in `REARMS`, logged with the 10 s line);
    stale 8 s -> `esp_hal::system::software_reset()`. Started only in
    the normal path. Interrupts work during the freeze, so this can run.
  - **2026-11-26 night, the guard at work and a test fix (flashed, under
    watch):** with the guard flashed the dial restarted itself (reset
    reason `CoreSw`) after 3.5 and 9.5 min of running: it is a working
    net (about 40 s outage each time), and "frozen again" was the dial
    mid-restart. `http://<dial>/status` (portal.rs) gives uptime, last
    start reason, guard count, signal and the last freeze record without
    touching USB (opening the USB port restarts the dial, pyserial with
    DTR/RTS low too). **The guard's record of a freeze** (RTC memory,
    `DIAG` in main.rs): "clock moved 1 then 1; systimer conf 46000000;
    clk_en0 f960eadf; timg0 cfg c0002600 alarm 045ca25c": the clock runs
    and the scheduler's timer is armed ~2 s ahead, i.e. **time is fine;
    core 0's main thread is simply never scheduled** while the Wi-Fi
    task (higher priority) spins. `rearm_alarm` did not help (as
    expected then). So the first reading stands: `ppTask` busy-waits in
    `CompatSemaphore::take_with_deadline`.
    **Test fix:** `patches/esp-rtos` = esp-rtos 0.4.0 with one change in
    `src/esp_radio/mod.rs` ("ESP DIAL PATCH"): `task_create` pins every
    radio task to core 0 (upstream leaves tasks created without a core,
    e.g. Bluetooth and timer tasks, free to run on either core;
    ESP-IDF pins them). `[patch.crates-io]` in Cargo.toml. Reasoning:
    the dial started its second core on 2026-11-24/25 for the screen;
    the radio blob is not written for its tasks moving between cores.
    First run with it: 11 min without a freeze (before: 3.5 and 9.5
    min), then Manoj moved the dial to his phone, which ended the run.
    **Unproven until the watch shows no guard restarts** (`freezes N` on
    /status stays, uptime keeps climbing). `tools`: the watch is
    `curl /status` once a minute.
  - **2026-11-26 night, Wi-Fi scan list on the setup page (flashed;
    tested on the LAN page: 4 networks listed, "Scan again" answers in
    3.4 s and the dial stays up; setup mode's AP + station NOT tested):** the page lists up to 10 networks the dial hears
    (strongest first, name and dBm; tap = fills "Wi-Fi network") with a
    "Scan again" link (`GET /?scan=1`: `shared::SCAN` -> the task that
    owns the controller runs `scan_nets` -> `SCAN_DONE`; 2-3 s, audio
    pauses). Normal mode: the scan after connect fills the list. **Setup
    mode now asks for AP + station** (`WifiConfig::AccessPointStation`,
    falls back to AP only if refused) so it can scan once at its start
    and on request: **untested**; if setup mode misbehaves, that is the
    place to look. `shared::NETS` (10 x (name, dBm)).
    **Core 0 stack watch:** each `http_task` holds its `handle` future:
    a `String<420>` local there cost 4 x 656 B; /status now writes into
    the worker's page buffer. `.stack` 18.4 KB (19.7 before; 16.0 with
    the careless version).
    **Phone hotspot try (same night):** the dial joined his phone's
    hotspot at once. UberSDR Receiver mode stayed on "Connecting": its
    server is the constant `audio::SERVER` <ubersdr-host>:8080. His
    public address is **https://vu2cpl.tunnel.ubersdr.org** (HTTP 308 ->
    HTTPS; TLS 1.3, Let's Encrypt), so Receiver mode away from home needs
    a server setting, DNS and TLS 1.3 (`embedded-tls` candidate; buffers
    in PSRAM; first version without certificate checking). madpsy's
    firmware has a receiver picker (`instances.ubersdr.org`, LAN ones
    first, favourites: `src/ui/screen_picker.cpp`, `src/app/instances.*`)
    and Manoj expects the same: "if selected rx is not available, it
    should show all available rx". I wrongly assumed he was testing Flex
    over WireGuard: ask what he is testing before explaining a failure.
  - **2026-11-26 night, Flex TRX after many restarts: no slice, 220
    packets a second (fixed, flashed, verified):** the radio keeps the
    panafalls of a GUI client id and hands them ALL to that id's next
    session: after the evening's restarts the dial's session owned four
    panadapters (free panadapters 0), each streaming, plus waterfalls:
    the unexplained "110 others a second" earlier, 220 at the end. And
    because the dial used to `slice remove` on leaving TRX, the radio
    remembered "no slice": the session came up with panadapters and **no
    slice, so no audio** (`slices in use:` empty, `display panafall
    create` refused 50000009). Now `flex.rs`: the first panafall of ours
    is THE one (`pan_id` set once, from the pan status or the waterfall
    status' `panadapter=`), others of ours are removed (`display
    panafall remove <wf id>`); its size / fps command is sent from
    either status (a restored pan reports without `client_handle`); the
    slice is no longer removed on leaving TRX; 4 s after the session is
    quiet, a session with no slice of its own sends `slice create
    pan=0x<pan> freq=<last or 14.2>`; panafalls of clients that are gone
    are removed too. After: 93 others / 10 s (the 8 fps pan), 1882 audio
    packets / 10 s, free panadapters 3.
    Also that night: one session id per link per start
    (`audio::session_id`), a WebSocket close before a link is dropped,
    free heap logged at each TLS handshake, `start_mode` accepted by
    POST /save (not on the page). **The UberSDR "no spectrum" was the
    dial's own doing:** once it stopped reconnecting, the server sent
    spectrum again to the Mac's test on the LAN and through the tunnel.
    The retest of the dial over the tunnel has NOT been done (he chose
    Flex TRX at the chooser); the setting is still the tunnel address
    and `start_mode` 2.
  - **2026-11-26 late night, UberSDR Receiver over the HTTPS tunnel
    WORKS (flashed; 4 min log; Manoj heard it):** `https://vu2cpl.tunnel.
    ubersdr.org`, Receiver mode: 22 of 22 ten-second windows with ~50
    spectrum frames, the spectrum link never dropped, audio 0 underruns
    in 22 of 23 windows (buffer ~450 ms), 0 DMA underruns, heap free
    22.6 KB with both links up, `core 0` delays 21-27 ms. What it took,
    in the order found:
    1. **TCP receive buffer = receive window.** `AudioMem::rx` 4 KB let
       ~16 kB/s through at the tunnel's ~250 ms round trip; the audio is
       26 kB/s (Mac: 50 messages/s of 532 B, the same on LAN and tunnel).
       The proxy then sent it as one 16 KB TLS record a second. Now 32 KB
       (`RecvMem::rx` 16 KB). **This was the cause of the starving
       audio**, not decryption speed as first guessed.
    2. **Player** (`Out::fill`): target / ahead / jump follow
       `JITTER_MS` (the longest wait between audio frames in the last
       10-20 s), ring 60 000 samples; `OUT_RATE` 24 kHz (DMA buffer 64 ms).
    3. **The player runs at interrupt priority**:
       `esp_rtos::embassy::InterruptExecutor<2>` on `FROM_CPU_INTR2`,
       Priority3 (`main.rs`). Decrypting a 16 KB record held core 0 ~40
       ms and the DMA ran dry each time; with small records it no longer
       matters, but nothing in thread mode can starve the speaker now.
    4. **One session for both links.** The server (for clients that are
       not on its LAN) closes a spectrum WebSocket after ~60 s unless it
       is in the same `user_session_id` as an audio WebSocket (Mac test:
       own session closed at 61 and 63 s; shared session alive at 100 s).
       `audio::current_session()`; the spectrum link waits for it, joins
       it without its own `POST /connection`, and reconnects when it
       changes. The tunnel's server (Caddy, Go TLS) does not honour the
       TLS max-fragment-length extension.
    Per-record statistics still log from `net::Sock` every 10 s
    ("net: N records ..."): remove when this has settled.
    **Not done:** the receiver picker; a long run; a test away from home
    (phone hotspot); the crash seen once while it reconnected in a loop
    (not seen since the loop's causes were fixed); certificate checking.
    **The dial is left with `uber_server` = the tunnel and start mode
    UberSDR Receiver.**
  - **2026-11-26 night, the tunnel test with a rested server (earlier
    that night; result then: not usable):** Receiver mode over
    `https://vu2cpl.tunnel.ubersdr.org`: callsign read; **spectrum 50
    frames / 10 s for about a minute**, then the server closed the link
    (`TLS read: ConnectionClosed`), and re-registering the same session
    id got `HTTP/1.1 410 Gone`: an id cannot be reused, so
    `audio::session_id` is a fresh id per attempt again (the proper
    close stays). **Audio "streaming" but starving:** 8-10 speaker
    underruns per 10 s, buffer 0-240 ms, with `core 0: worst task
    delay` a steady **~40 ms** (2-6 ms on the plain LAN link). Something
    in the TLS path holds core 0 that long, longer than the I2S DMA
    buffer lasts: not measured which (software AES-GCM in `aes-gcm`,
    record size, or the reads). Heap free 35 KB with one TLS link, 26 KB
    with two. **Next:** time `TlsConnection::read` per record and record
    sizes; try `with_max_fragment_length`; consider the chip's AES
    hardware; find why the server closes the spectrum link after ~60 s.
    The dial was left on the home server (setting blank) and start mode
    Flex TRX.
  - **2026-11-26 night, ALL SETTINGS LOST, and the two-copy store
    (flashed, verified):** after an evening of resets and one crash
    (both cores in `_DoubleExceptionVector`, last log line `receiver:
    on`, while reconnecting over the tunnel) the dial came up in setup
    mode: the whole `dialcfg` area read back 0xFF. `Settings::save` was
    one copy, erase then write (`FlashStorage::write`); a reset between
    the two loses everything, and Receiver mode saves its state often.
    Which reset did it is not known. Manoj re-entered Wi-Fi, radio IP
    and the HA token by hand through the setup hotspot (so setup mode
    with AP + station and the scan list **works**); menu choices (start
    mode, brightness, saver, background) are back at defaults.
    **Now:** `settings.rs` keeps two copies, one 4 KB sector each
    (0x800000, 0x801000): header `KD2\n`, number (u32), length, CRC-32,
    then the old text. `save` writes the slot that does not hold the
    newest copy, reads it back, then counts it as newest; `load` takes
    the valid copy with the highest number; a slot-0 `KD1\n` text (the
    old format) counts as number 0. Verified on the dial by reading the
    flash: slot 0 old format intact, slot 1 number 1, CRC good.
    **Before experiments that reset the dial a lot:** `espflash
    read-flash 0x800000 0x2000 <file>` is a backup of both copies (it
    holds the Wi-Fi password and the HA token: chmod 600, delete after).
    **The crash itself is open** (suspects: heap exhaustion or
    fragmentation from a TLS reconnect every ~20 s, each boxing a
    `TlsConnection` and its handshake future; or stack). HA address was
    left blank after his re-setup; set to <ha-host> from the Mac.
  - **2026-11-26 night, HTTPS first test (flashed):** the handshake with
    `vu2cpl.tunnel.ubersdr.org` works (620-850 ms, ~85 ms of it blocking
    core 0: the speaker underruns twice at each handshake), the callsign
    is read, and **audio streams over the tunnel**. Two things found:
    (1) **embedded-tls 0.19 reads cannot be dropped mid-record** (header
    lost; resuming panics at record_reader.rs:191), and the audio and
    spectrum loops drop reads every 30-100 ms: `net::Sock` now collects
    a whole record in its own buffer (`TlsMem::inp`) before the TLS
    layer sees any of it. With that, no more `Io` errors or panics.
    (2) **The spectrum link then went silent** (3 gzip JSON frames, no
    `SPEC` frames; `End::Silent` every 20 s), and so did the Mac's test
    script, **on the LAN address too** (`tools/ubersdr/spectest.py`),
    with and without an audio socket on the same session id. So that is
    the UberSDR server (.109), not the dial; it had sent 50 frames / 10 s
    to the dial at 19:40 and at the start of the first tunnel run. The
    dial's reconnect loop (a new session every ~20 s for ~15 min) may
    have upset it: unknown. Pausing the dial 90 s did not bring it back.
    **Open:** check / restart UberSDR's spectrum with Manoj; then
    retest. The receiver.rs debug counters (`dbg_*`, "receiver: silent:
    N ws frames") are still in. Next after that: the receiver picker.
  - **2026-11-26 night, HTTPS for UberSDR Receiver mode (how it is
    built):** `src/net.rs`: `Server` (parsed
    from the new setting `uber_server`: `https://name`, `http://host:port`,
    `host:port`, a bare name = HTTPS 443, a bare IP = plain 8080; blank
    = `http://<ubersdr-host>:8080`), `resolve` (embassy-net `dns`
    feature, `StackResources<18>`), and `Conn` = plain `TcpSocket` or
    `embedded-tls` 0.19 `TlsConnection` (TLS 1.3, `Aes128GcmSha256`,
    **no certificate check**: `UnsecureProvider`; RNG = `esp_hal::rng`).
    `audio.rs` (POST /connection, the audio WebSocket) and
    `radio/receiver.rs` (/api/description, the spectrum WebSocket) open
    their links through it; `audio::SERVER` is gone; `Host:` is the
    server's name. Setup page: "UberSDR server". TLS record buffers
    (16 640 + 2 048 B) are in `AudioMem` and `RecvMem` (PSRAM).
    **Memory:** kept in the tasks, the TLS state and handshake cost 9.5
    KB of .bss and left core 0 `.stack` at 8.9 KB; now the
    `TlsConnection` and the `open` future are boxed on the heap (heap
    free was ~39 KB with Bluetooth up: watch it), and HA's request body
    moved to PSRAM (`ha::MEM_BYTES`). `.stack` 19.0 KB.
    His tunnel was checked from the Mac: TLS 1.3, AES-128-GCM,
    ecdsa_secp256r1, HTTP/1.1 accepted. **To test:** flash, set the
    server to `https://vu2cpl.tunnel.ubersdr.org` on the setup page (it
    works from the home network too), Receiver mode, read the log for
    `net: TLS to ... up in N ms`, `receiver: VU2CPL`, audio lines. Then:
    the receiver picker (`instances.ubersdr.org`), as madpsy's.
  - **2026-11-27, the menu lists are rollers (flashed, Manoj: "Works"):**
    he asked for a position cue ("i dont know which way to turn"), turned
    down full-screen rows that followed the circle and HA-style pills
    ("back ground is huge and menu items are small"), and pointed at
    madpsy's receiver picker (`src/ui/screen_picker.cpp`, an lv_roller).
    The cog menu, the Wi-Fi list and the receiver list now copy it
    (`view/src/uber_menu.rs` `roller`): title at y 30; roller 290 wide,
    y 50-232; the chosen row in the middle in a cyan band (20 % opacity,
    radius 12, Montserrat 20, white); three rows each side, 16 px dim,
    fading towards the ends; under it the row's value in cyan, its state
    in green ("in use", "44/50"; red "full"); a pill at the bottom says
    what a tap does (OPEN / SWITCH / CLOSE / JOIN / LISTEN / BACK /
    REFRESH); a cyan mark on the right rim shows where the band is in the
    list. `Ui::m_scroll` (px) became `m_sel` (a row): knob = one row,
    swipe = one row per 26 px, tap on the band or pill = do it, tap on
    another row = move the band there, tap on the title = close. The
    receiver list opens on the receiver in use, the Wi-Fi list on the
    chosen network (or Auto). Montserrat 20 is LVGL 9.2.2's
    `lv_font_montserrat_20.c` converted by `tools/lvfont/convert.py`
    (`view/src/lvfont/m20.*`; madpsy's own `font_latin_20` has no ASCII).
    Core 0 stack 19296 (-16 B); UI `draw` frame 3024 B. The setting sheets
    and the mic test are unchanged.
  - **2026-11-27, a panic restarts the dial (flashed, tested):** Manoj
    agreed ("Yes, add it"). esp-backtrace feature `custom-halt`; main.rs
    `custom_halt()` prints "panic: restarting in 2 s", waits 2 s (no tight
    loop on a crash at boot; the log gets out) and calls `software_reset`.
    The message and backtrace still print first. Tested with a temporary
    build that panicked 30 s after boot: `rst:0x3 (RTC_SW_SYS_RST)`, back on
    the hotspot in UberSDR Receiver; then the real build flashed, no crash.
    A frozen dial now means a real hang (the TIMG1 guard's case), not a
    panic.
  - **2026-11-27, frozen dial = out of heap in UberSDR Receiver (fixed,
    flashed, verified):** "memory allocation of 712 bytes failed" in
    `net::Conn::open` (TLS `Box::pin(tls.open)`) from `receiver::describe`,
    right after `wg: tunnel up`; the panic handler halts, so the dial
    looked frozen. The Flex link ran in every mode, and with the VPN on
    Always the tunnel (its boxed `tunnel()` future) came up in Receiver
    mode too; heap free there was ~25-37 KB. Now `flex::run` idles while
    `radio::uber_active()` (and `want(false)`), a session ends with
    `End::Mode` when an UberSDR mode starts, and `wg::wanted()` / the
    tunnel loop stop in the UberSDR modes. Verified: Receiver on the hotspot
    with no tunnel (TLS up, heap free 26-37 KB), then Flex TRX brought the
    tunnel up.
  - **2026-11-27, "No Wi-Fi" stuck after the hotspot went (fixed, flashed,
    booted clean; the switch not yet retried):** Manoj switched the hotspot
    off; the dial joined <home-wifi> by itself and the Flex session lived
    on (the tunnel carried on over the new network), but `wifi_task` had
    set `Link::NoWifi` and only a new Flex session sets `Up`. Now
    `wifi_lost()` remembers the link was up (`LINK_HELD`) and `ip_task`
    sets it `Up` again when an address comes back, if it is still NoWifi
    (a session that ended meanwhile has set its own state). Boot with the
    chosen <phone-hotspot> off: `joining <phone-hotspot> (not heard)`, then <home-wifi>.
  - **2026-11-27, RX audio dropped out on the hotspot (fixed, flashed,
    measured):** through the tunnel the dial decrypted ~1970 packets / 10 s
    at home and on the hotspot alike, but only ~1630 reached the Flex audio
    socket on the hotspot (~1860 at home); 4-5 underruns / 10 s. The
    hotspot delivers in bursts (~30 packets after up to 160 ms) and two
    queues overflowed silently: `wg` in-queue 8 packets (`push_rx` result
    ignored) and the Flex audio socket's 16 slots / 16 KB. Now `NRX` 48
    (PSRAM `WgMem`), Flex audio socket 48 slots / 48 KB in PSRAM
    (`FlexMem.rm`, written before use), and the 10 s line reads `wg: N
    packets in (M lost, queue full)`. After: ~1880 audio / 10 s, 0 lost,
    0 underruns; TX through the tunnel also ran (~1870 sent / 10 s). When
    the hotspot vanished (BeaconTimeout) the dial tried <phone-hotspot>, then fell
    back to <home-wifi> by itself and the audio resumed.
  - **2026-11-27, Flex TRX through the VPN on the phone hotspot (WORKS):**
    after the UI fix Manoj chose his hotspot **<phone-hotspot>** in Dial menu ->
    Wi-Fi (`wifi: joining <phone-hotspot> (-52 dBm)`, IP 172.20.10.4; no hang), then
    Flex TRX: `flex: connecting to <flex-ip>:4992 through the VPN`,
    audio + TX streams created, `wg: ~2000 packets in / 10 s`. LP-700 and
    SPE feeds (<meters-host>:8089/8888) get ConnectionReset there: the
    Radio VPN only reaches .148 and .169:1880, expected. His VPN setting is
    **Always** (at home it also went straight through the tunnel, no
    direct try): Auto would go direct at home. UberSDR home receiver not
    reached from the hotspot (the dial offered the receiver list).
  - **2026-11-27, choosing a Wi-Fi network crashed the UI core (fixed,
    flashed, booted clean; the tap not yet retried):** "write to the stack
    guard value on AppCpu" at the tap in the Wi-Fi list: `wifi_rows` and the
    pick each cloned the whole `Settings` (~1.7 KB, `clone` frame 1.3 KB)
    on core 1's 20 KB stack, on top of the UI task's 8.2 KB frame and
    `on_event`'s 4.5 KB. New `shared::with_settings(|s| ..)` (read in place)
    and `shared::update_soon(|s| .., restart)` (edit in place, save on core
    0); every UI-side `shared::settings()` / `save_soon` now uses them
    (menu, 5 s hold, chooser, receiver choice, `Server::current`). Frames
    from objdump `entry a1, N`: `on_event` 4544 -> 1248, `wifi_rows` 2480
    -> 1296; `commit`, `cfg`, `recv_name`, `wifi_label` no longer have big
    frames. The tap path is ~10.7 KB of 20 KB (was ~16.6 plus executor).
    Note: `settings::read_slot` still has a 4160 B frame (esp-storage's
    unaligned fallback buffer is reserved even when unused); it runs on
    core 0's save task only.
  - **2026-11-27, choose the Wi-Fi network on the dial (flashed, booted
    clean; choosing not yet tried by Manoj):** he asked "where is the option
    to select wifi network? i need that". Dial menu row **Wi-Fi** (item
    `WIFI`, before Restart, every mode; value "Auto: <network>" or the
    chosen name) opens `Menu::Wifi`: Back, **Auto** (strongest heard), then
    each saved network with "on, -66 dBm" / "-48 dBm" (heard) / "not heard",
    "chosen" on the picked one (short values: the row cuts text at its
    edge). A tap saves setting `wifi_pick` (the name; empty = Auto) and
    signals `shared::WIFI_REJOIN`: `wifi_task` disconnects and joins again,
    the chosen network first in `join_order`, then the others if it fails.
    `shared::wifi_now()` = the network being joined. Renders m19, m20.
  - **2026-11-27, several Wi-Fi networks (flashed; page checked from the
    Mac, joining a second network not yet tried):** Manoj asked for an easy
    way to change networks and chose "remember several". Settings keep up to
    4 (`ssid`/`pass` = network 1, `more[]` = `ssid2`/`pass2` ... `ssid4`/
    `pass4`; `Settings::net(i)`, `nets()`). With more than one saved,
    `wifi_task` scans before each try and joins the strongest remembered
    network heard (`join_order`, `pick_net`); a failed try moves to the next;
    unheard (hidden) ones come last. With one saved it works as before (no
    extra scan). Setup page: "Wi-Fi networks" fieldset with 4 name +
    password rows; a heard network's button fills the row last clicked or
    the first empty one; blank password keeps the saved one, `none` = open;
    a row whose name changed drops its old password; gaps are closed on
    save. The page is also served on the dial's normal address, so a hotspot
    can be added at home. Page now 5.7 KB of FORM_MAX 8 KB. Dial menu:
    **Restart** sheet has a third button **Wi-Fi setup** (sets
    `force_setup`, restarts into the hotspot; no 5 s hold needed). The heard
    list (10) now lets a stronger network replace the weakest when full.
    Core 0 stack: the radio and HA tasks each held three copies of
    `Settings` by value (task argument, `run`'s argument, its future), so
    the extra 312 B cost 2.5 KB; they now share one `&'static Settings`
    (`st_boot`), `.stack` 19.2 KB (was 15.9). **To test:** add the phone
    hotspot on the page at home, then switch home Wi-Fi off / go out and
    check the log for `wifi: joining <name>`.
  - **2026-11-27, every settings save crashed the dial (fixed, flashed,
    booted clean):** after the WireGuard client `.stack` was 15.9 KB and
    `Settings::save` used ~8 KB of it (a `String<2048>` of the text, a
    2 KB write buffer, `read_slot`'s 2 KB buffer, and esp-storage's
    `FlashStorage::read`/`write`, which ALWAYS copy through a 4 KB sector
    buffer on the stack). Stack-guard panics at the 5 s hold, entering setup
    mode, the setup page's Save and switching to Flex TRX (it saves the start
    mode): "dial is hanging while trying to reset". Now the text is written
    straight into one word-aligned 4 KB buffer on the heap (`SectorBuf`,
    internal RAM: PSRAM must not be used while the flash cache is off), the
    slot is erased and written with `write_nor`, read back with `read_nor`;
    aligned buffers need no sector copy. Same format on flash.
  - **2026-12-01 night, v0.2.3 (not flashed, not published): repo made
    ready to go public; callsign and locator settings (Manoj: "clear this
    off also and then recreate the repo", "add a locator setting", "ask
    for name/callsign also and name the dial as per that"):**
    - **No shack addresses in the source.** `build.rs` reads the gitignored
      `shack.env` (`shack.env.example` shows the keys: UBERSDR, OWRX,
      METERS, DRY_SINK, LOCATOR, CALLSIGN) and writes `OUT_DIR/shack.rs`;
      `src/shack.rs` includes it. `net::HOME` / `OWRX_HOME`,
      `meters::LP700` / `SPE` and flexaudio's dry-transmit sink use it.
      Missing file: blanks and a cargo warning. Setup-page hints say "the
      shack's" instead of addresses. Flex tools read `FLEX_IP`,
      spectest.py `UBERSDR`.
    - **Docs and history redacted:** LAN addresses became `<ubersdr-host>`,
      `<flex-ip>`, `<meters-host>`, `<ha-host>`, `<dial-ip>`, `<mac-ip>`;
      Wi-Fi names `<home-wifi>`, `<iot-wifi>`, `<phone-hotspot>`; AP MACs
      `<ap-1>`, `<ap-2>`; the firewall rule and VLAN numbers are gone.
      Earlier the same day the 6600's serial and both remote radios'
      public IPs were taken out. `git filter-repo` rewrote every commit
      and dropped the old `install/esp-dial-site.bin` copies (they held
      192.168.1.x defaults); a fresh one is committed.
    - **Locator setting** (`locator`, Maidenhead 4 or 6 characters; setup
      page "This dial", installer): the OpenWebRX list's distances come
      from it (`settings::locator_pos`, the square's middle) instead of a
      fixed home position in the code. Blank = no distances, list as it
      comes. Shack default from `shack.env` (the 6-character square).
    - **Callsign setting** (`callsign`, up to 12 characters; installer asks
      it first): `src/name.rs` names the dial: "VU2CPL" (no "ESP Dial" after it, Manoj)
      (Bluetooth, UberSDR page, start-up chooser), "VU2CPL  home" (the home
      receiver row), Flex station `VU2CPL-Dial` (was `KnobDial`; the 6600
      accepted it on 2026-12-02: session up, audio and TX streams made), DHCP
      `vu2cpl-dial` (was `esp-dial`), hotspot `vu2cpl-esp-dial-setup`.
      Blank: "ESP Dial", `esp-dial`, `esp-dial-setup` (the spare has no
      callsign yet, so its hotspot name changes after 0.2.3).
    - **Renamed Knob Dial -> ESP Dial everywhere** (Manoj: "esp dial is a
      more apt name", "change everywhere"): crate `esp-dial` / `esp_dial`,
      docs, installer (`install/esp-dial-site.bin`), user agents
      (`VU2CPL-ESP-Dial/0.1`), SmartLink `application register
      name=ESPDial`, the update path `vu2cpl.com/esp-dial/<build>.json`
      and the image's project name (`esp-dial`, `esp-dial-site`). **A dial
      on 0.2.2 or older refuses 0.2.3 over Wi-Fi** (its check wants
      `knob-dial`), so each needs one USB flash (`./flash.sh` or
      `install.py`; settings kept). The settings block keeps its `KD1` /
      `KD2` markers on purpose (new markers = lost settings). With no
      callsign the dial shows "ESP Dial", host `esp-dial`, hotspot
      `esp-dial-setup`; with one just the call ("VU2CPL", Manoj: no "Knob
      Dial" after it).
    - **Spare flashed 0.2.3 over USB** (Manoj: "Yes, flash the spare";
      MAC 44:bd:8d:6e:40:74 checked): settings kept, Wi-Fi and the Flex
      came straight up. Its log showed two things the old build had
      hidden by falling back to shack addresses: the meters (on, fields
      blank) dialled 0.0.0.0, and a blank UberSDR server was looked up
      as "". Fixed after that flash: a meter with no address waits
      quietly; `net::resolve` returns `NetErr::NoServer` for a blank
      name, and the receiver then offers "Choose receiver" at once. Flashed
      to the spare (Manoj: "Yes, flash it"): log shows `spectrum ended:
      Err(Net(NoServer))` then "receiver not reached, offering the list",
      200 receivers fetched, an OpenWebRX one chosen; the meters stay
      quiet. Manoj set callsign VU2CPL and his locator on its page.
    - **HA page list moved out of git** (Manoj: "move it to a local
      file"): the real list (his entities, dashboard names, family
      members' geyser sockets) is `ha_pages.local.j2` at the repo root
      (gitignored); `build.rs` copies it to `OUT_DIR/ha_pages.j2` for the
      shack build, else `src/ha_pages.example.j2` (made-up devices). The
      render sample is `tools/render/src/sample_ha.txt` with the same
      made-up devices; HANDOVER and code use generic entity ids
      (`switch.radio_power`, `input_number.rotator_target`, ...). The old
      `src/ha_pages.j2` and `tools/render/src/sample.txt` are removed from
      history; entity and family names rewritten everywhere else.
    - **GitHub repo recreated again** (2026-12-02, after the HA list and
      licence work; Manoj deleted it first): private, clean history, GitHub
      detects GPL-3.0. A fresh clone was scanned for every redacted term
      (addresses, Wi-Fi names, AP MACs, VLAN/firewall, remote radios, HA
      entity and family names, keys): none left. Going public is Manoj's
      call (Settings, Change visibility).
    - **Main dial flashed 0.2.3 shack over USB** (2026-12-02, Manoj: "now
      the main dial"; MAC 44:bd:8d:6e:40:1c on usbmodem13301): built with
      the local `shack.env` and `ha_pages.local.j2`. Settings kept;
      callsign VU2CPL and the locator came from `shack.env` defaults.
      Log: Wi-Fi up, LP-700 and SPE feeds connected (shack.env address),
      Flex TRX session with audio and TX streams, then OWRX Receiver used
      the home UberSDR box on the LAN. HA page works with the local list
      (Manoj confirmed). The repo is public now (Manoj).
    - **TX meters without an LP-700 or SPE** (2026-12-02; Manoj: "for those
      not using lp700 or spe, can use the radio ones ... if lp700 is not
      available, can take readings from spe direct"): the TX screen takes
      power and SWR from the LP-700, else the SPE in Operate (spe-remote's
      `p_out_avg` / `p_out_peak` / `swr`), else the Flex's own FWDPWR and SWR
      meters (Flex TRX), and names the source above the number. Flex
      meters: `sub meter all` once to learn the ids (FWDPWR 7, SWR 9 on the
      6600; one status line per meter), then `unsub meter all` and `sub
      meter` for those two: 24 packets a second, <1 kB/s, instead of 33
      meters at ~6 kB/s. Packets are class 0x8002, u16 id / i16 value,
      dBm and SWR / 128 (`tools/flex/meters.py` probes it read-only).
      First test found both servers stay connected with the meter / amp
      switched off, so "present" now means the device answers: LP-700 a
      reading in the last 3 s or its last reading has power (the server
      holds back readings within 0.5 W, so a steady carrier sends none);
      SPE while spe-remote's heartbeat says `"serial":"up"`. Manoj then
      wanted it on **TALK too**: the dial's own TX screen now shows the
      power arc, the source, the big peak hold and an SWR chip beside ON
      AIR and SENT, and the LP-700 / SPE feeds no longer pause during TALK
      (Opus made their traffic small; `meters::pause` removed, the feeds
      still pause for a SmartLink sign-in). Flashed on the main dial and
      tested on the air with TALK: **LP-700, SPE, RADIO in turn** (Manoj),
      SENT 200/200 per 2 s except one hand-on-dial dip to -91 dBm. A
      later build only adds a log line "ui: TX meter <source>".
    - **Radio group and a grouped, looping menu** (2026-12-02; Manoj:
      "ant selections and bandwidth? dsp settings", "add tx power also",
      "Cog menu rows", "you can have flex sub menus", "group similar menus
      that way for others also ... run menu in a loop"): the cog's top list
      is now Radio (Flex modes), Switch mode, Disconnect, Display, Saver and
      sleep, Network (Flex: Wi-Fi, VPN, SmartLink, SmartLink radio), TX
      meters, Mic test, Firmware, Restart, Close; each group opens a roller
      of its own with Back first (`Menu::Group`, `m_up` / `m_top` in
      `Ui`). The knob wraps in every list; lists longer than the screen
      draw the rows from the other end (`uber_menu::looped`). **Radio**
      (`src/radio/rig.rs`): per-slice filter, RX / TX antenna (as indices
      into `ant_list` / `tx_ant_list`), AGC, NR / NB / ANF / WNB on and
      level, from the slice status lines, plus `transmit` rfpower /
      tunepower / max_power_level; the menu applies a change locally, then
      sends `filt`, `slice set <n> rxant= / txant= / agc_mode= / nr= /
      nr_level= ...` or `transmit set rfpower= / tunepower=`
      (`Cmd::Rig`). New knob screen `uber_menu::adjust` for the filter, the
      DSP levels and the powers; antennas and AGC use sheets. TX antenna and
      powers don't change while ON_AIR (every radio; no greying); a red
      "SPE in OPERATE" line on the power screens. **Stack:** the state went
      into .data first and took core 0 `.stack` to 17,760 B, so `Rig` now
      lives in PSRAM after the OTA buffers (`rig::init` from main.rs; a
      flash `EMPTY` answers before it); new string literals also land in
      DRAM here. `.stack` shack 17,992 B, site 19,712 B. Flashed on the main
      dial and tried by Manoj: every group opened and closed, no crash, no
      failed command. **The dial was on the 6400 over SmartLink, not the
      6600** (its saved SmartLink radio; SmartLink said the 6400 was
      In_Use, another client on it). AGC, NR and NB worked. RF and tune
      power "fluctuated" and "went back to 4 W": the transmit power is
      radio-wide, and the other client kept setting it back (each knob step
      then started from the radio's 4 W). A read-only watcher on the 6600
      (`sub tx all`) saw no change at all, which is how this was found.
      **To do on the 6600:** RF and tune power, Filter width, RX / TX
      antenna. Idea: ignore the radio's echo for ~1 s after a knob step so
      the number doesn't jump while the radio catches up.
    - **No shack values in the code** (2026-12-02; Manoj: "dont make it
      hardcoded", "never hardcode anything on the public repo"): the shack
      build's default VPN endpoint and SmartLink radio were literals in
      `settings.rs` (and the DDNS host in OWRX's "own box" check, the setup
      page's placeholders, comments, README / HANDOVER and a render
      sample). They now come from `shack.env` (`WG_ENDPOINT`, `SL_RADIO`,
      in `shack.env.example`); OWRX's own-box check uses `WG_ENDPOINT`'s
      host; docs say `<ddns-host>:<port>`, the VPN subnet and the Flex's
      address are gone. The site image was checked to carry no DDNS name.
      The old values are still in the git history (rewriting it is
      Manoj's call).
    - **Shack meters only on the LAN radio** (2026-12-02; Manoj: the SPE
      in Operate "stopped me from changing power at 6400 ... thats not
      correct", "make it spe on lan"): `meters::lp_live` / `spe_live` are
      false while `flex::other_radio()`: a Flex mode over SmartLink on a
      radio whose name isn't the one learned on the LAN
      (`smartlink::current_is_lan`). So no "SPE in OPERATE" line and no
      LP-700 / SPE power on another account radio; on the LAN or the VPN
      they count as before. Power steps: the next knob step starts from the
      value the dial last set for 1 s (`rig::HOLD`, `rf_base`), so a late
      reply doesn't make the steps jump back; the screen always shows the
      power the radio reports. A first version ignored the radio's reports
      for that second, and then showed 100 W after the amp's side had
      driven the Flex back down (Manoj: "spe - if flex sets more power,
      will drive it down, you need to just read the power value after
      setting"). The dial itself never caps the power. **How RF and tune
      power behave on the 6600 (Manoj, 2026-12-02):** "rf power should go
      back to 7w or as set in tx band settings for the radio - not client -
      this changes as per power level selected. tune power doesnt." So RF
      power returns to the radio's TX band setting (radio-wide, changes with
      the power level selected); tune power is not in those settings and
      stays where it was set. Seen in the test: a read-only watcher (`sub tx
      all`) saw rfpower 7 / tunepower 10 while the dial (Flex TRX) sent RF
      8-10 and tune 9-40, no refused command. (An earlier "per client" guess
      of mine was wrong; Manoj.) The dial logs "rig: radio says rfpower ..
      tunepower .." when its view changes (in 150f75f, not flashed yet).
    - **0.2.4: powers kept as AetherSDR keeps them; tune power still
      open** (2026-12-02 night; Manoj: "tune power is misbehaving", "dial
      should work exactly like other clients, simple"). Changes: `transmit
      band <n> ...` lines (each band's saved settings) are no longer read
      as the power now (`flex.rs`), as in AetherSDR, where they feed only
      its TX Band dialog. The 1 s hold is gone: like AetherSDR's
      `TransmitModel::setRfPower` / `setTunePower`, the value the menu sets
      is the dial's value until the radio reports another (`rig::apply`).
      With the hold, the knob's next step started again from the radio's
      older report (log: tune 25, 30, 35, 25, 30, 35 ...). The site build
      0.2.4 is on vu2cpl.com; the main dial got shack 0.2.4 over USB
      (Manoj: "yes, flash it"). After that flash the screen stayed dark
      (Manoj: "display is dead") although the firmware ran (Flex link,
      audio, taps, 171 frames in 10 s, read with `cat` on the port);
      `espflash reset` brought the screen back. `espflash monitor` hung at
      "Connecting..." the whole time, with or without `--before
      no-reset`; reading the port directly worked. Cause of the dark
      screen not known. **Spare (site build) to 0.2.4 over Wi-Fi:** the
      Firmware sheet failed twice (Manoj; the reason on the sheet was not
      read, no log then). The third try, logged over USB: downloaded and
      checked 1,974,176 B in 45 s (heap free 17,160 B before), restarted
      into ota_1 as "esp-dial 0.2.4 starting", slot state New, no second
      restart. Why the first two failed is not known; if it recurs, read
      the reason after "Update failed" or log the spare over USB.
      **Measured, cause not known:** with Manoj turning tune power on the
      dial (6600, 20 m), each set got a success reply, and the radio sent
      the *other* clients `transmit rfpower=7 tunepower=10` after each one:
      it kept 10 W. Manoj: dial and radio / AetherSDR don't match "in op
      mode". From the Mac (`probe/twoclients.py`, `freshread.py` in
      scratch, `FLEX_IP` env): `transmit set tunepower=31` with the radio
      at 30 gave `R|0|`, the sending client got no status line, a second
      client got `tunepower=30`, and a new client read 30. Other tune
      changes did take that evening (to 90, 77, 30, 10, 12, from the dial
      or AetherSDR), each reported in the long `transmit freq=...` line.
      What decides whether a tune set takes is not known. Next: Manoj to
      say whether AetherSDR's tune power sticks with the SPE in Operate;
      then compare.
    - **Each dial its own Flex client id** (2026-12-02; Manoj: both dials
      on one radio kept getting disconnected). Both sent the same fixed
      `client gui` id (`CLIENT_ID` in `flex.rs`), and the radio allows one
      GUI client per id: the second dial's connect dropped the first
      (`duplicate_client_id`, seen before when the Mac used the dial's id).
      Now `flex::client_id()` keeps the old first 24 digits and puts the
      chip's MAC (`efuse::base_mac_address`) in the last 12, so the id is
      fixed per dial and different between dials. Each dial starts from
      the radio's defaults once under its new id. **Flashed over USB the
      same night:** main dial (…40:1c) shack build, spare (…40:74) site
      build (version still 0.2.4, so the site's OTA file is unchanged).
      `tools/flex/state.py` then showed both GUI clients connected at
      once, ids ending `44bd8d6e401c` and `44bd8d6e4074`, slice 0 and
      slice 1, one each; the main dial kept the same handle from its boot,
      so it was not dropped. Both slices showed `tx=1`; what that means
      for PTT with two dials is not tried. **Released as 0.2.5** (site build on
      vu2cpl.com, `install/esp-dial-site.bin` rebuilt); the dials
      themselves run the same code under 0.2.4. The station name is still the
      same on both (`name::station()`). After resetting from a stuck
      `espflash reset` the main dial sat in download mode ("waiting for
      download"); a second `espflash reset` with nothing else holding the
      port started it.
    - **Website, brief, credit** (2026-12-02): vu2cpl.com has the ESP Dial
      card and a project page, `/projects/esp-dial/`, whose image is three
      screen renders from `tools/render` (`f1-ssb`, `u1-tune`,
      `c6-tx-barefoot`). There is no photo of the real dial yet; swap one in
      when there is. There is also a short Claude doc brief
      (claude.ai/artifact/HdhE6B4VJqWgpneXcbmpyF) and a one-page PDF for
      email, both linking the AliExpress board and the repo. The upstream
      author is credited as **Nathan M9PSY** (handle madpsy) in the README
      Credits, on the site and in the brief.
    - **Licence: GPL-3.0-or-later** (Manoj: "3 or later"): it has to be
      GPL because the dial reuses madpsy's GPL-3.0 UberSDR Dial (init
      table, pin map, UberSDR screen, menu, audio set-up). `LICENSE` (text
      from GitHub's licence API), `license` in every Cargo.toml,
      `patches/esp-rtos/LICENSE-MIT` / `LICENSE-APACHE` (from esp-hal),
      `view/src/lvfont/FONTS-LICENSE.txt` (Montserrat + Font Awesome, OFL
      1.1), README "Licence" section. AetherSDR (GPL-3.0) and M0LTE's
      esp32-knob (AGPL-3.0) gave protocol facts and pin checks only, no
      code.
    - Core 0 `.stack`: shack 18,472 B, site 20,176 B.
    - **GitHub repo recreated** (Manoj deleted the old one; checked first:
      no tags, releases, issues, PRs, forks, hooks, keys or secrets):
      `vu2cpl/esp-rs` private again with the clean history; old commit
      hashes now give "No commit found". Making it public is Manoj's call.
    - **vu2cpl.com cleaned** (Manoj: "Yes, clean them"): the old
      `knob-dial/` images (site 0.2.1 / 0.2.2 held the UberSDR default,
      shack 0.2.2 all shack addresses) were removed from vu2cpl.github.io
      and its whole history (filter-repo, force-pushed). The clean site
      0.2.3 is published at `vu2cpl.com/esp-dial/site.json`. The shack
      build is no longer published (it carries `shack.env`'s addresses);
      the main dial gets updates over USB or `install.py --ota`. GitHub
      still opens the three old release commits there by hash until
      GitHub Support purges them.
  - **2026-12-12: music player from the microSD card (flashed to the spare,
    works; main dial not flashed).** Manoj asked for a multimedia player
    (USB OTG was discussed first and set aside: host mode takes the USB
    port away from the log, flashing and UberSDR's Web Serial, and it is
    not known whether the board can power a stick; the microSD slot is
    already on the board). Menu → **Music player** (top list, after Mic
    test): the track's name, its place ("3 of 12"), a progress bar with
    elapsed / length, previous / play-pause / next, and the volume, which
    the knob sets. A tap on the name opens the track list (a roller, PLAY);
    with no card or no music, a tap there reads the card again. Music keeps
    playing after the menu closes; the menu row then says "playing: …".
    - **Card:** SPI mode on SPI3 (CLK 39, CMD = MOSI 38, D0 = MISO 40,
      D3 = CS 47; D1 41 and D2 48 held up), `embedded-sdmmc` 0.10, FAT16 /
      FAT32 with long names (not exFAT: a card over 32 GB must be formatted
      FAT32). 400 kHz to start, then 20 MHz. esp-hal has no SDMMC host
      driver, so the board's 4-bit wiring is used as SPI. Files: the
      `MUSIC` folder if there is one, else the top folder; `.mp3` and
      16-bit `.wav`; macOS `._` files skipped; sorted by name; 256 at most.
      The list is read when the player opens with nothing in hand.
    - **Decoder:** minimp3 in C (`third_party/minimp3`, CC0, Layer III, no
      SIMD), built by `build.rs` like Opus. The pure-Rust port
      `nanomp3-core` 0.2 stopped the Xtensa LLVM backend ("Cannot select:
      i32 = Constant<4608>" in `mp3dec_decode_frame`, f32 and i16 output
      both). minimp3 keeps a 16,236-byte scratch on the stack: patched
      (`ESP DIAL PATCH`) to use a PSRAM buffer. Sizes checked with the
      Xtensa gcc: scratch 16,236 B (buffer 20 KB), `mp3dec_t` 6,668 B (same
      as the Rust mirror; `media::run` checks both at start). All the
      player's memory (~110 KB: decoder, 16 KB input, two track lists and
      the card driver's block cache) is in PSRAM after the Radio settings.
      Core 0 `.stack`: 17,992 B at HEAD before the player, 17,016 B with it
      (shack build). App image 2.07 MB of the 8 MB slot.
    - **Sound:** stereo is mixed to mono, a 10 kHz low-pass (the output
      runs at 24 kHz), then the speaker's ring through new `audio::media_*`
      calls, kept ~450 ms ahead (below the 500 ms where the output speeds
      up). While music plays it has the speaker: the radio's audio is
      dropped (its rate changes are kept) and comes back on pause or stop.
      PTT pauses the music. Volume is the player's own (default 50 %, not
      saved). A pause drops the ~0.45 s that was queued.
    - **Not known until tried on the board:** that the card starts in SPI
      mode on these pins (embedded-sdmmc sends its wake-up clocks with CS
      low, which most cards accept); decode load on core 0 next to Wi-Fi
      and a radio link; how long "no card" blocks core 0 (5 tries).
    - **On the spare (…40:74, site build, USB, 2026-12-12):** its 503 MB
      card (FAT, Manoj's own files) gave "21 tracks in MUSIC", long and
      Chinese names read; play and Next through ten tracks, ID3 tags up to
      280 KB skipped. Ran with Flex TRX connected (its audio decoded and
      dropped meanwhile). Output buffer 420-440 ms while playing, 0
      underruns in a steady track; 1-5 per 10 s only while tracks were
      being skipped (each start fills again). Card start-up in SPI mode
      worked first time. Not yet checked: the sound by ear in the log,
      pause / resume, PTT pause, no-card, a whole track to its end.
    - Renders: `tools/render` `m60`-`m64` (playing, paused, no card, track
      list, the menu row).
  - **2026-12-01 evening, v0.2.2: Firmware sheet goes straight to the
    answer; installer fixes; spare dial tested (Manoj: "firmware check ui
    is not intuitive"):** tapping menu **Firmware** now runs the check
    itself (`ota::check()` sets Checking at once) and the sheet title
    comes from `ota::title()`: "Checking...", "Install X?" (Cancel /
    Install), "X is the latest" (Close), "None online" / "Update failed"
    (Close / Try again). Install and Try again keep the sheet up, so it
    shows "Downloading N%" and "Restarting...". Renders m42-m46.
    `confirm_task` takes its partition-table buffer before the 30 s wait
    (retries if the heap is short). **Spare dial (44:bd:8d:6e:40:74)**
    installed with `install.py` (site 0.2.0), then the menu downloaded
    0.2.1 from vu2cpl.com: 1,938,944 B written and checked in 39-56 s,
    "confirmed: true". One earlier rollback was my fault: `espflash
    board-info` reset it within 30 s of the new start. The spare's Wi-Fi
    reads about 8 dB better than the main dial's. **Installer:** it reads
    the chip MAC and asks "Is this the dial to program?" before writing
    (it had picked AetherSDR's usbmodem13101); LP-700 / SPE prompts now
    say "add :port if not 8089/8888" (a blank was refused while the
    prompt said blank = default); Flex TRX is the default start mode.
    **0.2.2 release:** version bumped; `release.sh site` wrote
    esp-dial-site-0.2.2.bin (1,939,408 B) + site.json into the
    vu2cpl.github.io clone. **Published** (Manoj: "Yes, publish 0.2.2";
    vu2cpl.github.io 2ca841e): served with Content-Length 1,939,408,
    SHA-256 identical. The spare installed it from the new sheet (Manoj);
    its setup page reports "0.2.2 site build", Flex audio 0 lost, Wi-Fi
    -66 dBm. Main dial (shack build, <dial-ip>) got 0.2.2 by
    `install.py --ota` (1,959,072 B), stayed up past 30 s, settings kept;
    then Manoj chose "Publish shack too": shack.json + esp-dial-shack-0.2.2.bin
    (vu2cpl.github.io 7e3fc8e, SHA-256 identical online). The shack image
    holds no secrets (keys and tokens are only in the dial's settings) but
    does hold shack LAN addresses and <ddns-host>:<port>. Core 0
    `.stack`: shack 18,544 B, site 20,264 B.
  - **2026-12-01, TX screen: back to RX at once, LED ring, SPE words,
    meter addresses (flashed; Manoj: "works" for the TX/RX switch):**
    Manoj: "tx screen is shown for a longer time than its tx ... the
    moment we stop tx, is it not supposed to go back to rx?" The screen
    held 3 s after the last sign of TX, and the LP-700's `power_peak_w`
    stayed above 2 W after unkey, restarting the 3 s. Now both Flex modes
    send `sub tx all` and the TX screen follows the radio's `interlock
    state=` alone (`flex::TX_KNOWN`, `ON_AIR`; `ui::tx_check`). TCI and
    UberSDR modes still use the meters, hold 0.8 s (`meters::HOLD`). Trade-
    off: on the Flex link a transmission from another rig through the
    LP-700 / SPE does not bring the screen up (ask Manoj if he uses one).
    **LED ring during TX** (`ui::tx_ring`): peak-hold power round the
    ring in the arc's colours on the arc's scale; all red on an LP-700
    alarm, SWR >= 2.0 or an SPE error; solid red during the dial's own
    TALK; dim red with no LP-700 link. Not rendered; Manoj's verdict on
    the ring itself is open.
    **SPE warnings:** spe-remote already sends the manual's words
    (`WARNING_MAP` / `ERROR_MAP` in its `spe/protocol.py`); one (27
    letters) was cut off. `meters::spe_words` shortens them ("SPE:
    antenna SWR", "SPE: ATU bypassed"); errors on a red bar, warnings on
    a grey one (`Spe::err`). Render samples t5 / t6.
    **Meter addresses:** settings `lp700_host`, `spe_host` (`a.b.c.d` or
    `a.b.c.d:port`, blank = <meters-host>:8089 / :8888), on the settings
    page under "TX screen meters", read at each connect. Core 0's
    `.stack` 19.3 -> 19.0 KB.
    **Dial menu: LP-700 meter / SPE amp On / Off** (rows after Haptics,
    every mode; settings `lp700_on`, `spe_on`, default on; `meters::LP_ON`
    / `SPE_ON` set by `Ui::apply`). Off closes that feed, it doesn't
    reconnect, and its part of the TX screen goes (`Tx::lp_off` hides "no
    LP-700 link"). Render `m21`, `m22`. Flashed; Manoj: "all looks good"
    (the switches themselves not yet tried). That boot's log showed the
    LAN unreachable (meters reset, HA and DNS failed, VPN slow) and the
    Mac could not ping the dial, yet the dial held its Flex session and
    showed "Flex TRX slice C": cause not found; its `wifi_pick` is still
    the hotspot `<phone-hotspot>`.
    **ZOOM page (Flex TRX; flashed, Manoj: "both work"):** he asked why
    there was no zoom "like uber". Page bar is now TUNE VOL ZOOM BAND MODE
    HA (six pills: `BTN_W` 46, pitch 48, x0 37 in `ha_view`; ZOOM indigo,
    greyed in Flex Controller by `bottom_with(.., zoom_ok, ..)`). The knob
    steps `flex_view::SPANS` 12..384 kHz (stops at the ends), ring shows
    the position. **Saved** (Manoj's ask, flashed, "works"): setting
    `pan_span` (Hz, default 48 000), written by `shared::update_soon` 2 s
    after the last ZOOM click (`Ui::zoom_save_at`, `ZOOM_SAVE`), loaded in
    `Ui::with_settings`; a span no longer offered falls back to 48 kHz. `flexaudio::
    PAN_WANT_SPAN` goes out with the centre in `display pan set`;
    `PAN_WAKE` wakes the session at once. **Radio fact:** `display pan set
    ... bandwidth= / center=` answers R|0 but sends NO status line with
    the new values (the radio's limits: min_bw 0.00123, max_bw 14.7456
    MHz). So the dial now stores `PAN_SPAN` / `PAN_CENTER` itself when it
    sends them. This was also why **the panadapter never re-centred while
    tuning** (Manoj: "if you go out of the current range, cant see the
    tuning bar"), there since 2026-11-26: the picture kept the first
    centre. A re-centre held back by the 100 ms spacing now goes out on a
    110 ms tick, not the 2 s one. That boot the VPN (setting Always) did
    not come up and Flex connected directly.
    **Tap to tune (flashed, Manoj: "works"):** Flex TRX, every page but
    HA, picture behind (Background not Off), not locked or in TX: a tap
    in `TAP_TUNE_Y` (150..210: the scale and top of the waterfall, down
    to the step note; taps there did nothing before; TALK and the lock
    are checked first) tunes to `Waterfall::hz_of(x)` (the picture's own
    mapping, inverse of `x_of`), rounded to 100 Hz at spans >= 48 kHz,
    else 10 Hz. Logged as `ui: tap x -> Hz`. The Background-Off strip
    takes no taps (it overlaps TALK).
    Same day: an orphan 40 m slice (slice 3, 7.1475, gone client) removed
    with `tools/flex/cleanup.py`. A TALK tap 20 s after a boot keyed the
    radio (Manoj's, testing).
    **Disconnect and the Sleep fix (2026-12-01, flashed; Flex TRX and
    Receiver tested, Manoj: "slice gone and audio came back"):** it began with UberSDR
    showing a listener on 3518.830 kHz that Manoj took for the dial: it was
    rx-hub on the Mac (now has its own idle time-out, rx-hub `771daa3`).
    A knob-idle time-out for the dial was turned down (Manoj: "what if i
    dont touch the dial, but i am listening?"). Instead:
    - Menu row **Disconnect** (Receiver and Flex TRX, after the switch
      rows; value "free the slot" / "free the slice", pill FREE) calls
      `radio::release(true)`. `audio::wanted()` then returns None, so the
      audio WebSocket closes with a close frame and Receiver mode's
      spectrum link (same session) ends with it. The Flex session returns
      `End::Mode` and, in TRX, first sends `stream remove` (RX and TX),
      `slice remove` for our slices, `display panafall remove` for ours and
      `display pan remove` for `pan_id`, waits 400 ms, then leaves; the run
      loop stays off the radio while released. The radio keeps a GUI
      client's slice and panafall under its client id after a plain
      disconnect, hence the explicit removals. The next session makes new
      ones (first-session path): tested, no orphan or extra-panafall lines.
    - While released the screen is `uber_view::released` ("Disconnected,
      turn the knob or touch"). The first turn, tap, long press or swipe
      only clears it (`on_event`); `radio::start` (a menu mode switch)
      clears it too.
    - **Sleep bug:** `saver_tick` skipped sleep while
      `uber::state().connected`, which Receiver mode always sets, so the
      dial never slept there. Now only the Controller page counts
      (`connected && !receiver_on()`). Before deep sleep the dial now
      releases and waits 3 s, so the server / radio free the slot at once.
      Receiver-mode Disconnect tested by Manoj the same day; UberSDR's log
      shows a session's audio and spectrum WebSockets closed together
      (08:13:22 UTC, "Session destroyed" for both) and a new one on the
      same 7.134 MHz LSB 16 s later. Sleep not yet tested on the board.
    - Renders `m23`-`m26`. Flash note: `flash.sh` picked
      `/dev/cu.usbmodem13101` (AetherSDR's device) when the dial was
      unplugged; nothing was written (connect failed). Check the MAC first.
    **OWRX Receiver, audio first, boot stack (2026-12-01, flashed and
    tested; Manoj: "fm sounds fine now"):**
    - **Fifth mode, OWRX Receiver** (`start_mode` 4; chooser two over
      three, sub "OWRX"; menu title OPENWEBRX, four switch rows with
      `SWITCH3`). It is Receiver mode (`receiver::LOCAL`) plus
      `receiver::OWRX`, which makes `net::Server::current()` read the new
      setting `owrx_server` (`Server::parse_owrx`, blank =
      `net::OWRX_HOME` = `http://<ubersdr-host>:8874`). Its own saved
      tuning `owrx_hz` / `owrx_mode`; `receiver::Kept` swaps the two
      modes' tuning in RAM. Manoj first got a mixed UberSDR + OpenWebRX
      list in Uber Receiver and said "similar to uber i wanted a seperate
      owrx": separate mode it is.
    - **Protocol** (`src/radio/receiver/owrx.rs`, checked with
      `tools/owrx/probe.py` on the shack box, OWRX+ v1.2.125, and VU2OHM):
      WS `<path>/ws/`, "SERVER DE CLIENT client=openwebrx.js
      type=receiver", `connectionproperties` 12 kHz (HD 12 kHz too),
      `dspcontrol start`, tuning by `dspcontrol` params (offset from
      centre, low/high cut, squelch_level = noise floor + the dial's
      squelch). JSON has spaces after colons (own `val()` parser); config
      comes whole then as changes. FFT = type 1, IMA ADPCM reset per line,
      skip 10, /100 = dB; audio = type 2 / 4, ADPCM with `SYNC` + i16 index
      + i16 predictor + **1001** bytes (measured: SYNC every 1009 B).
      S-meter is linear power; SNR = S-meter dB - a slow floor. A listener
      tunes only within centre +/- 0.45 x samp_rate (`Rx::lim` / `view`,
      `zoom_min`); out of it the dial jumps to `start_freq` / `start_mod`.
    - **List:** `instances.rs` fetches only the mode's kind
      (`for_mode()`): OpenWebRX from `https://vu2cpl.com/owrx/list.json`
      (vu2cpl.github.io `owrx/refresh.py` + daily Action, commit `69e734b`;
      receiverbook.de is TLS 1.2 only), km by haversine from the shack,
      the closest 200 kept, no place = the receiver's address. Entries
      carry `owrx:` in `Inst::url`; `choose()` stores it without the mark.
    - **Band row** (OWRX only): the `profiles` message (`sdr|profile` ids,
      names), current = `sdr_id|profile_id` from config. Picking one sends
      `selectprofile`, allowed only on the shack box (host <ubersdr-host>
      or <ddns-host>) or when `clients` <= 1, else LOCKED. Shack box
      has 8 bands. Switching not yet tried from the dial.
    - **FM stutter:** at 24 kHz HD audio FM came to 30.4 kB/s (waterfall
      18.4 of it); on <home-wifi> at -85 dBm the dial fell behind and
      OWRX dropped it every ~30 s (`Net(Io)`; its writer gives up after a
      10 s blocked select). 12 kHz: 24.5 kB/s. After: 90 FFT lines and
      ~700 audio frames per 10 s, 0 underruns.
    - **Audio first, every receiver** (Manoj: "prioritize audio over
      waterfall on all rx s"): `audio::pressure()` = the player ran dry
      while playing in the last 20 s (dropouts only: the tunnel's normal
      1 s bursts would trip a gap rule). Then UberSDR's spectrum goes to
      `set_rate` divisor 8, the Flex TRX panadapter to `fps=2`, and OWRX
      FFT frames are read and dropped (OWRX has no listener control of
      the waterfall: checked in its `connection.py`).
    - **Boot loop and the fix:** the audio-first build panicked at boot,
      "write to the stack guard value on ProCpu" in `embassy_net::new`
      (main.rs:425). Core 0's stack is what `.bss` leaves (task futures
      live there): 15.2 KB, and boot stacks `main`'s frame (6.96 KB) on
      `embassy_net::new`'s (**8.64 KB**) plus interrupts. Moving the OWRX
      handshake buffers to `RecvMem.frame` (+1 KB) was NOT enough. Main
      held `Settings` (1.4 KB) by value plus a clone for the tasks: now
      one static copy borrowed everywhere (`st: &'static Settings`):
      main's frame 5.9 KB, `.stack` **17.6 KB**, ~3 KB spare on the boot
      path. Measure with `xtensa-esp32s3-elf-size -A` (`.stack`) and the
      `entry a1, N` of `embassy_main_task_inner_function` and
      `embassy_net::new` in `objdump -d`.
    - Also seen: the first minute after boot on <home-wifi>, heap down
      to 1.4 KB and `esp_wifi_internal_tx` error 257 (no memory), all DNS
      failing, while HA, LP-700, SPE, the VPN and Flex start together;
      it recovered on its own. A 12 KB OWRX config message is cut to the
      8 KB frame (works: centre and rate come in a later message).
    - Renders `u7`, `m6` (five choices), `m27`-`m32`.
    - **Same day, after the first test** (Manoj: "unable to change rx
      consistently. unable to see bands list"):
      - HTTPS receivers (rf.siritech.net, rxhb.hmpepca.com, …) dropped
        the link right after the 101. Cause: the stack fix had sent WS
        frames in 32-byte pieces, and their proxies reset on that.
        Reproduced from the Mac (`tools/owrx/mimic.py`): pieces = reset,
        whole frame = 96 / 252 KB in 8 s. `ws_send` now builds the frame
        in place in `frame` (PSRAM) and writes it once. Tested:
        "siritech plays too".
      - `<ddns-host>:8873` is listed as http:// and answers 308 to
        https://: `upgrade()` follows a 3xx to https:// once.
      - The Band list was opened while not connected (only Back showed):
        it now shows "No bands yet" (render `m32`). Band switching tested
        on the shack box: "bands switch works now".
      - Choosing a receiver while an HTTPS link was opening panicked
        ("memory allocation of 4096 bytes failed" in `SectorBuf::new`,
        settings save). The save's sector buffer must be internal RAM
        (the flash write turns the cache off), and a static 4 KB would
        come off core 0's stack. Now: no block -> nothing written,
        `settings::NO_MEM`, the save task retries every 2 s for a minute.
      - vu3knb.co.in stuttered ("plays now too with some stutter"): it
        sends ~22 kB/s (waterfall 8 lines/s x 4096 bins = ~16 kB/s, audio
        5.4), measured from the Mac. The dial took in ~13 kB/s with 2.5-5 s
        stalls, and OWRX queues everything for a listener in one FIFO
        (`mp_send`), so audio fell behind the waterfall. A listener cannot
        slow OWRX's waterfall (checked `connection.py`). `RecvMem::rx` (the
        TCP receive window, PSRAM) went 16 -> 32 KB, as `AudioMem::rx`
        did for UberSDR: now 20-30 kB/s, pauses mostly under 0.7 s,
        139-180 audio frames per 10 s (real time), 0-2 underruns. Manoj:
        "Sounds good". Still seen: an occasional `esp_wifi_internal_tx`
        error 257 (no memory for a Wi-Fi send).
      - Retests the same day: **Flex TRX** connected through the VPN, 8
        fps pan, RX audio 0 underruns. **Uber Receiver over the tunnel
        from home**: 1-3 underruns per 10 s, audio in 16 KB records twice a
        second with ~0.9 s gaps, core 0 delays ~40 ms. The Mac pulled the
        same audio from the tunnel at 26 kB/s with < 50 ms gaps (script
        `tools/ubersdr/uberaudio.py`; but over another uplink, 152.57.x), and
        the dial on **VU2CPL home** (LAN) had 0 underruns, 5 fps spectrum,
        core 0 ~5 ms. So: the hairpin route (home -> ubersdr.org -> home)
        is slow now, not the dial; at home use the LAN entry. **Then
        built** (Manoj: "make it pick the LAN address on home wifi"):
        with `uber_server` on `net::UBER_TUNNEL`, `net::check_home` tries
        a TCP connect to `net::HOME` (2 s, again after 60 s) before each
        audio / spectrum session, and `Server::current` returns HOME when
        it answered. No Wi-Fi names needed. The spectrum link takes the
        audio session's server (`audio::session_server`) so the two never
        split. Tested: tunnel chosen -> "home UberSDR answers on the LAN",
        no TLS, 0 underruns after the first 10 s. Core 0 `.stack` 17.4 KB
        (~2.8 KB spare at boot). Also fixed: "spectrum slowed" logged on every pass
        while the rate change waited for its 120 ms gap.
    **SmartLink probe (2026-12-01, Mac only, no firmware change):**
    `tools/flex/smartlink_probe.py` walks the chain the dial would use, with
    rx-hub's saved SmartLink sign-in (`~/projects/rx-hub/smartlink.token`;
    a rotated refresh token is written back, it was not rotated). Results
    against the 6600 (public IP withheld,
    manual forward 4994 TLS / 4993 UDP; the account also lists 6600M and
    6400):
      - Auth0 `frtest.auth0.com` and `smartlink.flexradio.com:443` both
        speak TLS 1.3 (`TLS_AES_128_GCM_SHA256` on SmartLink): the dial's
        embedded-tls can do both.
      - **The radio's port 4994 is TLS 1.2 only** (TLS 1.3 gets a handshake
        failure alert). RSA certificate; it takes ECDHE-RSA-CHACHA20-POLY1305
        by choice and ECDHE-RSA-AES256-GCM-SHA384 when only AES-GCM is
        offered. Handshake ~2 s from the Mac. So the dial needs a **TLS 1.2
        client** for the radio link (esp-mbedtls or similar), on top of the
        heap two TLS links already use (~22-35 KB free).
      - The port refuses every handshake until the SmartLink server has
        announced the client (`application connect`): it can't be tested
        with `openssl s_client` alone.
      - After `wan validate` the radio sends `V1.4.0.0`, `H<handle>` and its
        status; `ping` from an unregistered client gets `R1|50000021`.
        Nothing of the probe stays on the radio (checked with `state.py`
        while the dial was connected; the dial was not disturbed).
    **SmartLink in the dial (2026-12-01, FLASHED; Flex TRX to the 6400 over
    SmartLink works, Manoj confirmed "connected"):**
      - `src/tls12.rs`: a small TLS 1.2 client written for the radio's port
        (embedded-tls is TLS 1.3 only). ECDHE-RSA with ChaCha20-Poly1305
        (the radio's choice) or AES-128-GCM, X25519 or P-256 (the radio
        picks P-256, "group 23"), PRF SHA-256, no certificate check (as
        FlexLib). Reader and Writer are separate halves; `read` is safe to
        drop part-way (it sits in a `select`). Records up to 16 KB + 2 KB
        (`MAX_RECORD`), buffers in the PSRAM `LinkMem`.
      - `tools/tls12test/`: the same file built for the Mac. Plain HTTPS GET
        against any TLS 1.2 server, or, given a handle from
        `smartlink_probe.py --run`, the radio link itself (`wan`, `gui`,
        `state` modes, a test client id, never the dial's).
      - `src/smartlink.rs`: Auth0 refresh token -> id token (HTTP/1.0 over
        embedded-tls), the SmartLink server (`application register`, `radio
        list`, `application connect serial=... hole_punch_port=...`, `radio
        connect_ready handle=...`). One sign-in at a time (BUSY lock); the
        radio list lives on the heap (at most 4). A rotated refresh token is
        saved to settings. The radio link stays up after the server link
        closes.
      - `flex.rs`: paths Direct / VPN / SmartLink. On SmartLink the dial
        opens TLS 1.2 to the radio's public port 4994 and sends
        **`C0|wan validate handle=...` (numbered: a bare one makes the radio
        refuse every later command with 0x50000021)**. **The handle is 67
        characters**: it was cut to 24 at first and the radio closed the
        link ("TLS write: Io"); now `String<128>`, line `String<160>`. No
        `client udpport` on WAN: `flexaudio.rs` sends `client udp_register
        handle=0x...` to the radio's public UDP port 4993 every 200 ms until
        packets arrive, then every 5 s. Top line `Flex SL <radio>`.
      - Settings: `sl_mode` (Off / Auto default / Always), `sl_token` (the
        refresh token, shared with rx-hub: `~/projects/rx-hub/smartlink.token`;
        never shown back, `none` clears it), `sl_radio` (default `6600`).
        Settings page fieldset "SmartLink"; Manoj pasted the token himself.
        **Auto** tries the LAN / VPN first, **but counts as Always when the
        chosen radio is not the one on the LAN** (the LAN radio's nickname
        is learnt from its status). Dial menu (Flex screens): rows
        "SmartLink" (Off / Auto / Always) and "SmartLink radio" (the
        account's radios as a roller, the one in use marked; picking one
        reconnects). Renders m33-m37.
      - Tested: 6400 at <public IP>: signed in 0.7 s, server 0.9 s, TLS 1.2
        up in 1.8-2.5 s, ~1,880 audio packets / 10 s, panadapter on. With
        the VPN off and on: the VPN was not the cause of the first failures
        (the numbering and handle length were). Core 0 `.stack` 17.58 KB;
        second heap 47 KB; `SlMem` in PSRAM.
      - **The 6400 and 6600M may be other people's radios: no TALK on
        them.**
    **SmartLink crashes and freezes fixed (2026-12-01 evening, FLASHED;
    Manoj switched 6600 -> 6400 -> 6600 -> 6400 over SmartLink, all worked):**
    three causes, each seen in the log:
      - **Heap panic on a radio switch** ("memory allocation of 3288 bytes
        failed" boxing `smart()`): opening the SmartLink radio list signed in
        again while connected (two TLS 1.3 links, ~20 KB), and the settings
        save wanted 4 KB at the same time. Now the list is fetched only when
        none is known (the session's sign-in fills it); `smartlink::heap_room`
        makes the link wait for 10 KB and the list for 26 KB, failing softly
        ("low memory") instead of panicking.
      - **Wi-Fi short of heap during a sign-in** (`esp_wifi_internal_tx`
        error 257, "server unreachable", once 2 KB free): while `BUSY` (a
        sign-in) is held, Home Assistant waits and the LP-700 / SPE feeds
        count as paused (closed); the sign-in waits up to 3 s for 26 KB.
        Sign-in 11.6 s -> 0.7-0.9 s; TLS 1.2 up with 33.9 KB free.
      - **UI core stack overflow** (`Detected a write to the stack guard
        value on AppCpu`, as the Flex panadapter started; the silent freezes
        fit an overflow that missed the guard). `ha::STATE` (7.2 KB) moved
        from DRAM to PSRAM (`ha::init`, placed after the UI's HA copy; the
        waterfall areas start after it), the UI stack 20 -> 24 KB, and core
        0's `.stack` 17.5 -> **20.6 KB**.
      - Also seen: the 6600 over SmartLink from home goes out and back in
        through the shack's public address; before the heap fix its replies
        crawled (the dial made extra slices: all four were in use once). At
        home leave SmartLink on Auto (the LAN is used for the 6600).
      - HA is now polled only while an HA page is on screen (Manoj asked);
        off the page, none (was every 30 s).
      - **One slice:** the dial removes extra slices its own client holds
        (keeps the active one), creates one only after the radio has
        answered `slice list` and sent a status for each slice, and its
        orphan-slice sweep (owner no longer connected) waits for the same.
        Each connect attempt waits for Wi-Fi first (before, Auto failed the
        LAN with NoRoute at boot and went to SmartLink for the 6600).
        Tested: LAN to the 6600, orphan slice 3 removed, one slice left.
      - **Audio drops on the LAN are the Wi-Fi, not the firmware:** b166b52
        (before today) flashed for comparison dropped the same way
        (1,025-1,347 audio packets / 10 s and 5-8 underruns, against
        1,074-1,425 and 5-7 today; ~1,880 when all arrive). The channel 7 AP
        (<ap-1>) also refused joins ("AuthenticationExpired").
        Open: RSSI in the 10 s log line; check the AP in UniFi.
      - **HA's socket buffers in PSRAM** (2 KB rx, 4.6 KB tx, 2 KB service
        reply, in its `MEM_BYTES` area after the body): the HA task went
        10,280 -> 1,624 B of DRAM; the second heap 47 -> **55 KB**; core 0
        `.stack` 21.08 KB. Manoj: HA page works, values in ~2 s.
      - **RSSI on the 10 s audio line** ("Wi-Fi -68 dBm (lowest -70)"): on
        the LAN to the 6600 the signal held -66..-70 dBm while 1,137-1,581 of
        ~1,880 packets / 10 s arrived, so the loss is not the signal. The
        6400 over SmartLink gave ~1,870 on the same Wi-Fi; the 6600 lost
        packets on both its LAN and SmartLink paths: suspect the 6600 side
        (its link, the inter-VLAN gateway, load). Next: `tools/flex/gui.py`
        on the Mac to count the 6600's audio there. Logging is not the
        cause (~5 lines / 10 s, <= ~1 ms each).
      - The 6400 drops audio for the first ~20 s (underruns; the dial drops
        the panadapter to 2 fps), then ~1,870 packets / 10 s with none.
      - Dial menu -> Wi-Fi was still on Manoj's phone hotspot `<phone-hotspot>` from
        the 2026-11-27 test: set back to Auto (each boot tried it first).
      - **Join names the strongest AP (BSSID + channel):** with the name
        only, the driver joined the -90 dBm channel 3 AP (<ap-2>)
        while the channel 7 AP (<ap-1>) was heard at -55..-66,
        several times. `scan_nets` keeps the strongest AP per name
        (`BEST_AP`); `wifi_task` scans before every join, even with one
        network saved; `pick_net` pins that AP's BSSID and channel in even
        rounds through the saved networks and leaves the choice to the
        driver in odd rounds, because the channel 7 AP refused the dial
        ("AuthenticationExpired") for minutes after the no-Bluetooth test
        build. Log: "wifi: joining <home-wifi> at [<ap-1>]
        ch 7 (-68 dBm)". Tested: first try, IP <dial-ip>, Flex audio
        1,591-1,719 of ~1,875 packets / 10 s at -62..-70 dBm (still some
        loss).
      - **Pinned 3 rounds in 4, and a rejoin when no IP comes in 20 s:**
        the driver's own pick was again the -90 dBm channel 3 AP, which gave
        no address and kept the dial there for good. Now the strongest AP is
        pinned in three rounds through the saved networks out of four, and a
        join with no IP after 20 s disconnects and counts as a failed try
        ("wifi: no IP in 20 s from ..., joining again").
      - **DHCP hostname `esp-dial`** (Manoj asked for "Esp dial"; a hostname
        has no spaces): UniFi had listed the dial as an Apple laptop.
        Needs embassy-net's `dhcpv4-hostname` feature.
      - **Bluetooth must keep advertising (tried, reverted):** Manoj asked
        why Bluetooth runs at all in Flex / OWRX. Three builds with it idle
        (BLE not started; BLE started but advertising only in the UberSDR
        page mode, twice) joined Wi-Fi, got an IP, then reached nothing:
        Flex connect TimedOut, SPE / LP-700 ConnectionReset, no DNS, and the
        dial stopped answering HTTP; once Flex connected but no audio came.
        The Mac on the same VLAN reached all of them. The same build with
        advertising on in every mode: Flex at once, audio 1,522-1,742 /
        10 s at -57..-60 dBm. Cause not understood (coexistence with an idle
        controller?). So advertising did not cause the drops either; the
        remaining loss (~10%) is still open.
      - **Flex receive audio is Opus now (FLASHED, works):** Manoj: the
        uncompressed stream "still breaks" and gap filling "is not a
        solution, we can try opus". The 6600 with `compression=opus`
        (measured on the Mac, test id): 100 packets/s of 94 B (~66 B Opus,
        24 kHz stereo, 10 ms), ~9.7 kB/s, class 0x8005, against 187.5/s and
        ~197 kB/s. libopus 1.6.1 is vendored in `third_party/opus` (from the
        opusic-sys crate's copy, BSD) and built by `build.rs` with the `cc`
        crate and `xtensa-esp32s3-elf-gcc`: fixed point, NONTHREADSAFE_
        PSEUDOSTACK (24 KB scratch), no malloc (`opus_esp.h` overrides
        opus_alloc*; the scratch comes from `opus_esp_scratch` in
        flexaudio.rs). Decoder state (18,340 B for mono) and scratch sit in
        `FlexMem` (PSRAM). Decoded to mono at 24 kHz; a gap in the 4-bit
        packet count (up to 3) gets Opus's own concealment. Decoder stack
        chain ~3 KB (`-fstack-usage`), core 0 `.stack` 20,624 B. Result on
        the dial at -56..-60 dBm: ~1,003 packets / 10 s, **0 lost, 0
        underruns**, buffer 210-300 ms. Cost: the slowest decode is 6-7 ms
        per 10 ms packet on core 0 (state and scratch in PSRAM, -O2): open
        item, watch core 0's task delay; options: state in internal RAM,
        -O3, or decode on core 1.
      - **Transmit is Opus too (FLASHED, keyed the 6600):** `stream create
        type=remote_audio_tx compression=opus` replaces `dax_tx` (both
        places in flex.rs); for each transmission `mic input PC`, then the
        previous `mic_selection` back (`restore_mic`, also on the early
        exits that unkey); `transmit set dax=1` is gone. Packets as
        AetherSDR builds them: class 0x8005, ext data with stream id, TSI 3,
        TSF 1, no trailer, no count, zero timestamps, unpadded, size field
        in words rounded up. Encoder: libopus `opus_encoder_init` in
        `FlexMem` (15,228 B), VOIP, 32 kbps, voice, **effort 1, fed the mic's
        own 10 ms 16 kHz blocks** (mono; the radio's 24 kHz decoder plays
        them). First try resampled to 24 kHz at effort 3: encodes up to
        17 ms per 10 ms frame, 170-173 of 200 packets / 2 s, the mic queue
        dropped ~14%. Now: **200 of 200 per 2 s, 0 dropped**, slowest
        encode 8.5-10.7 ms, sends <= 1.3 ms. Pseudostack raised to 48 KB
        (decoder and encoder share it). Core 0 `.stack` 20,440 B.
        The Wi-Fi signal falls from -60 to -78..-84 dBm during a
        transmission: Manoj says it is mostly his hand on the dial (TALK),
        which shadows the antenna (as the README warns), not the 6600's RF. Fixed in passing: the decoder's "bad"
        count shared a name with the transmit failure count. **On the air
        (2026-12-01):** recorded on UberSDR at 7.100 LSB with a Mac script
        (the dial's own UberSDR session: POST /connection, /ws pcm-zstd):
        ~5 s of speech, no gaps or zero runs in 20 ms steps; Manoj: "Sounds
        clean". The UberSDR AGC dips at key-up and recovers after unkey (the
        receive antenna is in the shack), not the dial.
      - **The 6400 over SmartLink with Opus (2026-12-01):** from a restart:
        signed in 874 ms, radio ready 4.8 s, TLS 1.2 up 2.7 s; audio
        playing with **0 underruns from the first 10 s on** (the dropouts in
        the first ~20 s are gone), 999-1,008 packets / 10 s, 1 lost in 70 s,
        slowest decode 6-9 ms, Wi-Fi -64 dBm.
      - **Yield after each Opus decode:** core 0's worst task delay was
        33-45 ms with Opus (0.7 ms before): a burst of queued packets came
        back from recv_from without waiting and was decoded back to back.
        `yield_now()` after each decode: worst delay 11-13 ms, audio still
        ~1,003 packets / 10 s, 0 lost, 0 underruns. Manoj: "much better".
      - **Serial monitor gotcha:** `espflash monitor --no-reset` printed
        nothing and left the dial in the bootloader ("Connecting..."): that
        was the "frozen" dial after the Bluetooth test and a "crash" Manoj
        saw. Use the plain monitor (it restarts the dial) or flash with
        `--monitor`.
      - **Site build and installer (2026-12-01, built, dry-run tested;
        not yet flashed):** Manoj wants to program a dial "at a new place
        with nothing and from scratch", from Mac, Windows and Linux, with
        HA removed, WireGuard kept, and the LP-500/700 and SPE meters
        optional "just like the pi rebuild script". Cargo feature `site`
        (`esp_dial::SITE`): no `ha_task`, HA pill greyed and its taps
        ignored, no HA fieldset on the setup page; WireGuard endpoint and
        SmartLink radio default blank (blank `sl_radio` = the account's
        first radio); `lp700_on` / `spe_on` default off and the setup page
        has their checkboxes (saved only in the site build; the shack's
        are in the menu); site wording without shack IPs on the page.
        Still a shack fallback in code: a blank UberSDR / OpenWebRX server
        or meter host falls back to the shack's address (`net.rs` HOME /
        OWRX_HOME, `meters.rs` LP700 / SPE), so a site picks a receiver on
        the dial. Core 0 `.stack`: shack 20,440 B, site 22,160 B.
        `install/install.py` (stdlib + esptool): detect and confirm the
        platform, install esptool (brew / pip --user /
        --break-system-packages, else prints the command), ask the
        questions, port from a list (Espressif USB first), optional full
        erase, then one `write-flash` of `esp-dial-site.bin` at 0x0 and a
        settings block at 0x800000 (slot 0 `KD2` seq 1 + zlib CRC-32, slot 1
        erased). `--settings-only`, `--smartlink` (Auth0 password-realm
        sign-in, the password typed by the user and never stored),
        `--save`. Verified: the block's CRC equals the firmware's bitwise
        CRC-32 and the text parses as `KD1`. `install/make-image.sh`
        rebuilds the merged image (`espflash save-image --merge
        --skip-padding`, 1.9 MB). Next: Manoj tests it on the spare dial.
      - **Firmware updates over Wi-Fi (2026-12-01, v0.2.0, FLASHED to
        ...40:1c, tested):** Manoj asked for OTA, push plus an online check.
        `partitions.csv`: nvs 0x9000/0x4000, **otadata 0xd000**, phy_init,
        **ota_0 0x10000 and ota_1 0x810000** (0x7F0000 each), dialcfg stays
        at 0x800000 (settings kept). `src/ota.rs`: `Writer` writes the
        spare slot sector by sector through `shared::with_flash` (core 0,
        4 KB internal buffer), checks the head (0xE9, chip id 9, app
        descriptor 0xABCD5432, `hash_appended`, project name `esp-dial` /
        `esp-dial-site`: main.rs `esp_app_desc!` sets it per build), the
        image's SHA-256 on arrival and read back, then
        `activate_next_partition` + state New. Rollback in the app
        (espflash's bootloader has none): `boot_check` turns New into
        PendingVerify, finds PendingVerify = restarted too early -> Invalid
        and the other slot; `confirm_task` sets Valid after 30 s (spawned
        in setup mode too). Push: `POST /update` in `portal.rs` (before any
        text handling: the body is binary), the page's Firmware box (JS
        cuts a merged image to its app part), `install.py --ota IP`.
        Online: menu row **Firmware** (after Wi-Fi) -> sheet Check /
        Install; `ota::run` fetches `vu2cpl.com/esp-dial/<site|shack>.json`
        (version, path, size) with `net::Conn` (TLS not verified) and
        downloads the image; `instances::make_room` holds the receiver's
        links for heap as a list fetch does. `install/release.sh` writes
        image + manifest to the vu2cpl.github.io clone (commits nothing;
        nothing published yet). USB flashes now pass
        `--target-app-partition ota_0 --erase-parts otadata` (flash.sh,
        .cargo runner) so they start what they wrote.
        **Tests on the dial:** USB flash -> Ota0 Valid. First push failed
        "no memory": the 3 KB partition-table buffer for the switch came
        off the internal heap at the end (~37 KB free, fragmented); now
        taken at the start. Push: 1,958,672 B written and checked in
        91-103 s (~20 KB/s: an erase per 4 KB sector, interrupts off each
        time), restarted into Ota1 state New. A reset 12 s after that start
        rolled back to Ota0 (as designed); a second push stayed up and
        logged "confirmed: true". The menu's Check reached vu2cpl.com
        and showed "0.2.0, none online" (404, nothing published; Manoj
        confirmed on the dial). **Published 2026-12-01 (Manoj: "publish
        0.2.1"):** site build 0.2.1 at vu2cpl.com/esp-dial/site.json and
        esp-dial-site-0.2.1.bin (vu2cpl.github.io 31b1091; served with
        Content-Length, SHA-256 identical). Only the site build is
        published; shack.json is 404 (the shack build carries shack
        addresses), so the main dial still says "none online".
        `install/esp-dial-site.bin` stays 0.2.0 on purpose: a spare dial
        installed from it should offer 0.2.1 under Firmware, Check, which
        tests the download. Not yet tried: that download. Core 0 `.stack`: shack 18,552 B, site
        20,272 B. Gotcha: `kill %1` on `(stty; cat port) &` leaves `cat`
        holding the port and the next espflash hangs at Connecting; use a
        script that kills cat's own PID.
  - **2026-11-26 night, WireGuard client (FLASHED 2026-11-26; the tunnel
    came up at home with Manoj's keys, Flex audio ran through it; not yet
    tried away from home):** `src/wg/proto.rs` = initiator side of
    Noise_IKpsk2 + transport (RustCrypto chacha20poly1305 / x25519-dalek /
    blake2 / hmac SimpleHmac<Blake2s256>), 64-packet replay window;
    **verified on the Mac against boringtun 0.7** (`tools/wgtest`: handshake
    with and without PSK, 1-1392 B both ways, replay and damage refused).
    `src/wg/mod.rs`: `TunDev` (embassy-net-driver, Medium::Ip, MTU 1420,
    8-packet queues each way in PSRAM `WgMem`), a second embassy-net stack
    at the dial's tunnel address /24 with gateway .1 (`StackResources<4>`
    in PSRAM), the task: SNTP first (pool.ntp.org etc.: the handshake
    timestamp must grow across reboots), handshake (6 tries x 5 s),
    keepalive after 10 s quiet, rekey at 120 s (old session kept for
    in-flight packets), down after 35 s silent or 180 s unrekeyed; the
    `tunnel` future boxed on the heap. Settings `wg_mode` (0 off, 1 auto
    default, 2 always; off while keys are missing), `wg_addr`, `wg_key`,
    `wg_peer`, `wg_psk`, `wg_endpoint` (default: shack.env `WG_ENDPOINT`);
    setup page fieldset "VPN tunnel" (keys never echoed; PSK "none"
    clears); dial menu row "VPN tunnel" on the Flex screens (`VPN` item,
    sheet Off/Auto/Always). `flex.rs`: Auto tries direct (6 s) then the
    tunnel (15 s) alternately; `VIA_TUN`; label "Flex VPN <ip>"; session
    ends when the tunnel drops or the mode becomes Always; TRX over the
    tunnel sends `client set enforce_network_mtu=1 network_mtu=1380`
    (AetherSDR's command). `flexaudio.rs`: the UDP socket is recreated on
    the tunnel stack when `VIA_TUN` changes. `.stack` 15.9 KB (18.5 before;
    the tunnel's tables in .bss had taken it to 11.4). FORM_MAX 8192, HTTP
    request buffer 4096. **To test:** Manoj adds a peer for the dial on the
    Radio VPN in UniFi and enters its values on the setup page; then Flex
    TRX on the phone hotspot.
  - **2026-11-26 late, WireGuard on the dial: crypto speed measured
    (temporary build, flashed once, code not kept; copy in
    `claude-scratch/esp-rs/wgbench.rs.keep`):** RustCrypto no_std
    `chacha20poly1305` 0.10, `x25519-dalek` 2, `blake2` 0.10 on core 0:
    ChaCha20-Poly1305 encrypt 651 us per 1420 B packet = **2.2 MB/s**
    (decrypt costs the same; the 237 us measured was a tag mismatch
    stopping early), BLAKE2s 227 us/KB, X25519 21 ms (handshake ~85 ms,
    every 2 min). Flex TRX receive is ~200 kB/s: ~10% of core 0. The test
    task cost 1.8 KB of core 0 stack (18.5 -> 16.7 KB): the real client
    must keep its buffers in PSRAM. Manoj chose the **Radio VPN,
    <ddns-host>:<port>** (the VPN subnet, the Flex + dashboard only;
    :51820 is Admin, full access). Not built yet; needs a peer for the
    dial created in UniFi, its key entered on the setup page.
  - **2026-11-26 late, the 5 s hold never reached setup mode (fixed,
    flashed, verified on the dial):** main.rs cleared `force_setup` with
    `shared::save_settings` right at boot, deep in main's frame: the save's
    2 KB buffers plus the flash driver's 4 KB sector copy overflowed core
    0's stack ("write to the stack guard value on ProCpu", backtrace
    `Settings::save` <- main.rs:324). The crash came AFTER the cleared copy
    was written, so the dial restarted in normal mode: three holds, three
    crashes. Now setup mode spawns `save_task` and clears the flag with
    `save_soon` (the same shallow-stack path every other save uses). After
    the flash: hold -> "setup mode: AP vu2cpl-esp-dial-setup" -> "saved
    true", no crash. Lesson: never write flash from main's boot frame.
  - **2026-11-26 late, receiver list (FLASHED, WORKS: Manoj "works"):**
    First flash: the directory refused the handshake (`HandshakeFailure`):
    it signs with an **RSA** certificate and embedded-tls offers only
    ECDSA unless `TlsConfig::enable_rsa_signatures()` (now in
    `net::Conn::open`; nothing is verified either way). After that: 75
    receivers in 2.1 s with heap 28.6 KB after holding the links (the
    40 KB `HEAP_NEED` is never reached; the 3 s wait just runs out and the
    fetch still works), VU24DX and OE6ADD-1 chosen and streaming with
    spectrum, no restart. Not yet tested: the list opening by itself for
    a dead receiver; choosing home again.
    Original notes: Receiver mode's menu has a second row "Choose receiver"
    (`menu.rs`: item `RECV`, shown only in mode 2 through `order()`); it
    opens `Menu::Receivers`: Back, "VU2CPL  home" (= setting blank), the
    public receivers **closest first**, and a "Public list" row (fetching
    / tap to refresh). A row is `CALL` with free/places (or "in use" /
    "full") at its right, over "km  place". Tap = `instances::choose(url)`:
    saves `uber_server` (core 0 does the write) and reconnects both links
    without a restart. `src/radio/instances.rs` fetches
    `https://instances.ubersdr.org/api/instances?online_only=true&
    minimal=true` over `net::Conn` (TLS 1.3 AES-128-GCM OK; **HTTP/1.1
    only**, 1.0 answers 426; body chunked, 28 KB, 75 receivers), un-chunks
    and cuts it into objects as it arrives (never held whole), keeps
    `Inst` x 120 in PSRAM (`InstMem`, ~60 KB with its own `TlsMem`).
    **Closest first** needs no location setting: the directory's
    `distance` field is km from the caller's address (at home VU2CPL is
    first at 23 km; elsewhere whatever is near), and the list is sorted on
    it. **Heap:** a third TLS link is not safe with ~22 KB free, so when
    the heap is under 40 KB the audio and spectrum links are stopped for
    the fetch (`instances::hold()`, checked in `audio::wanted` and
    `receiver.rs`): the sound stops a few seconds while the list loads
    over the tunnel. **Unreachable receiver:** two short failed attempts
    in a row set `instances::OFFER` and the UI opens the list by itself
    (Back then closes the menu). List text is now clipped inside its row
    (`uber_menu::ListClip`), and a title "left\tright" puts the right
    part at the row's edge. The parser was run on the Mac against the
    real chunked reply (75 of 75 parsed, sorted, accents to plain
    letters). `.stack` 18.5 KB. Left out of v1: favourites, LAN
    discovery, typing an address (the setup page does that). Renders:
    `m13`, `m14`, `m15`, `m16`. **To test on the dial:** list loads,
    scroll with knob and finger, choose a far receiver and hear it,
    choose home again, set a dead address on the setup page and see the
    list open by itself.
  - **2026-11-26, transmit limit 180 s (flashed):** `PTT_MAX` 180 s in
    `ui.rs`, 185 s in `flex.rs` (were 60 / 65). Manoj saw a transmission
    drop back to receive and took it for a watchdog: it was the 60 s
    limit. The mic screen's "ON AIR n / 180 s" stays as it is (a "WD"
    countdown was rendered and he preferred ON AIR). He confirmed the
    dial lock on the dial: "lock tested. ptt works".
  - **2026-11-26, dial lock (flashed; approved from the render):** a
    padlock button left of TALK on the TUNE page of both Flex screens
    (`flex_view::LOCK`, `LOCK_ZONE`, `lock_button`; `Ui::locked`, RAM
    only). Locked: the knob does not tune on the TUNE page and a tap on
    the frequency does not change the step; "LOCKED" replaces the step
    text. TALK / STOP, the page bar and the VOL / BAND / MODE pages work
    as always (Manoj: "ptt should work"). The UberSDR screens keep their
    own padlock.
  - **2026-11-26, Wi-Fi signal on every screen (flashed that evening
    with his OK):** `flexaudio::RSSI` (read every 2 s
    in `wifi_task`, 0 = no Wi-Fi, signals `CHANGED` when it moves). Flex
    and HA screens: bars and dBm on the battery line (`ha_view::bottom`'s
    new `rssi` argument, `rssi_bars`, `rssi_colour`); **the IP address
    left that line while Wi-Fi is up** (both do not fit in the 172 px the
    round glass leaves there). UberSDR screens: at the end of the STEP /
    BW info line (`UberUi::rssi`; the header has no room). Colours: green
    to -70 dBm, white to -80, red below (where transmit audio broke up).
    A real transmission the same hour: 184 and 118 of 375 packets at -81
    and -85 dBm, then 372-377 once it rose to -68..-78.
  - **2026-11-26, "no rx now" after a restart:** the radio answered
    `client udpport 4993` with `500000A9 Port/IP pair already in use`: it
    still held the dial's session from before the restart. The new
    session then got no UDP at all (no audio, no panadapter) and the dial
    did not notice. Now `flex::udp_port()` picks 4993..5992 once per boot
    (from the clock) and the session sends `client udpport` again every
    2 s tick while the radio refuses it (`Conn::udp_again`). Each restart
    also leaves a dead session on the radio for a while; right after
    several restarts the radio reset the dial's connection once
    (`ConnectionReset`) and took it on the retry. Seen once at -80 dBm:
    `esp_wifi_internal_tx returned error: 257` (no TX buffer), four times.
  - **2026-11-26, TX arc:** follows the **peak hold** (cyan tick =
    average) and **ranges by itself** (`Ui::tx_check`: up at once, down
    after 3 s that fit a smaller range, kept between transmissions;
    `tx_view::scale_for` now has 750 W); the scale is shown beside PEAK
    HOLD. Manoj: "auto ranging just like lp700 and spe".
  - **2026-11-26, TX screen:** the big number is the LP-700 **peak hold**
    (highest `power_peak_w`, held 2.5 s, `PK_HOLD` in `ui.rs`), labelled
    PEAK HOLD; the small line keeps avg and the live peak (Manoj's ask).
  - How it is built: `flex.rs` in TRX sends `client gui <fixed id>`,
    `client station ESPDial`, `client udpport 4993`, subscribes, creates
    `remote_audio_rx compression=none` and `dax_tx`. `flexaudio.rs`: UDP
    4993, class 0x03E3 (28 B header, 128 stereo BE f32 frames, 24 kHz) to
    the audio ring (`audio::ext_*`); mic 16 kHz blocks (`mic::TXQ`) ->
    24 kHz -> 128-sample BE i16 packets, class 0x0123, to radio:4991.
    PTT: `hw` HoldStart/HoldEnd (350 ms steady finger), `ui.rs`
    `ptt_start/stop` (TRX, TUNE page, frequency area, voice modes only,
    60 s), `flex::PTT` -> `transmit set dax=1` if needed, `xmit 1/0`,
    65 s limit, restore dax. Mic: `mic::Agc` compressor.
  - **Radio facts found (6600, API V1.4.0.0):** a non-GUI client may
    create `dax_tx` and `dax_rx` but not `remote_audio_rx` ("Invalid
    command for this client type"); a GUI client gets a pan + waterfall
    + slice by itself; `client program X` is rejected; **`client gui
    list` registers a GUI client named "list"** (my slip: it is not a
    query); pan `fps=1` works, waterfall can't be slowed (65-130 kB/s);
    `display panafall remove <waterfall id>` removes pan + waterfall and
    keeps the slice and audio, **but that slice then outlives the client**
    (orphans filled all 4 slots; removed with `slice remove N` from a
    non-GUI client). The dial removes its own slice on leaving TRX and
    sweeps slices whose owner is not connected when it connects in TRX.
    `stream create type=dax_tx` at PTT time cost up to 2 s: made at
    session start instead.
  - **Wi-Fi findings (in order):** the driver's queues were 5 in / 3 out
    (now 32 / 16, burst 8): fixed 23 % RX loss and late status lines.
    Power saving was on by default: off now (`set_power_saving(None)`),
    uplink went 20 -> 188 pkt/s in bursts. Still stalls of ~100 ms that
    come and go. **Ruled out** by a dry-transmit A/B on the dial itself
    (no RF, `UPLINK_TEST` in `flexaudio.rs`): the mic (on/off no
    difference), Bluetooth and coex (a build without them degrades the
    same), and RF (Manoj said so; the dry run shows it too). Screen
    redraws hurt (now 2 frames/s while PTT is held; the mic no longer
    wakes the screen). Best runs are perfect (377 packets / 2 s, sends
    < 0.4 ms), so the code path can do it.
  - **Next ideas:** log RSSI (`controller.rssi()`) and the AP's channel
    during the dry test; try 11b/g only or a fixed rate; check the AP
    side (which AP, band steering); smaller audio (DAX RX "reduced"
    `client set send_reduced_bw_dax=1` = int16 mono, not yet measured);
    a jitter buffer can't fix transmit. Also still to do: panadapter /
    waterfall on the TRX screen (Manoj asked twice; pan FFT is ~4 kB/s,
    the waterfall stream is not usable alongside transmit), CW with the
    vukeyer on the dial's slice (untested).
  - **Boot stack:** writing big values into PSRAM structs from `main`
    (`DecompressorOxide::new()`, `String::new()`) put 11 + 4 KB on the
    boot stack and overflowed it ("stack guard on ProCpu" right after
    PSRAM init): zero them in place. Core 0 `.stack` 21.4 KB; the Flex
    link's 8 KB of buffers are in PSRAM now (`flex::LinkMem`).
  - Log reader: `python3 tools/logser.py <out file> <seconds>` reads the
    dial's USB log on /dev/cu.usbmodem13301 (check `lsof` first; kill it
    before flashing). `tools/ubersdr/spectest.py` is the Mac-side test of
    UberSDR's spectrum WebSocket that Receiver mode was built from (needs
    `websockets`).
  - Probe scripts (Mac, `tools/flex/`, see its README): `gui.py` (the prototype),
    `state.py` (read-only state), `cleanup.py` (remove orphan slices),
    `sink.py` (counts the dry test's packets).
- **Mic test (2026-11-25, flashed, Manoj: "much better", full 3 s):** the
  first step towards a small Flex client with TX (PTT + DAX TX from the
  dial's mic). Menu row "Mic test": level meter, Record 3 s, play back.
  `src/mic.rs`, view `uber_menu::mic_test`. What it took:
  - **The DAC moved to I2S1**; the mic is on I2S0 (only I2S0 has the
    PDM-to-PCM filter on the S3). Both can now run at once.
  - Mic = **mono, right slot**, 16 kHz, 16-bit (ESPHome config for this
    board). "Stereo" gave one 16 kHz stream read as pairs = noise.
  - **Big constant offset** (~-27 dBFS) that the hardware high-pass leaves
    in: software one-pole high-pass (~20 Hz), then x4 gain. Voice then
    peaks ~-20 dBFS, quiet room ~-46 dBFS RMS.
  - esp-hal's RX stream buffer is not a ring, and `read` sets
    `rx_eof_num` to its 12-bit max (~8 KB): the stream stopped every
    ~0.2 s for good. Fixed by writing `rx_eof_num` = 255 (one EOF per
    512 B block, as ESP-IDF) after each `read`, polling every 5 ms, and
    restarting if 100 ms pass without data (0 restarts now).
  - Playback through `audio::clip_*`: keep <= 0.4 s queued, or the player's
    catch-up (for network bursts, > 0.9 s) throws the clip away.
  - Core 0 `.stack` 23.9 KB (the mic's 4 KB DMA buffer must be internal).
  - Next (Manoj's ask): Flex client with TX: `xmit` PTT (hold-to-talk,
    time-out, unkey on link loss), DAX TX VITA-49 stream from the mic,
    Flex RX audio on the speaker; test into a dummy load, amp in STBY.
- **madpsy's dial, audio (2026-11-25):** his firmware plays audio only in
  **Receiver** mode (chosen at start-up), not in Controller mode.
- **Switch colour (2026-11-25, flashed):** HA switches (Shack and Home
  pages) are indigo `P_INDIGO` 0x818cf8 (was green), Manoj's pick from
  rendered candidates.
- **Page arrows inside the bezel (2026-11-25, flashed):** the top arrows
  sat ~189 px from the centre and the round glass cut them off. Now at
  x 90 / 270, 16 px below the title line, about 14 px inside the edge; the
  title gets up to 156 px, so LIGHTNING and READINGS fit in full.

- **Pills layout on the HA pages (2026-11-25, flashed):** Manoj's chosen
  concept, built in `view/src/ha_view.rs`: coloured pill rows (solid = on,
  dark fill + coloured outline = off), white ring on the knob's row, grey
  scroll arc on the right rim, page name 18 pt bold white between big
  arrows with page dots. The page bar (all pages, same place) is coloured
  pills. Touch: the whole top band (y < 70) turns the page and y 70..78 is
  dead space; before, aiming at the right arrow hit the top row 9/10.
  Colours after his review: no yellow, pink or orange text or fills ("looks
  dirty"); lights / BYPASS / HA page / rotator target are sky blue
  `P_SKY` 0x38bdf8 (he chose it over teal); switches green, readings blue,
  rotator cyan, ANT off red; text white, OFF grey. Palette in
  `view/src/theme.rs` (`P_*`, `pill_box`). Lightning page shows only what is
  on it (no storm sensors now: timers + manual hold). Judge on the board.

- **Names from his dashboards (2026-11-25, flashed):** Manoj: "why not
  take names from the current dashboard?". `names` in `ha_pages.local.j2` (was `src/ha_pages.j2`)
  holds the card name his own dashboards give each item (Radio: 16A Master,
  13.8V, Flex Radio, Flex PTT, Rotator, Antenna, BYPASS, Volts, Amps...;
  Home: Load 1, Load 2, Utility, Dryer, Battery; Lights: Porch,
  Living). Items no card names keep HA's name (geysers, Bedroom,
  Bedroom 2, Office, the toggle scripts, Rotator Heading). Read with
  `lovelace/config` (read-only); HA's entities are not renamed. The
  request is now ~3.2 KB: BODY and the socket tx buffer are 4608 bytes;
  core-0 stack 28.3 KB. After flashing, HA reads failed for about a
  minute (`Io("read")`), then worked: same as after earlier flashes.
  The rotator compass (`input_number.rotator_target`) is "Heading" on
  the dial (Manoj's choice); his Radio dashboard card label "Exact" was
  changed to "Rotator heading" in HA at his request (only that label;
  backup `/Volumes/HUB_NVME/claude-scratch/esp-rs/ha/radio_dashboard_backup_2026-11-25.json`).

- **HA labels dropped; pages are Manoj's list in the template (2026-11-25,
  flashed):** labels kept going round in circles (each page needed another
  HA change and his OK). `ha_pages.local.j2` (was `src/ha_pages.j2`) now holds his five pages and
  entity IDs in his order; HA only supplies names and states. The `Dial:`
  labels in HA (old and new) are no longer used; they can be deleted in HA
  whenever he likes, the dial doesn't care.
  The request is now ~2.2 KB: the socket's send buffer went 1536 -> 3072
  bytes (with 1536 every poll failed with `Connect` / `Io("write")`). Core-0
  stack left: 31.4 KB.

- **Only numbered Dial: labels are read (2026-11-25, flashed):** the old
  `Dial: Lights` / `Dial: Shack` / `Dial: Status` labels put items Manoj had
  not chosen on the dial (Upstairs, Foyer Light, Mbr 1, Monitor, FlexRadio,
  LP-700 SWR...). `ha_pages.local.j2` (was `src/ha_pages.j2`) now skips any `Dial:` label not starting
  with a digit; HA itself unchanged. The dial now has only 1 Shack and
  2 Lightning until labels for 3 Readings, 4 Lights, 5 Home (and the two
  toggle scripts on Lightning) are added, which needs his OK.
  `tools/render/src/sample_ha.txt` held his list (now made-up devices).

- **AUTO tuning step (2026-11-25, flashed):** Manoj asked for the UberSDR
  dial's speed-dependent step. UberSDR multiplies its step x2 / x4 below
  70 / 35 ms between clicks and resets after 400 ms still
  (`src/hw/input.cpp` `knob_accel`). Ours goes further: on AUTO (now the
  default, first in `STEPS`) the step itself is 10 Hz when slow and jumps
  at once to 100 Hz / 500 Hz / 1 kHz below 100 / 50 / 30 ms, 10 kHz only
  below 12 ms (Manoj: "10 khz is too coarse")
  (`AUTO_LADDER` in `src/ui.rs`); it drops one size per slower click and
  back to 10 Hz after `AUTO_IDLE` (400 ms). The scale, LED dot and glide
  use the step in use. Fixed steps keep the old x4 / x10. Not yet tried by
  hand on the board: thresholds may need tuning to how he turns.

- **HA names shown as HA has them (2026-11-25, flashed):** Manoj: "you
  cannot rename anything. you are giving misleading names". The template no
  longer drops "Shack", "(...)" or "Socket", and the parser no longer
  capitalises: every row shows `friendly_name` unchanged (non-ASCII becomes
  "-", too-long names end in ".."). Names now hold 48 characters. Lightning
  prompts title with the entity's HA name, not "Antenna" / "Bypass". Never
  rename entities in HA for the dial (he stopped a registry rename of
  `switch.radio_power` to "Flex Radio": it would show everywhere).
  **HA labels now (partial, Manoj said stop):** old `Dial: Lights`,
  `Dial: Shack`, `Dial: Status` plus new `Dial: 1 Shack` (his 6 items +
  `sensor.rotator_heading`) and `Dial: 2 Lightning` (5 items; the
  `script.antenna_toggle` / `script.bypass_toggle` it needs for ANT /
  BYPASS are **not** labelled, so those buttons don't act). Readings, Lights,
  Home labels not created. His chosen items per page are in the session of
  2026-11-25; backup of the touched labels/names:
  `/Volumes/HUB_NVME/claude-scratch/esp-rs/ha/dial_backup_2026-11-25.json`.
  **Layout:** Manoj picked the "Pills" concept (`tools/render/src/concepts.rs`,
  UberSDR-dial style: coloured pills, page bar pills, chip in the rim gap)
  and the TX screen concept (LP-700 power on the rim, SWR bar, SPE row); not
  yet in the firmware.

- **Saving was broken since the second-core change (fixed 2026-11-25):**
  esp-storage's default refuses flash writes while the other core runs
  (`OtherCoreRunning`), so saving from the LAN settings page showed "Could
  not save" and the 5 s hold did nothing. `FlashStorage` now uses
  `.multicore_auto_park()` (the other core pauses for the write). Setup-mode
  saves always worked: there the second core is never started.

## Bring-up checklist (do in order, on hardware)

1. Flash with `./flash.sh` (BOOT-button download mode the first time).
2. Log shows `PSRAM: 8192 KB`. If PSRAM is 0, the framebuffer assert fires:
   set the PSRAM mode to octal explicitly in `Psram::new` config.
3. Setup screen appears and is readable. Noise or a fading image means the
   init table or QSPI framing is wrong (`src/display.rs`). A mirrored or
   upside-down image means the MADCTL value (0x36) is wrong.
4. Hotspot `vu2cpl-esp-dial-setup` is visible. A phone gets an IP (DHCP),
   and the page opens. **Not known yet:** whether `set_config` alone starts
   the AP in esp-radio beta.1, or whether it needs an explicit start.
5. Save, reboot, joins the shack Wi-Fi, IP shows on screen.
6. Flex link: label goes "Flex slice A", frequency follows SmartSDR /
   AetherSDR, the knob tunes. Check whether tuning works **without**
   `client bind` (the default); if it doesn't, tick the bind box.
7. Touch: page bar taps land on the right button. If x or y comes out
   mirrored, flip it in `hw::touch_read`.
8. Knob direction: GPIO1 = clockwise per sources. Swap if reversed.
9. Haptic tick and LED ring (GPIO0, 13 LEDs, GRB).
10. TCI link against AetherSDR with its TCI server enabled.
11. HA pages: with an admin token saved, the top pill shows the page
    ("Lights 1/3"); tapping its halves (or HA again) changes page; the knob
    moves the highlight; a plain light toggles on one tap; a switch or
    script asks NO/YES; a dimmable light opens and the knob dims it; the
    rotator opens the compass and GO / STOP work; the Lightning page's ANT
    and BYPASS ask first. Manoj reported "works" on 2026-11-25 (old labels).

## Decisions

- **Settings via captive portal**, per the shack rule (no compile-time Wi-Fi
  secrets). The DHCP, DNS and HTTP servers are written by hand on
  `embassy-net` rather than pulling in edge-net/picoserve, to avoid
  version-matching another crate family.
- **Settings stored as `key=value` text, in two checked copies** (since
  2026-11-26, see the entry on the lost settings) in a 64 KB `dialcfg`
  partition at 0x800000 (`partitions.csv`, subtype `undefined`; espflash rejects custom
  numeric subtypes).
- **No `client bind` by default** on the Flex link: esp32-vukeyer found it
  can wedge the radio after a GUI client restarts.
- **Haptic as ERM, library 1**, as madpsy's firmware does on this board
  (M0LTE's notes say LRA; madpsy's is tested on the same colour variant).
- **Framebuffer in PSRAM** (360×360 RGB565, 253 KB, big-endian), flushed in
  32,400-byte DMA chunks at 40 MHz QSPI. PSRAM itself runs at 80 MHz.
- **Build output on HUB_NVME** during development
  (`CARGO_TARGET_DIR=/Volumes/HUB_NVME/claude-scratch/esp-rs/target`); the
  scripts use the default `target/`.

## Open items

1. Run the bring-up checklist above.
2. Choose a licence. The ST77916 init table reached this repo through
   madpsy/ubersdr_dial (GPL-3.0); GPL-3.0 is the safe choice if it ever goes
   public.
3. LED-ring brightness setting (backlight brightness done, menu).
4. Smoothness: Manoj says "not perfect". Next options: tearing-free updates
   if the panel's TE pin is wired; double buffering so drawing overlaps the
   DMA send; rolling digits.
5. Audio: UberSDR audio done (2026-11-25). Still open: the UberSDR server
   address on the settings page (fixed <ubersdr-host>:8080 in
   `src/audio.rs`, also used by Receiver mode); Flex / TCI audio if Manoj
   wants it; occasional underruns in Receiver mode to look at.
6. Setup hotspot captive-portal fix and the Wi-Fi scan list: still to test /
   do.
7. UberSDR screen: rebuilt and working over USB (2026-11-25). His menu
   and the options Manoj listed are done (2026-11-25). Still to do: drag
   pan and squelch drag (touch-move events), band/mode pickers (Receiver
   mode handles the codes already); Receiver's choice of server (madpsy's instance list); deep sleep
   not yet tried on the board (opt-in, default Never); Bluetooth works (quick tuning, whole waterfall lines); maybe faster `line()` (~12 ms) and column-clipped
   redraws for marker moves. (LP-700 / SPE addresses on the settings page,
   SPE warnings in words and the LED ring during TX: done 2026-12-01.) Idea: HA
   WebSocket push instead of polling.
8. **The freeze** (Wi-Fi task busy-waiting, see the Flex TRX entry of
   2026-11-26): find what starts it (test: run with nobody reading the
   USB log; try a newer esp-radio / esp-rtos), and test the watchdog
   again at a good signal (its first try was inconclusive).
   Manoj's next asks: try the dial over a **mobile network**, and
   whether **SmartLink** is possible. SmartLink: **done 2026-12-01** (own
   TLS 1.2 client; RX audio and panadapter from the 6400). Still open:
   try it away from home on the phone hotspot; switching radios back and
   forth works (2026-12-01); TALK over SmartLink (only on his own 6600);
   the first ~20 s of audio drops on the 6400: **resolved 2026-12-01 by
   Opus** (0 underruns from the start); the 6600's audio loss: **resolved 2026-12-01 by Opus** (0
   lost); Opus decode takes up to 6-7 ms per 10 ms packet on core 0
   (worst task delay 11-13 ms; make it cheaper); quiet the
   harmless "TLS read: ConnectionClosed" warning after Auth0 (HTTP/1.0
   close).
   **Flex TRX transmit audio: good on the air when the signal holds
   (2026-11-26, he made contacts), choppy below about -80 dBm.**
   Leading cause: the hand on the dial shadows the antenna (RSSI to -87
   dBm during PTT). TALK (tap on / off) is flashed to test that; if
   AUDIO SENT is still low with the hand off, next: Bluetooth off during
   PTT, A-MPDU off, an Opus transmit stream. Older notes: since 2026-11-26 the
   receive stream is off while PTT is held, which doubled the packets that
   get out in the dry test; **Manoj has not yet tried it on the air.** The
   link still has bad stretches (see the Flex TRX entry: weak antenna,
   what is not yet tried). SSB with the panadapter running is untested.
   Panadapter: span choice (ZOOM) and tap to tune done 2026-12-01. No
   dBm range control: the picture follows the noise floor itself (60 dB
   spectrum, 45 dB waterfall, `Waterfall::floor`); Manoj, offered one:
   "nothing to do". The frequency memory is RAM only. Then: panadapter / waterfall on the TRX
   screen, CW with the vukeyer, the PTT hint can't be rendered (the Flex
   screen is drawn in `ui.rs`, not in `view/`).
9. OWRX Receiver: try public receivers away from home; the 12 KB config message is cut at 8 KB; the
   start-up memory crunch (heap 1.4 KB, Wi-Fi tx no-mem for ~1 min after
   boot on <home-wifi>); `ha::STATE` and HA's buffers are in PSRAM since
   2026-12-01 (core 0 `.stack` 21.1 KB, UI stack 24 KB, second heap 55 KB). Audio first is
   untested on UberSDR and Flex TRX (it only acts on dropouts).
10. Ideas for later: RIT/XIT page, show the S-meter, slice A/B
   switching. (OTA updates: done 0.2.0.)
11. **Radio group (done 2026-12-02, cog → Radio):** AGC, NR, NB and RF
   power work on the 6600. **Tune power open:** the radio often keeps its
   own tune power after the dial's `transmit set tunepower=` (success
   reply, no status to the sender), so the dial shows a value the radio
   doesn't have; see the 0.2.4 entry. Still to try: Filter width (SSB
   edge kept, CW / AM centred) and choosing an RX / TX antenna. Ideas: APF and AGC threshold rows. Also open: the radio's
   meters in **Flex Controller** (needs its own UDP port just for meters).
12. **Two dials on one radio:** per-dial client id, both dials flashed
   and both connected at once (2026-12-02). Still to try: PTT from either
   dial with both on (both slices showed `tx=1`), and a longer run.
   Published as 0.2.5.
13. **Music player (2026-12-12, works on the spare):** still to check
   pause / resume, PTT pause, no card, end of the last track, WAV, the
   main dial (shack build). Demo tracks: `~/Music/ESP Dial demo/MUSIC`. Then
   ideas: save the volume, shuffle / repeat, folders, FLAC, karaoke mode
   (instrumental from the Mac plus `.lrc` lyrics on screen; vocal removal
   can't run on the S3).

## Conventions (see ~/.claude/CLAUDE.md)

- **CDP** — Commit, Document, Push together on every substantive change.
- GitHub repos are **private** unless explicitly published.
- Never pin the serial port; use `flash.sh` / `monitor.sh`.
- Credit upstream authors (madpsy, M0LTE) where the work is derivative.
