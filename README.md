# ESP Dial (esp-rs)

A FlexRadio tuning dial on the Guition **JC3636K718C**: a 1.85-inch round
360×360 touch screen on a rotary knob (mechanical, 30 detents per
revolution), ESP32-S3 inside. Firmware in Rust on
the [esp-rs](https://github.com/esp-rs) stack (`esp-hal` 1.2, `esp-radio`,
Embassy, `no_std`).

> **Status:** runs on the board: screen, Wi-Fi, settings page, Flex
> tuning and the LED ring work. Touch pages and the TCI link are not yet
> confirmed. The **HA pages** (2026-11-25) show Manoj's own list of HA entities:
> list pages, yes/no prompts, a light dimmer, a rotator compass and a
> lightning screen.
> See HANDOVER.md for the bring-up checklist.

## What it does

- **Knob** tunes the active slice. Spin faster for bigger steps.
- **Touch page bar** (TUNE · VOL · ZOOM · BAND · MODE · HA) picks what the knob does:
  - **TUNE:** frequency. The step starts on **AUTO**: turning slowly tunes
    in 10 Hz, and spinning faster moves to 100 Hz, 500 Hz and 1 kHz (under
    100 / 50 / 30 ms between clicks); 10 kHz only on a very fast spin
    (under 12 ms); 0.4 s after the knob stops it is back
    at 10 Hz. The line under the frequency shows the step in use. Tap the
    frequency to pick a fixed step instead (AUTO, 10 Hz, 100 Hz, 1 kHz,
    10 kHz); a fixed step still grows x4 / x10 on a fast spin. The idea
    comes from madpsy's UberSDR dial, which speeds up its step the same way.
  - **VOL:** slice AF level.
  - **ZOOM** (Flex TRX): the panadapter's span, 12 / 24 / 48 / 96 / 192 /
    384 kHz. Greyed in Flex Controller, where the dial has no panadapter
    of its own. The span is saved 2 s after the knob stops and comes back
    after a restart.
  - **BAND:** 160 m to 6 m. Each band remembers where you left it.
  - **MODE:** LSB, USB, CW, DIGU, DIGL, AM, SAM, FM.
  - **HA:** Home Assistant entities in five pages: 1 Shack, 2 Lightning,
    3 Readings, 4 Lights, 5 Home. The pages and their entity IDs are
    listed in your `ha_pages.local.j2` (the number isn't shown).
    Each item shows the name Manoj's own HA dashboard cards give it
    (`13.8V`, `Flex Radio`...), or HA's name when no card names it.
    The look is "Pills" (after madpsy's UberSDR dial): each item is a
    coloured pill, solid when on, outlined when off (switches green,
    lights / BYPASS sky blue, readings blue, rotator cyan); text is white,
    OFF grey. The page name sits at the top between two arrows, with a dot
    per page: tap the top band's left or right half to change page (or tap
    **HA** again). Four rows show at a time; an arc on the right rim shows
    where the list is scrolled; the knob moves a white ring between rows
    and a tap acts on the row you touch:
    - lights, input booleans, fans: one tap toggles;
    - switches, scripts, scenes, buttons, covers: a **NO / YES** card asks
      first (NO is the default; the knob picks; it closes as NO after 5 s);
    - a dimmable light opens with a brightness arc round the rim: the knob
      dims it at once, a tap switches it on or off;
    - the rotator target (`input_number.<x>_target` in degrees, with a
      `script.<x>_go`) opens a compass: the teal wedge is the heading
      (`sensor.*heading*` on the same page), amber the target. Turn the knob
      and tap **GO**; while it turns, the centre is **STOP**
      (`script.<x>_stop`);
    - a page named **Lightning** is its own screen: storm state, last
      strike, and big **ANT** and **BYPASS** buttons (each asks first);
    - sensors show their value; a long press backs out.

    The LED ring follows: one LED per row, the brightness bar while
    dimming, heading and target on the compass.
- **TX screen:** while you transmit, the area above the page bar (on any
  page) shows power, SWR and the SPE amplifier. Power and SWR come from
  the first source that answers, named in the small line above the
  number: **LP-700** (the meter itself sends readings, not just its
  server), else **SPE** (the amp in Operate: its average / peak output
  and antenna SWR), else **RADIO** (the Flex's own FWDPWR and SWR meters,
  Flex TRX only; Flex Controller has no UDP stream, so there it shows
  "no power meter"). So a station without the LP-700 or the amp still
  gets power and SWR. The screen has the peak-hold
  power big (the highest peak, held 2.5 s), avg / peak under it, a power
  arc round the rim that follows the peak hold (cyan tick = average) and
  ranges by itself from 10 W to 2 kW (the scale is shown), the SWR bar,
  and the amp's OPER / STBY, output and PA temperature; a meter alarm or
  amp error shows as a red bar, an amp warning (in short words, e.g.
  "SPE: ATU bypassed") as a grey one. On the Flex link it follows the
  radio's own TX / RX, so it goes the moment the radio unkeys; with TCI
  or UberSDR it comes up when the LP-700 sees more than 2 W or the amp
  reports TX, and goes 0.8 s after. Colours follow the
  LP-700 app and MacExpert (avg cyan, peak orange, SWR green / yellow /
  red at 1.5 and 2.0). The dial only listens to both servers on
  the Node-RED Pi (LP-700-Server `:8089/ws`, spe-remote `:8888/ws`; other
  addresses can be set on the settings page under "TX screen meters";
  each feed can be switched off in the dial menu, **TX meters** →
  "LP-700 meter" and "SPE amp") and never sends them a command.
- **Screen:** a VFO scale round the rim that slides as you tune, band and
  mode pills, the frequency, the page's control, link status with a dot,
  battery level and the dial's IP. Navy and teal.
- **Battery:** percentage and icon (amber below 30 %, red below 15 %, a bolt
  while charging). The board has no charge-status pin, so "charging" is
  guessed from the voltage.
- **LED ring:** shows the page (tuning position, volume level, band, mode).
  Red all round when there's no link. While transmitting it shows the
  power in the TX arc's colours, all red on an alarm, SWR 2.0 or more or
  an amp error, and solid red while the dial's own TALK is on. Each LED lights in turn at start-up.
- **Haptic tick** on each detent and a click on each touch.

## Two ways to reach the radio

| Link | Talks to | Needs |
| --- | --- | --- |
| **Flex direct** | The 6600's SmartSDR API, TCP 4992 | The radio's IP, or the same subnet for discovery. Works with any GUI client (AetherSDR, SmartSDR, Maestro). No PC needed. |
| **AetherSDR TCI** | AetherSDR's TCI WebSocket, port 50001 | AetherSDR running, and its TCI server on: in the **TCI** applet click **Disabled** so it reads **Enabled**. |

Pick one on the settings page.

**UberSDR (USB or Bluetooth):** besides the radio link, the dial can drive
the UberSDR v2 web page, over its USB cable or over Bluetooth LE. In Chrome
or Edge (Safari has neither Web Serial nor Web Bluetooth), open SDR Control
-> Dial, choose USB or Bluetooth, Connect, and pick the dial (your callsign,
e.g. "VU2CPL", in the Bluetooth list). Bluetooth needs the page on https (e.g. the
`tunnel.ubersdr.org` address); plain http offers USB only. Wi-Fi and
Bluetooth share the radio, so the Flex, HA and meters keep working. If the
dial restarts while Bluetooth is connected, reload the UberSDR page before
connecting again: after a failed write the page sends the waterfall in small
pieces until it is reloaded, and the waterfall turns slow and jerky. The
dial switches to UberSDR and the whole screen becomes madpsy's UberSDR dial
screen: waterfall and spectrum, SNR ring, frequency, mode, band and step,
in his layout and colours. The knob tunes. The cog opens the menu (below),
whose top row switches the dial to the Flex; on the radio's pages the menu
(cog on the bottom status line) switches back. The choice holds until you
press Connect again. **Audio:** while the page is connected, the dial plays
the receiver on its own speaker. It opens its own UberSDR session over Wi-Fi
(server <ubersdr-host>:8080, fixed in `src/audio.rs` for now), follows the
page's frequency, mode and filter, and uses the page's volume and mute (mute
the computer if you want the sound only from the dial); it stops when the
dial is on the Flex. Dragging on the spectrum and the band/mode pickers are
not done yet. 3 s after the page goes quiet (USB) or disconnects
(Bluetooth) the dial is back on the radio, unless UberSDR was chosen at
start-up or in the menu: then its screen stays up, waiting for the page. The
protocol is madpsy's (see Credits). While Chrome has the USB port open,
nothing else can read the log or flash the dial.

## Flex TRX (the dial as a small Flex client) - experimental

Chosen at start-up or in the menu, the dial registers with the radio as a
GUI client of its own (`client gui` with an id made from the chip's MAC,
so two dials can share a radio; station "ESPDial"): the radio gives
it its own slice, the knob tunes that slice, and the radio's receive audio
(`remote_audio_rx`, Opus, 24 kHz) plays on the dial's speaker. Opus is
about 10 kB/s against 197 kB/s uncompressed; over the dial's Wi-Fi the
uncompressed stream lost 10-20% of its packets and broke up, Opus loses
none (2026-12-01).
AetherSDR does not need to run; the dial takes one of the 6600's two
client seats.

**Dial lock:** the padlock left of TALK on the TUNE page (both Flex
screens) stops the knob from tuning and the frequency tap from changing
the step; TALK still works. Tap it again to unlock.

**Transmit:** on the TUNE page, in LSB / USB / AM / SAM / FM, tap **TALK**
to key the radio and tap **STOP** (or anywhere above the page bar) to
unkey; take your hand off the dial while you talk, it shadows the
antenna. The mic's audio (compressed by a small AGC) goes out as Opus on a
`remote_audio_tx` stream (16 kHz mono, 32 kbps, 100 packets a second); the
radio's mic input is set to PC for the transmission and put back after. While
you transmit the dial shows the mic level, the time on the air, how
much of the audio is getting out (SENT), and power and SWR from the
LP-700, the SPE or the radio, named as on the TX screen; it closes the
receive audio. (Until 0.2.3 it also closed the LP-700 and SPE feeds;
with Opus their few hundred bytes a second don't hurt the uplink.) Limits: 180 s per transmission (185 s in the link),
unkey on leaving the TUNE page or the mode, and when the link drops.
CW (the keyer's) and digital modes (the Mac's) never key from the mic.
While the dial is in Flex TRX, run FT8 from the Mac in Flex Controller
mode instead.

**Status (2026-12-01):** receive and transmit both run on Opus. Receive
gets all its packets; on the 6600 every transmit packet left the dial
(200 of 200 per 2 s). The uncompressed DAX TX stream used until then was
choppy (only part of the mic's packets got out). The dial still removes
the receive stream while you hold PTT (receive audio returns about a
second after release). Recorded on UberSDR on 7.100 LSB, the transmit
audio sounds clean.
See HANDOVER for what has been measured.

**Panadapter (2026-11-26):** the radio's panadapter is behind the whole
Flex TRX screen, as on the UberSDR screen: spectrum behind the frequency,
a frequency scale, and a waterfall the dial makes from the same frames
(48 kHz wide until changed on the ZOOM page, kept centred on the dial's
slice as you tune, 8 frames a second, the filter
shaded, the tuned frequency marked). It follows the menu's Background
setting; with Background off the TUNE page shows a small strip instead. A new TRX session comes back on the frequency and mode the
dial's slice last had (until power-off). **Tap to tune:** tap the frequency scale or
the top of the waterfall (the band between the frequency and the step
note) and the dial tunes there (100 Hz grid from 48 kHz span up, 10 Hz on
the narrow spans); not when locked, transmitting or with Background off.

## Receiver mode (UberSDR without a page)

Chosen at start-up, the dial is its own UberSDR client over Wi-Fi, as
madpsy's dial is in its Receiver mode: no computer or Chrome page needed.
It opens a session with the chosen UberSDR server (home: <ubersdr-host>:8080),
streams the spectrum (`/ws/user-spectrum`) for the waterfall and the
audio for the speaker, and handles the knob and the screen itself: tuning
with auto or fixed step, mode, filter width, zoom, volume, mute, squelch
(the server's audio gate, auto squelch too), lock and bands. The top line
shows a Wi-Fi icon and the receiver's callsign (e.g. VU2CPL). The tuning
is remembered across restarts.

**Away from home (since 2026-11-26):** set **UberSDR server** on the setup
page to the receiver's HTTPS address, e.g.
`https://vu2cpl.tunnel.ubersdr.org` (blank = the home server,
`http://<ubersdr-host>:8080`). The dial then reaches it over any internet
connection (TLS 1.3; the server's certificate is not checked yet). Audio
and spectrum share one session, as the web page does. **At home it uses
the LAN by itself (since 2026-12-01):** with the setting on the shack's
tunnel, the dial first tries `<ubersdr-host>:8080` (2 s); if the box
answers it plays from there, else through the tunnel. Going out to
ubersdr.org and back in over the same line dropped out where the LAN
was clean.

**Choose receiver (since 2026-11-26):** in Receiver mode the menu's second
row opens the list of receivers: your home one, then every public UberSDR
receiver from `instances.ubersdr.org`, **closest first** (the directory
gives each one's distance from where the dial connects, so it re-sorts by
itself away from home), with free places / places. Turn to one and tap LISTEN: it
is saved and the dial reconnects without a restart. While the list loads
over the tunnel the sound stops for a couple of seconds. If the chosen
receiver cannot be reached twice in a row, the list opens by itself.
Tested on the dial: 75 receivers in 2 s, VU24DX and OE6ADD-1 (Graz) chosen
and heard.

## OWRX Receiver (OpenWebRX without a page, since 2026-12-01)

A fifth mode, next to Uber Receiver: the dial is a listener of an
**OpenWebRX / OpenWebRX+** receiver over Wi-Fi, with its own receiver,
frequency and mode (Uber Receiver keeps its own). The screen, knob, pages,
volume, squelch and waterfall work as in Uber Receiver.

- **Which receiver:** the setup page's **OpenWebRX receiver** field (blank
  = the shack's box, `http://<ubersdr-host>:8874`), or **Menu → Choose
  receiver**: the shack's box, then the public OpenWebRX receivers closest
  to the shack first (about 430, from receiverbook.de, copied daily to
  `vu2cpl.com/owrx/list.json` by the website repo's GitHub Action, as
  receiverbook.de speaks only TLS 1.2). Rows with no place show the
  receiver's address.
- **Tuning** stays inside the band the receiver's SDR is set to (an
  OpenWebRX "profile"); the band buttons do nothing.
- **Menu → Band** lists the receiver's profiles (e.g. 2m, Airband, FM BC)
  and moves the SDR to the one picked. That retunes it for everyone
  listening, so it is allowed only on the shack's own box or when the dial
  is the only listener; otherwise the pill says LOCKED and each row says
  how many others are listening.
- **Modes:** LSB, USB, AM (SAM is sent as AM), NFM, FM (OpenWebRX's
  broadcast FM, audio at 12 kHz), CW.
- `tools/owrx/probe.py` is the Mac-side probe the protocol was checked
  with (handshake, config, ADPCM FFT and audio, S-meter); it never moves
  the SDR.

**Audio comes first (all receivers, since 2026-12-01):** when the
speaker runs dry while playing, the waterfall gives way for 20 s: the
UberSDR spectrum drops to its slowest rate, the Flex TRX panadapter to
2 frames a second, and OpenWebRX's FFT lines are dropped unread
(OpenWebRX has no per-listener waterfall rate, so there only the dial's
time is saved). Logged as "spectrum slowed" / "fps=2" and back.

## Flex away from home: the VPN tunnel (since 2026-11-26, works on a phone hotspot)

The dial has its own WireGuard client, so Flex TRX (and Controller) work
over any internet connection, the phone's hotspot included. It connects to
the shack's **Radio VPN** (`<ddns-host>:<port>`, which reaches only the
Flex and the dashboard) as a peer of its own.

- **Setup page → VPN tunnel:** Off, **Auto** (the dial tries the radio
  directly first and uses the tunnel only when that fails, so nothing
  changes at home) or Always; the dial's tunnel address and private key
  and the server's public key from the peer's config file (UniFi: VPN →
  VPN Server → Radio → add a client), the preshared key if there is one.
  The private and preshared keys are never shown back.
- **Dial menu (Flex screens) → Network → VPN tunnel:** Off / Auto / Always.
- Through the tunnel the top line reads `Flex VPN <flex-ip>`, and the
  dial asks the radio for packets that fit the tunnel (MTU 1380).
- The dial gets the time from an NTP server first: WireGuard needs it.
- Tried on 2026-11-27: the dial on the phone hotspot (via **Dial menu →
  Network → Wi-Fi**), Flex TRX through the tunnel, ~200 audio packets a second.
  Only the Flex and the dashboard are reachable that way, so the LP-700
  and SPE meter feeds (<meters-host>) stay off away from home.

## Flex over SmartLink (since 2026-12-01)

The dial can reach a Flex through FlexRadio's **SmartLink**, as SmartSDR
does: no VPN needed, and any radio on the account (here the 6600, 6600M and
6400).

- **Setup page → SmartLink:** Off, **Auto** (default) or Always; the radio
  (its SmartLink name, serial or callsign; the shack build's default is
  `SL_RADIO` in `shack.env`); the account
  token (the refresh token from `rx-hub smartlink-login`, in
  `~/projects/rx-hub/smartlink.token`; never shown back, type `none` to
  remove it).
- **Dial menu (Flex screens) → Network → SmartLink:** Off / Auto / Always.
  **→ SmartLink radio:** the account's radios; tap one to switch.
- Auto uses the LAN (or the VPN) for the radio at home, and SmartLink for
  any other radio on the account.
- Over SmartLink the top line reads `Flex SL 6400` (the radio's name).
- The radio's SmartLink port speaks TLS 1.2 only, so the dial has its own
  small TLS 1.2 client (`src/tls12.rs`).
- Switching radios from the menu works both ways (tested 2026-12-01). While
  the dial signs in (about a second), the LP-700 / SPE meters and the HA
  page pause, so the sign-in has the memory it needs.
- At home leave SmartLink on Auto: the 6600 is then reached over the LAN,
  not out through the internet and back.
- Audio over SmartLink is Opus as on the LAN: the 6400 played with no
  dropouts from the start (2026-12-01; uncompressed, its first ~20 s broke
  up).
- Some radios on the account may belong to other people: do not use TALK
  on them.
- A site dial gets its token from `python3 install.py --smartlink`; the
  steps, and what to do on "SmartLink: sign in again", are in the
  [install README](install/README.md#smartlink-token-or-smartlink-sign-in-again).

## Start-up and the menu (after madpsy's UberSDR dial)

- **Start-up:** "How shall we start?" with five modes: Flex
  **CONTROLLER** (the knob for the slice AetherSDR / SmartSDR has active),
  Flex **TRX** (the dial is a Flex client of its own, below), UberSDR
  **CONTROLLER** (driven by its web page over USB or Bluetooth), UberSDR
  **RECEIVER** (UberSDR on the dial alone, over Wi-Fi) and OWRX
  **RECEIVER** (an OpenWebRX receiver on the dial alone, above). Turn the knob to choose, tap to start; untouched, the last choice
  starts after 10 s. After deep sleep the dial goes straight back to it.
- **Menu:** the cog at the bottom right of the UberSDR screen, or the
  bottom status line (with its cog) on the Flex and HA pages. The lists
  (this menu, the Wi-Fi networks, the receivers) are rollers, as madpsy's
  receiver picker: the chosen row sits in a cyan band in the middle, the
  rows above and below fade towards the ends, its value shows under it and
  a pill at the bottom says what a tap does; a mark on the right rim shows
  where you are in the list. Turn the knob or swipe to move the band; tap
  the band or the pill to open the row (its choices: the knob steps
  through them too, a choice applies at once); tap another row to move the
  band there. Close, or a tap on the title, goes back.
- **The knob goes round (since 2026-12-02):** past the last row it comes
  back to the first, and the other way. A list longer than the screen shows
  the rows from its other end past its ends.
- **Groups (since 2026-12-02):** like rows sit together in a list of their
  own, so the top list is short: **Radio** (the Flex modes), **Switch
  mode**, **Disconnect**, **Display**, **Saver and sleep**, **Network**,
  **TX meters**, **Mic test**, **Music player**, **Firmware**, **Restart**, **Close** (in
  the receiver modes **Choose receiver** and, in OWRX, **Band** come
  first; there Network is just the **Wi-Fi** row). A group's first row,
  Back, or a tap on its title, goes up to the top list; a sheet's ✕ goes
  back to its group. Rows:
  - **Radio** (Flex Controller and Flex TRX): the slice's and the
    transmitter's settings, read from the radio and changed on it at once
    (`src/radio/rig.rs`); the row shows the filter, RX antenna and RF power.
    The values follow the slice in use. AGC, NR, NB and RF power work on
    the 6600; the filter and the antennas are still to be tried. **Tune
    power is not right yet:** the radio sometimes keeps its own tune power
    after the dial sets one, and the dial then shows a value the radio
    doesn't have.
    - **Filter width:** the knob widens or narrows it (50 Hz steps under
      1 kHz, 100 Hz to 4 kHz, then 500 Hz). On the sidebands the edge by
      the carrier stays; a filter across the carrier (CW, AM, FM) keeps its
      centre. Sent as `filt <slice> <lo> <hi>`.
    - **RX antenna, TX antenna:** a sheet of the radio's own antenna lists
      (`ant_list`, `tx_ant_list`). **AGC:** Off, Slow, Med, Fast.
    - **NR, NB, ANF, WNB:** the knob sets the level in steps of 5; turning
      down past 0 switches it off, the first step up switches it on at the
      level it had.
    - **RF power, Tune power:** 1 W steps to 10 W, then 5 W, up to the
      radio's maximum. As in AetherSDR, the screen shows the power last
      set until the radio reports another (the radio may set RF power back
      to its TX band setting). A red
      line says when the SPE is in Operate (on the radio on the LAN).
    - The TX antenna and the two powers stay as they are while the radio
      is on the air, on every radio; nothing is greyed out.
  - **Switch mode:** switches the dial to the modes it is not in: Flex
    Controller, Flex TRX, Uber Controller, Uber Receiver, OWRX Receiver.
    The switch is immediate, no restart. The row shows the mode now.
  - **Display → Background:** Off, Waterfall, Spectrum, Both. **Background speed:**
    Battery 5/s or Smooth 10/s (over Bluetooth capped at 5/s: next to the
    Wi-Fi audio, 10/s made the page's writes fail).
  - **Centre readout:** Off, SNR, dBFS, S-meter (S9 = -73 dBFS).
  - **Brightness** 20-100 %, **Haptics** on/off.
  - **Saver and sleep → Screen saver:** Dim, Screen off, Dim then off, Spectrum off, Never;
    **Saver after** 30 s - 10 min; **Off after** (Dim then off) Auto (3x)
    or 5 min - 1 h. The first touch or turn only wakes the screen;
    transmitting counts as use.
  - **Sleep after** 15 min - 2 h or Never: deep sleep when idle and no
    UberSDR page is connected (Receiver mode sleeps too); the knob wakes
    it. Before sleeping the dial gives its UberSDR slot or Flex slice back.
  - **Disconnect** (both receiver modes and Flex TRX, after Switch
    mode): gives the UberSDR / OpenWebRX slot or the Flex slice back at once,
    when you are done. The screen says "Disconnected"; the next knob turn
    or touch connects again (and does nothing else). The dial does not
    disconnect by itself while it is on: you may be listening without
    touching it.
  - **Mic test:** the board's microphone level, and **Record 3 s**, which
    plays the recording back on the speaker (UberSDR audio pauses
    meanwhile). The first step towards a Flex client with transmit.
  - **Music player (since 2026-12-12):** MP3
    and WAV (16-bit) from the microSD card on the dial's speaker. Put the
    files in a `MUSIC` folder (or the top folder) of a **FAT32** card (not
    exFAT: format a card over 32 GB as FAT32). The screen shows the track,
    its progress, previous / play-pause / next; the knob is the volume; a
    tap on the name lists the tracks. Music keeps playing when the menu
    closes. While it plays, the radio's audio is silent; pause it and the
    radio comes back. Push-to-talk pauses it. Mono on the speaker, sound up
    to ~10 kHz.
  - **TX meters → LP-700 meter, SPE amp:** each feed On / Off.
  - **Network → Wi-Fi:** Auto (the strongest saved network heard) or one of the
    saved networks, with its signal; a tap joins it at once and is kept.
    Networks are added on the setup page.
  - **Restart** (back to the start-up choice), or **Wi-Fi setup**
    (restarts into the setup hotspot, like the 5 s hold).
- Settings are saved to flash by core 0, and only while no page is on
  Bluetooth (a flash write stalls the radio ~0.1 s and broke the link).

## Setup

1. **First power-on**, or **hold the screen for 5 seconds while the dial is
   running**: it restarts into a hotspot **`<callsign>-esp-dial-setup`**
   (`vu2cpl-esp-dial-setup` here; `esp-dial-setup` with no callsign set),
   password **`vu2cpl1234`**, and its screen says so. Your saved settings
   stay until you save new ones. (Holding the screen *while switching on*
   doesn't work: the touch chip calibrates a finger that is already down.)
2. Join it from a phone or the Mac. The setup page should open by itself; if
   not, open **http://192.168.71.1**. Turn off any VPN on
   the phone first: a VPN can route the page somewhere else.
3. Enter the **Trusted** Wi-Fi (the network the Mac is on, not the IoT
   `<iot-wifi>`, which is firewalled away from the radio): the page lists the
   2.4 GHz networks the dial hears, strongest first, and a tap on one fills
   the name into the row you last clicked (**Scan again** refreshes the
   list). Up to **four networks** can be saved, for example home and the
   phone hotspot: the dial joins the strongest one it hears, at the
   strongest access point with that name (it shows on the router as
   `<callsign>-dial`, e.g. `vu2cpl-dial`). Clear a name to
   forget a network; a blank password keeps the saved one, `none` means an
   open network. The same page opens on the dial's own address while it is
   on Wi-Fi, so a hotspot can be added at home. Then choose the link, fill
   in the radio IP (`<flex-ip>`; discovery doesn't cross VLANs) or the
   AetherSDR computer's IP, and click **Save and restart**.
4. **Home Assistant (optional):** log in to HA as an **admin** user, click
   your name (bottom left), open the **Security** tab, and under
   **Long-lived access tokens** click **Create token**. On the dial's settings
   page, fill in **HA address** (`<ha-host>`) and paste the token. The
   token must belong to an admin, because the dial reads its entities
   through HA's template API, which HA keeps for admins (a non-admin token
   shows "HA: token not admin"). Nothing needs setting up in HA: the pages
   and entities are listed in `ha_pages.local.j2` at the repo root (not in
   git: copy [`src/ha_pages.example.j2`](src/ha_pages.example.j2) and put
   your own entities in; without it the build uses the example) (up to 6 pages and 40
   entities, in the order written). The
   dial shows each entity's HA name exactly as HA has it (cut with ".." if
   it doesn't fit); it never shortens or rewords names.
5. **This dial:** your **callsign or name** names the dial: "VU2CPL" on
   Bluetooth, on the UberSDR page and on the start-up chooser,
   `VU2CPL-Dial` as the station on the Flex, `vu2cpl-dial` on the router
   and the setup hotspot above. Your **locator** (Maidenhead, `JO62` or
   `JO62qm`) orders the OpenWebRX receiver list by distance; blank = no
   distances.
6. Afterwards the same page is at **http://&lt;dial IP&gt;/** on the shack
   network (the IP is shown at the bottom of the screen). Leave the password
   box empty to keep the stored one.

## Install at a new site (macOS, Windows, Linux)

[`install/`](install/README.md) programs a dial from scratch with no Rust
toolchain: `python3 install.py` (Windows: `py install.py`) asks for your
callsign or name, Wi-Fi,
the start mode, the Flex radio, UberSDR / OpenWebRX servers, your locator and the optional
extras (LP-500 / LP-700 and SPE meters, WireGuard, SmartLink), then flashes
the prebuilt **site build** and the settings in one pass with esptool. The
site build (`--features site`) has no Home Assistant page and no shack
addresses; the meters stay off until switched on.
New to Terminal on a Mac? The install README has a
[step-by-step and the common mistakes](install/README.md#step-by-step-on-a-mac-new-to-terminal), and how to get a
[SmartLink token](install/README.md#smartlink-token-or-smartlink-sign-in-again).

## Firmware updates over Wi-Fi (since 2026-12-01, v0.2.0)

Two app slots (`partitions.csv`: ota_0 / ota_1); an update goes into the
slot that isn't running, so the running firmware stays intact. Three ways:

- **Setup page** (`http://<dial IP>/`): the **Firmware** box takes a `.bin`
  (an app image, or a merged image such as `install/esp-dial-site.bin`:
  the page sends only its app part) and shows the progress.
- **From the Mac:** `python3 install/install.py --ota <dial IP>`
  (add `--image <file>` for another image than the site build).
- **On the dial:** menu, **Firmware** (after Mic test). Opening it checks
  `https://vu2cpl.com/esp-dial/<site|shack>.json` at once ("Checking...");
  when it names a later version the sheet shows **Install 0.2.2?**, and
  after Install the same sheet shows the download progress (since 0.2.2).
  Otherwise "is the latest", or "None online" with **Try again**. `install/release.sh` puts an image
  and its manifest in the vu2cpl.github.io clone (it commits nothing).

The dial checks the image (ESP32-S3, the same build: a shack image is
refused on a site dial and the other way round, and the SHA-256 the image
carries, on arrival and read back from flash). The new firmware must stay
up 30 s; if it restarts sooner, the dial goes back to the old slot by
itself. An update of 1.9 MB takes about 95 s. Settings are kept. A dial
from before v0.2.0 needs one USB flash (`./flash.sh` or `install.py`) for
the two-slot layout; its settings stay at 0x800000. The HTTPS download
does not verify vu2cpl.com's certificate: the checksum catches damage, not
a forged image.

## Build and flash (macOS)

One-time toolchain (ESP32-S3 is Xtensa, so it needs Espressif's Rust fork):

```bash
cargo install espup espflash --locked
```

```bash
espup install --targets esp32s3
```

**The shack build's home addresses** (UberSDR, OpenWebRX, the meters'
Pi, the callsign and locator defaults, the VPN endpoint and the
SmartLink radio) are not in the source: `build.rs`
reads them from `shack.env` (not in git). Copy
[`shack.env.example`](shack.env.example) to `shack.env` and fill it in;
without it the shack build behaves as if those settings were blank. The
site build (`--features site`) doesn't use it. Nothing of one shack is
written into the code: names, addresses, radios and the like come from
`shack.env` or the setup page.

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
scripts use espflash's default (DIO), 16 MB flash and `partitions.csv`,
write the app to ota_0 and erase `otadata`, so a USB flash always starts
what it wrote (even after an update over Wi-Fi ran from ota_1).

## Layout

| Path | What |
| --- | --- |
| `src/bin/main.rs` | Pin setup, Wi-Fi, task spawning |
| `src/display.rs` | ST77916 QSPI driver and PSRAM framebuffer |
| `src/st77916_init.rs` | Vendor panel init table (generated, don't edit) |
| `src/hw.rs` | Knob, CST816 touch, DRV2605 haptic, LED ring |
| `src/ui.rs` | Screen layout, animation, pages, knob behaviour (runs on the second core) |
| `src/ui/menu.rs` | The menu (its groups and the Radio rows), start-up chooser, screen saver and sleep |
| `src/radio/rig.rs` | The Flex settings the menu's Radio group shows and changes (filter, antennas, AGC, DSP, power), kept in PSRAM |
| `view/src/uber_menu.rs` | Drawing of the menu lists (rollers, as madpsy's receiver picker), their choice sheets, the Radio group's knob screen and the start-up chooser (madpsy's sizes) |
| `view/` | `dial-view` crate: HA model, colours/fonts, icons, HA screens and knob/tap rules, shared with the renderer |
| `tools/render/` | Draws the screens into PNGs on the Mac for review before flashing (see its README) |
| `src/radio/flex.rs` | Flex SmartSDR API link (Controller: AetherSDR's slice; TRX: its own GUI client, PTT) |
| `src/radio/tci.rs` | AetherSDR TCI link |
| `src/radio/uber.rs` | UberSDR web page over USB (framed records beside the log) |
| `src/radio/flexaudio.rs` | Flex TRX: the radio's audio (VITA-49 over UDP) to the speaker, the mic's audio to the radio (DAX TX) |
| `src/radio/ble.rs` | The same page over Bluetooth LE (madpsy's GATT service, trouble-host) |
| `src/radio/receiver.rs` | Receiver mode: the dial's own UberSDR client (spectrum WebSocket, tuning state) |
| `src/radio/receiver/owrx.rs` | OWRX Receiver: the dial's own OpenWebRX client (one WebSocket: config, ADPCM FFT and audio, bands) |
| `src/radio/instances.rs` | The receiver modes' lists of public receivers (UberSDR directory or the OpenWebRX list, closest first) |
| `tools/owrx/probe.py` | Mac-side probe of an OpenWebRX receiver (what OWRX Receiver speaks) |
| `src/net.rs` | Plain TCP or TLS 1.3 links for UberSDR (tunnels, the directory) and SmartLink sign-in |
| `src/wg/` | WireGuard client: the Flex link through the shack's Radio VPN away from home (`proto.rs` the protocol, `mod.rs` the tunnel interface and task) |
| `tools/wgtest/` | Mac test of `src/wg/proto.rs` against boringtun |
| `src/smartlink.rs` | SmartLink: Auth0 sign-in, the SmartLink server, the account's radio list |
| `src/tls12.rs` | Small TLS 1.2 client for the radio's SmartLink port |
| `tools/tls12test/` | Mac build of `src/tls12.rs`: HTTPS test and the SmartLink radio link |
| `src/audio.rs` | UberSDR audio on the dial's speaker (pcm-zstd stream, PCM5100A over I2S1) |
| `src/mic.rs` | The PDM microphone on I2S0 (mic test: level, record and play back) |
| `src/media.rs` | Music player: the microSD card in SPI mode (FAT32), MP3 / WAV decode, play / pause / next |
| `third_party/minimp3/` | minimp3 (CC0), the MP3 decoder, with its scratch moved to PSRAM (its README) |
| `src/ha.rs` | Home Assistant REST link for the HA pages |
| `src/meters.rs` | LP-700 and SPE WebSocket feeds (listen only), the radio's FWDPWR / SWR, which source the TX screen shows, and the "transmitting" test |
| `view/src/tx_view.rs` | The TX screen |
| `view/src/uber_view.rs` | The UberSDR screen (madpsy's layout: waterfall, spectrum, SNR rim) |
| `view/src/lvfont/` | LVGL's Montserrat fonts as Rust tables (SIL OFL 1.1, `FONTS-LICENSE.txt`), and the blending surface |
| `tools/logser.py` | Reads the dial's USB log into a file for a number of seconds |
| `tools/ubersdr/spectest.py` | Mac-side test of UberSDR's spectrum WebSocket (what Receiver mode speaks) |
| `tools/flex/` | Mac-side probe scripts for the Flex API (read state, clean orphan slices, the GUI-client prototype, the SmartLink probe) |
| `tools/lvfont/convert.py` | Converts LVGL font sources into `view/src/lvfont/` |
| `src/ha_pages.example.j2` | Example of the template the dial asks HA to render: pages and entities with their HA names and states. Your own list: `ha_pages.local.j2` (not in git) |
| `src/portal.rs` | Settings web page, setup hotspot DHCP and DNS |
| `src/settings.rs` | Settings in the `dialcfg` flash partition |
| `src/battery.rs` | Battery voltage on GPIO6, percent and charging guess |
| `docs/hardware.md` | Board pin map and sources |

## Licence

GPL-3.0-or-later ([LICENSE](LICENSE)). The dial reuses parts of **madpsy**'s
GPL-3.0 [UberSDR Dial](https://github.com/madpsy/ubersdr_dial) (see
Credits), so it is under the GPL too. Parts from others keep their own
licences: libopus in `third_party/opus` is BSD (`COPYING` there), minimp3
in `third_party/minimp3` is CC0 (`LICENSE` there), the
patched esp-rtos in `patches/esp-rtos` is MIT or Apache-2.0 (its
`LICENSE-MIT` / `LICENSE-APACHE`), and the Montserrat and Font Awesome
glyphs in `view/src/lvfont` are SIL OFL 1.1 (`FONTS-LICENSE.txt` there).

## Credits

The board pin map, ST77916 init table and haptic settings come from
**Nathan M9PSY** (madpsy)'s [UberSDR Dial](https://github.com/madpsy/ubersdr_dial) firmware
(GPL-3.0) for the same board, and so does the UberSDR controller protocol
(his `docs/PROTOCOL.md`; the page side is `dial.js` in ka9q_ubersdr) that
`src/radio/uber.rs` speaks. The dial's audio follows his `audio.cpp`
(session, tune messages, DAC pins and 48 kHz I2S); the stream format comes
from the UberSDR v2 page (ka9q_ubersdr), decoded with
[ruzstd](https://github.com/KillingSpark/zstd-rs). The UberSDR screen copies his dial's layout,
colours and drawing, and the menu, its options and the start-up choice
follow his `menu.cpp` and `screen_mode_select.cpp`. The microphone set-up
(mono, right slot, 16 kHz) comes from **MichalZaniewicz**'s
[ESPHome voice-assistant config](https://github.com/MichalZaniewicz/esphome-guition-jc3636k718c-va)
for this board. Flex TRX's stream formats and commands (VITA-49 headers,
`remote_audio_rx` / `remote_audio_tx` and their Opus class 0x8005, `xmit`)
were read from [AetherSDR](https://github.com/aethersdr/AetherSDR)'s source
and checked against the 6600. The Opus audio is decoded with
[libopus](https://opus-codec.org) 1.6.1 by Xiph.Org and the Opus
contributors (BSD licence, `third_party/opus/COPYING`). The music player decodes MP3 with
**lieff**'s [minimp3](https://github.com/lieff/minimp3) (CC0) and reads the
card with [embedded-sdmmc](https://github.com/rust-embedded-community/embedded-sdmmc-rs). OWRX Receiver speaks the protocol of
[OpenWebRX](https://github.com/jketterl/openwebrx) by **Jakob DD5JFK**
(after the original by **András HA7ILM**) and
[OpenWebRX+](https://github.com/luarvique/openwebrx) by **Marat
Fayzullin**, read from `openwebrx.js` and the server code; its public list
comes from **DD5JFK**'s [receiverbook.de](https://www.receiverbook.de).
Receiver mode follows his
`sdr.cpp` and `local_radio.cpp` (spectrum session, modes, filters, zoom
steps, bands, squelch); its config messages are inflated with
[miniz_oxide](https://github.com/Frommi/miniz_oxide). Its fonts are LVGL's built-in Montserrat (SIL OFL 1.1,
Julieta Ulanovsky) with FontAwesome symbols (SIL OFL 1.1), as LVGL ships
them. Pin checks against the schematic come from
**M0LTE**'s [esp32-knob](https://github.com/M0LTE/esp32-knob). The Flex API
approach follows this shack's own esp32-vukeyer, and the TCI verbs follow
aethersdr-ulanzi-plugin. The TX screen reads **Vinod VU3ESV**'s LP-700
server ([LP-700-Server](https://github.com/VU3ESV/LP-700-Server), which this
shack forks) and the shack's [spe-remote](https://github.com/vu2cpl/spe-remote)
for the SPE amp, a Python 3 rewrite of **OH2GEK**'s original
[SPE remote server](https://github.com/oh2gek/SPE-1.3-2K-FA-Remote-server).
