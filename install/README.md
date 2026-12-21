# ESP Dial site installer

Programs a ESP Dial (Guition JC3636K718C) from scratch at a new place:
the site firmware and the dial's settings in one pass, from **macOS,
Windows or Linux** (a Raspberry Pi too). No Rust toolchain is needed.

| File | What it is |
| --- | --- |
| `install.py` | The installer (Python 3.8+; installs esptool if it is missing) |
| `esp-dial-site.bin` | The site firmware, merged image for address 0x0 |
| `make-image.sh` | Rebuilds `esp-dial-site.bin` from the source (needs the esp-rs toolchain) |
| `release.sh` | Puts an update and its manifest in the vu2cpl.github.io clone (for the dial's menu) |

## The site build

`cargo build --release --features site`. Against the shack build:

- No Home Assistant page (its pill is greyed out).
- No shack addresses behind a blank field: blank Flex radio IP = find the
  radio by its broadcast; a blank UberSDR / OpenWebRX server = choose one on
  the dial (menu, Choose receiver).
- The LP-500 / LP-700 wattmeter and SPE amplifier meters are **optional**,
  off until switched on (installer, setup page or menu).
  Without them, the TX screen shows the Flex's own power and SWR (Flex TRX).
- Flex (Controller and TRX), UberSDR, OpenWebRX, WireGuard and SmartLink
  are all in it.

## Run it

Copy this folder to the computer, plug the dial in with a USB-C **data**
cable, then:

macOS / Linux / Pi:

```bash
python3 install.py
```

Windows (Command Prompt or PowerShell, with Python from python.org):

```bash
py install.py
```

### Step by step on a Mac (new to Terminal)

1. Get the whole repo as one download, so the script and the image come
   together: open
   https://github.com/vu2cpl/esp-rs/archive/refs/heads/master.zip in
   Safari. Safari unzips it into **esp-rs-master** in Downloads (if you
   see `esp-rs-master.zip`, double-click it). Do not fetch `install.py`
   and `esp-dial-site.bin` one by one: they must sit in the same folder.
2. Plug the dial in with a USB-C cable that carries data (a charge-only
   cable shows no port).
3. Open Terminal (Finder → Applications → Utilities → Terminal) and type
   these two lines, Return after each:

   ```bash
   cd ~/Downloads/esp-rs-master/install
   python3 install.py
   ```

4. Answer the questions (Return takes the default). At the port list pick
   the `usbmodem` one, answer **yes** to erasing the whole flash for a new
   dial, then **Proceed**. It takes a minute or two.
5. A new dial still runs the factory demo. If no port shows up or the
   flash fails, put it in download mode (see
   [If the dial doesn't answer on USB](#if-the-dial-doesnt-answer-on-usb))
   and run `python3 install.py` again.

### Common mistakes

| You see | Why | Do this |
| --- | --- | --- |
| `can't open file ... install.py: [Errno 2] No such file or directory` | Terminal is not in the folder that holds `install.py` | `cd` into the `install` folder first (step 3 above) |
| `zsh: event not found: /usr/bin/env` | The text of `install.py` was pasted into Terminal; zsh reads the `!` in `#!` as a history command | Never paste the script; run it with `python3 install.py` |
| `zsh: permission denied: .../esp-dial-site.bin` | The `.bin` was dragged into Terminal and Return pressed, which tries to run it as a program | Leave the `.bin` alone; the installer finds it next to itself |
| The `.bin` has a zipper icon and won't unzip | macOS shows every `.bin` with that icon; it is not an archive | Nothing to unzip; keep it as it is |
| `No firmware image at .../esp-dial-site.bin.` | The image is in another folder or was renamed (for example `esp-dial-site-0.2.5.bin` from the website) | Use the repo download from step 1, which has it in `install/` |
| No serial port in the list | Charge-only cable, or the dial still runs the factory demo (USB HID) | Use a data cable; put the dial in download mode (BOOT pin) |

It asks, in order:

1. The platform it detected, to confirm (`[Y/n]`), then your callsign or
   name: it names the dial (Bluetooth, the Flex station, the router, the
   setup hotspot `<callsign>-esp-dial-setup`).
2. Wi-Fi: up to 4 networks and their passwords (typed with the echo off).
   The dial joins the strongest. Leave it blank to set Wi-Fi on the dial's
   own setup network instead.
3. The start mode: Flex Controller, Flex TRX (the default), UberSDR
   Controller, UberSDR Receiver or OWRX Receiver.
4. The Flex radio's IP (blank = discovery on the same subnet).
5. UberSDR and OpenWebRX servers (both may be blank), and your Maidenhead
   locator (`JO62` or `JO62qm`): the OpenWebRX list's distances.
6. Optional extras, each `[y/N]`: the LP-500 / LP-700 wattmeter
   (LP-700-Server address), the SPE amplifier (spe-remote address),
   WireGuard (reads the dial's `.conf` file, or type the values) and
   SmartLink (signs in with your FlexRadio account, or paste a token).
7. A summary (secrets shown as "(set)"), then the serial port from a list,
   whether to erase the whole flash first (yes for a new dial), and
   **Proceed? [Y/n]**.

esptool: on macOS it offers `brew install esptool` (pip `--user` if there is
no Homebrew); on Windows and Linux pip `--user`; on a Pi with PEP 668 it
retries with `--break-system-packages`. If none works it prints the command
to run by hand.

Other uses:

| Command | Does |
| --- | --- |
| `python3 install.py --settings-only` | Rewrites only the settings; the firmware stays |
| `python3 install.py --smartlink` | Signs in to SmartLink and prints the token for the setup page (see [SmartLink token](#smartlink-token-or-smartlink-sign-in-again)) |
| `python3 install.py --save cfg.bin` | Writes the settings block (for 0x800000) to a file; flashes nothing |
| `python3 install.py --ota DIAL_IP` | Updates a running dial over Wi-Fi |
| `--port PORT` | Skips the port list |

## SmartLink token (or "SmartLink: sign in again")

The dial reaches a Flex over SmartLink with a token from your FlexRadio
account, not with the password. Get the token on the Mac with `install.py`
and paste it into the dial's setup page. Nothing is needed in SmartSDR or
on the FlexRadio website.

Do this when you skipped SmartLink at install time, or when the dial shows
**SmartLink: sign in again** (FlexRadio refused the saved token) or
**SmartLink: no token**.

1. In Terminal, go to the install folder:
   `cd ~/Downloads/esp-rs-master/install`
2. Run `python3 install.py --smartlink`. It flashes nothing and changes no
   settings.
3. Type the e-mail and password of your FlexRadio (SmartLink) account, the
   same login as in SmartSDR. The password goes to FlexRadio's sign-in
   server only and is not saved.
4. It prints a long token. Select all of it and copy it (Cmd+C).
5. In Safari, open the dial's setup page: http://&lt;dial IP&gt;/ (the IP is on
   the dial screen's bottom line; the Mac must be on the same Wi-Fi). Or
   use the setup hotspot (see [Later changes](#later-changes)).
6. In the **SmartLink** box: paste the token into **Account token**
   (Cmd+V), choose **Auto**, and type the radio's name or serial in
   **Radio** (blank = the account's first radio). Click **Save and
   restart**.
7. On the dial, on a Flex screen: menu → Network → **SmartLink radio** lists
   the account's radios; tap yours.

If you sign in to SmartSDR with Google or Apple instead of an e-mail and
password, step 3 is refused ("Sign-in refused"): this sign-in works only
with an e-mail and password account.

## Update a dial over Wi-Fi

No USB needed once a dial runs v0.2.0 or later (it keeps its settings):

```bash
python3 install.py --ota 192.168.1.50
```

The dial's address is on its screen's bottom line. The dial checks the
image, writes it to its spare slot (about 95 s), restarts into it, and goes
back to the old firmware by itself if the new one doesn't stay up 30 s.
The same works from the dial's setup page (Firmware box) and, once a
release is online, from the dial's menu (Firmware: it checks at once and offers Install).

`release.sh [site|shack]` puts the app image and the manifest the dial reads
(`esp-dial/<build>.json`) into the vu2cpl.github.io clone. Bump `version`
in `Cargo.toml` first: a dial offers only a later version.

## If the dial doesn't answer on USB

A dial with other firmware (the factory demo runs USB HID) needs download
mode: switch it off, push a pin into the hole next to the USB-C port (BOOT)
and hold it, switch on, let go. Then run the installer again.

## Later changes

Hold the screen for 5 seconds while the dial runs (or menu, Restart, Wi-Fi
setup). It restarts into the hotspot **&lt;callsign&gt;-esp-dial-setup** (password
**vu2cpl1234**); open **http://192.168.71.1**. Once the dial is on Wi-Fi the
same page is at http://&lt;dial IP&gt;/ (the IP is on the screen's bottom line).

## How the settings are written

The settings live in the `dialcfg` partition at 0x800000 (`partitions.csv`,
`src/settings.rs`): two 4 KB slots. The installer writes slot 0 as
`KD2\n`, sequence 1, length and CRC-32 (each u32 little-endian), then the
text `KD1\n` and `key=value` lines; slot 1 is left erased. Keys it does not
write take the firmware's defaults.
