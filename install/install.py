#!/usr/bin/env python3
"""Knob Dial site installer: program a dial from scratch at a new place.

Runs on macOS, Windows and Linux (Raspberry Pi too) with Python 3.8+.
It flashes the prebuilt site firmware (knob-dial-site.bin, next to this
script) and writes the dial's settings in the same pass, so the dial joins
Wi-Fi and finds the radio on its first boot.

The site build has no Home Assistant page and no shack addresses. Flex,
UberSDR, OpenWebRX, WireGuard and SmartLink are in it; the LP-500 / LP-700
wattmeter and the SPE amplifier meters are optional and stay off unless you
switch them on here or on the dial's setup page.

    python3 install.py                 ask the questions, then flash
    python3 install.py --settings-only rewrite only the settings, keep the firmware
    python3 install.py --smartlink     sign in to SmartLink and print the token
    python3 install.py --save cfg.bin  write the settings block to a file, flash nothing
    python3 install.py --ota 192.168.1.50
                                       update a dial over Wi-Fi (no USB; it keeps its settings)

On Windows use `py install.py`. Every answer can be changed later on the
dial's setup page: hold the screen for 5 seconds while the dial runs (or
menu, Restart, Wi-Fi setup), join <callsign>-knob-dial-setup (password
vu2cpl1234; knob-dial-setup without a callsign) and open http://192.168.71.1.

Passwords and keys are typed with the echo off and only go into the dial's
flash. The SmartLink password goes to FlexRadio's sign-in server (Auth0)
and nowhere else; the dial keeps only the token it gets back.
"""
import argparse
import re
import http.client
import getpass
import glob
import json
import os
import platform
import shutil
import struct
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
IMAGE = os.path.join(HERE, "knob-dial-site.bin")

# Flash layout (partitions.csv, src/settings.rs).
SETTINGS_AT = 0x800000
SLOT_BYTES = 0x1000
MAX_TEXT = 3072
NETS = 4

# SmartLink sign-in: FlexRadio's Auth0 tenant and the SmartSDR client id,
# the same login the dial's portal hint points to.
AUTH0_URL = "https://frtest.auth0.com/oauth/token"
AUTH0_CLIENT = "4Y9fEIIsVYyQo5u6jr7yBWc4lV5ugC2m"

START_MODES = [
    (0, "Flex Controller (tune a FlexRadio)"),
    (3, "Flex TRX (Flex with the dial's speaker and mic)"),
    (1, "UberSDR Controller"),
    (2, "UberSDR Receiver (the dial plays the audio)"),
    (4, "OWRX Receiver (OpenWebRX)"),
]

# Longest value each setting holds (src/settings.rs).
LIMITS = {
    "ssid": 32, "pass": 64, "flex_host": 40, "uber_server": 72, "owrx_server": 72, "locator": 6, "callsign": 12,
    "lp700_host": 40, "spe_host": 40, "wg_addr": 24, "wg_key": 48, "wg_peer": 48,
    "wg_psk": 48, "wg_endpoint": 64, "sl_token": 96, "sl_radio": 24,
}


# ---------------------------------------------------------------- prompts

def say(msg=""):
    print(msg, flush=True)


def die(msg):
    say("\nERROR: " + msg)
    sys.exit(1)


def ask(prompt, default=""):
    shown = f" [{default}]" if default else ""
    try:
        v = input(f"{prompt}{shown}: ").strip()
    except EOFError:
        v = ""
    return v or default


def ask_yes(prompt, default=True):
    hint = "[Y/n]" if default else "[y/N]"
    while True:
        try:
            v = input(f"{prompt} {hint} ").strip().lower()
        except EOFError:
            v = ""
        if not v:
            return default
        if v in ("y", "yes"):
            return True
        if v in ("n", "no"):
            return False


def ask_secret(prompt, allow_blank=True):
    while True:
        v = getpass.getpass(f"{prompt}: ")
        if v or allow_blank:
            return v


def ask_choice(prompt, options, default=0):
    """options: list of labels. Returns the index."""
    say(prompt)
    for i, label in enumerate(options, 1):
        say(f"  {i}) {label}")
    while True:
        v = ask("Choose", str(default + 1))
        if v.isdigit() and 1 <= int(v) <= len(options):
            return int(v) - 1


def fits(key, value):
    lim = LIMITS.get(key.rstrip("234"), None)
    if "\n" in value or "\r" in value:
        say("  That has a line break in it; try again.")
        return False
    if lim and len(value.encode()) > lim:
        say(f"  Too long: the dial keeps at most {lim} characters here.")
        return False
    return True


def ask_fit(key, prompt, default=""):
    while True:
        v = ask(prompt, default)
        if fits(key, v):
            return v


def ask_needed(key, prompt):
    """Like ask_fit, but blank is not an answer."""
    while True:
        v = ask_fit(key, prompt)
        if v:
            return v
        say("  Needed: the dial has no address to fall back on.")


def ask_secret_fit(key, prompt):
    while True:
        v = ask_secret(prompt)
        if fits(key, v):
            return v


# --------------------------------------------------------------- platform

def detect_platform():
    sysname = platform.system()
    if sysname == "Darwin":
        return "macos"
    if sysname == "Windows":
        return "windows"
    if sysname == "Linux":
        try:
            with open("/proc/cpuinfo") as f:
                cpu = f.read().lower()
            if "raspberry pi" in cpu or "bcm27" in cpu:
                return "pi"
        except OSError:
            pass
        try:
            with open("/proc/device-tree/model") as f:
                if "raspberry pi" in f.read().lower():
                    return "pi"
        except OSError:
            pass
        return "linux"
    return "linux"


NAMES = {"macos": "macOS", "windows": "Windows", "pi": "Raspberry Pi", "linux": "Linux"}


def confirm_platform():
    p = detect_platform()
    if ask_yes(f"Auto-detected: {NAMES[p]}. Is this correct?"):
        return p
    while True:
        v = ask("Which is it? (macos / windows / pi / linux)").lower()
        if v in NAMES:
            return v


# ---------------------------------------------------------------- esptool

def esptool_cmd():
    """The command that runs esptool here, or None."""
    try:
        import esptool  # noqa: F401
        return [sys.executable, "-m", "esptool"]
    except ImportError:
        pass
    for name in ("esptool", "esptool.py"):
        path = shutil.which(name)
        if path:
            return [path]
    return None


def pip_install(plat):
    base = [sys.executable, "-m", "pip", "install", "--user", "--upgrade", "esptool"]
    say("$ " + " ".join(base))
    r = subprocess.run(base, capture_output=True, text=True)
    out = r.stdout + r.stderr
    if r.returncode != 0 and "externally-managed-environment" in out:
        if plat in ("pi", "linux"):
            say("This Python refuses pip installs (PEP 668); retrying with --break-system-packages.")
            r = subprocess.run(base + ["--break-system-packages"], capture_output=True, text=True)
            out = r.stdout + r.stderr
    if r.returncode != 0:
        say(out[-1500:])
    return r.returncode == 0


def ensure_esptool(plat):
    cmd = esptool_cmd()
    if cmd:
        return cmd
    say("\nesptool (Espressif's flasher) is not installed.")
    if plat == "macos":
        if shutil.which("brew"):
            if ask_yes("Install it with Homebrew (brew install esptool)?"):
                subprocess.run(["brew", "install", "esptool"])
        else:
            say("Homebrew is not installed; using pip instead.")
            if ask_yes("Install esptool with pip --user?"):
                pip_install(plat)
    elif plat == "windows":
        if ask_yes("Install esptool with pip --user?"):
            pip_install(plat)
    else:
        if ask_yes("Install esptool with pip --user?"):
            pip_install(plat)
    # pip --user may have put it where this Python already looks.
    import importlib
    import site
    importlib.invalidate_caches()
    try:
        user_site = site.getusersitepackages()
        if user_site not in sys.path:
            sys.path.append(user_site)
    except Exception:
        pass
    cmd = esptool_cmd()
    if cmd:
        return cmd
    say("\nesptool is still not available. Install it yourself, then run this again:")
    if plat == "macos":
        say("    brew install esptool        (or: python3 -m pip install --user esptool)")
    elif plat == "windows":
        say("    py -m pip install --user esptool")
    elif plat == "pi":
        say("    python3 -m pip install --user --break-system-packages esptool")
        say("    (or: sudo apt install esptool, if your release has esptool 4.x or newer)")
    else:
        say("    python3 -m pip install --user esptool   (or your distribution's esptool package)")
    if plat != "windows" and not shutil.which("pip3") and not shutil.which("pip"):
        say("pip is missing too. On a Pi / Debian: sudo apt install python3-pip")
    sys.exit(1)


def esptool_major(cmd):
    r = subprocess.run(cmd + ["version"], capture_output=True, text=True)
    for word in (r.stdout + r.stderr).replace("v", " ").split():
        if word[:1].isdigit() and "." in word:
            try:
                return int(word.split(".")[0])
            except ValueError:
                pass
    return 4


def sub(major, name):
    """esptool 5 spells its commands with dashes, 4 with underscores."""
    return name if major >= 5 else name.replace("-", "_")


# ------------------------------------------------------------------ ports

def list_ports():
    """[(device, description)], the dial's USB first."""
    ports = []
    try:
        from serial.tools import list_ports as lp
        for p in lp.comports():
            desc = p.description or ""
            if p.vid == 0x303A:
                desc = (desc + " (Espressif USB: likely the dial)").strip()
            ports.append((p.device, desc))
    except ImportError:
        pats = ["/dev/cu.usbmodem*", "/dev/cu.usbserial*", "/dev/ttyACM*", "/dev/ttyUSB*"]
        for pat in pats:
            for d in sorted(glob.glob(pat)):
                ports.append((d, ""))
    ports = [p for p in ports if "Bluetooth" not in p[0] and "debug-console" not in p[0]]
    ports.sort(key=lambda p: (0 if "Espressif" in p[1] or "usbmodem" in p[0] or "ACM" in p[0] else 1, p[0]))
    return ports


def chip_mac(esp, major, port, baud):
    """Read the chip on `port`: its MAC, or None (no ESP32-S3 answered)."""
    cmd = esp + ["--chip", "esp32s3", "--port", port, "--baud", baud, sub(major, "read-mac")]
    say("$ " + " ".join(cmd))
    r = subprocess.run(cmd, capture_output=True, text=True)
    for line in (r.stdout + r.stderr).splitlines():
        if line.strip().upper().startswith("MAC:"):
            return line.split(":", 1)[1].strip()
    say((r.stdout + r.stderr).strip()[-600:])
    return None


def pick_port():
    while True:
        ports = list_ports()
        if len(ports) == 1:
            d, desc = ports[0]
            say(f"Serial port: {d} {desc}")
            if ask_yes("Use it?"):
                return d
        elif ports:
            i = ask_choice("More than one serial port. Which one is the dial?",
                           [f"{d}  {desc}" for d, desc in ports] + ["Look again"])
            if i < len(ports):
                return ports[i][0]
            continue
        else:
            say("No serial port found. Plug the dial in with a USB-C data cable.")
            say("(If it still doesn't show: hold BOOT, tap RESET, let go of BOOT.)")
        if not ask_yes("Look again?"):
            sys.exit(1)


# --------------------------------------------------------------- settings

def settings_text(cfg):
    lines = ["KD1"]
    for k, v in cfg.items():
        lines.append(f"{k}={v}")
    text = "\n".join(lines) + "\n"
    data = text.encode()
    if len(data) > MAX_TEXT:
        die(f"The settings come to {len(data)} bytes; the dial holds {MAX_TEXT}.")
    return data


def settings_block(cfg):
    """Both settings slots, as the dial's flash holds them (src/settings.rs):
    slot 0 = b"KD2\\n", seq, len, crc32 (all u32 little-endian), the text;
    slot 1 erased, so slot 0 is the newest."""
    text = settings_text(cfg)
    head = b"KD2\n" + struct.pack("<III", 1, len(text), zlib.crc32(text) & 0xFFFFFFFF)
    slot0 = head + text
    slot0 += b"\xff" * (SLOT_BYTES - len(slot0))
    return slot0 + b"\xff" * SLOT_BYTES


def parse_wg_conf(path):
    """Address, PrivateKey, PublicKey, PresharedKey, Endpoint from a
    WireGuard client config file."""
    out, sect = {}, ""
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.split("#", 1)[0].strip()
            if line.startswith("["):
                sect = line.lower()
                continue
            if "=" not in line:
                continue
            k, v = (x.strip() for x in line.split("=", 1))
            k = k.lower()
            if sect == "[interface]" and k == "address":
                out["wg_addr"] = v.split(",")[0].strip()
            elif sect == "[interface]" and k == "privatekey":
                out["wg_key"] = v
            elif sect == "[peer]" and k == "publickey":
                out["wg_peer"] = v
            elif sect == "[peer]" and k == "presharedkey":
                out["wg_psk"] = v
            elif sect == "[peer]" and k == "endpoint":
                out["wg_endpoint"] = v
    return out


def smartlink_login():
    """Sign in to SmartLink; returns the refresh token or ''."""
    say("\nSmartLink sign-in (your FlexRadio account). The password goes to")
    say("FlexRadio's sign-in server only; it is not saved anywhere.")
    user = ask("SmartLink e-mail")
    if not user:
        return ""
    pw = ask_secret("SmartLink password", allow_blank=False)
    body = json.dumps({
        "grant_type": "http://auth0.com/oauth/grant-type/password-realm",
        "realm": "Username-Password-Authentication",
        "username": user,
        "password": pw,
        "client_id": AUTH0_CLIENT,
        "scope": "openid email given_name family_name profile picture offline_access",
    }).encode()
    req = urllib.request.Request(AUTH0_URL, data=body, headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            reply = json.load(r)
    except urllib.error.HTTPError as e:
        try:
            msg = json.load(e).get("error_description", "")
        except Exception:
            msg = ""
        say(f"Sign-in refused ({e.code}) {msg}")
        return ""
    except Exception as e:
        say(f"Sign-in failed: {e}")
        return ""
    tok = reply.get("refresh_token", "")
    if not tok:
        say("Signed in, but no token came back.")
    elif len(tok) > LIMITS["sl_token"]:
        say(f"The token is {len(tok)} characters; the dial keeps {LIMITS['sl_token']}.")
        return ""
    return tok


def questions(settings_only):
    cfg = {}
    say("\n--- This dial ---------------------------------------------------")
    cfg["callsign"] = ask_fit("callsign", "Your callsign or name (names the dial, e.g. VU2CPL; blank = none)")
    call = re.sub(r"[^a-z0-9]", "-", cfg["callsign"].strip().lower())
    hotspot = f"{call}-knob-dial-setup" if call else "knob-dial-setup"
    say("\n--- Wi-Fi -------------------------------------------------------")
    say("Up to 4 networks; the dial joins the strongest it can see.")
    say("Leave the name blank to skip: the dial then opens its setup network")
    say(f"{hotspot} (password vu2cpl1234, page http://192.168.71.1).")
    n = 0
    while n < NETS:
        ssid = ask_fit("ssid", f"Wi-Fi network {n + 1} name" + (" (blank = no more)" if n else ""))
        if not ssid:
            break
        pw = ask_secret_fit("pass", f"Password for {ssid} (blank = open network)")
        sfx = "" if n == 0 else str(n + 1)
        cfg["ssid" + sfx] = ssid
        cfg["pass" + sfx] = pw
        n += 1

    say("\n--- What the dial does at power-on --------------------------------")
    # Flex TRX (the dial on its own, with speaker and mic) by default.
    i = ask_choice("Start mode:", [label for _, label in START_MODES], default=1)
    cfg["start_mode"] = START_MODES[i][0]

    say("\n--- FlexRadio -----------------------------------------------------")
    cfg["backend"] = "flex"
    cfg["flex_host"] = ask_fit("flex_host", "Radio IP (blank = find it by its broadcast, same subnet)")

    say("\n--- UberSDR / OpenWebRX --------------------------------------------")
    say("Blank is fine: the dial's menu (Choose receiver) lists public ones.")
    cfg["uber_server"] = ask_fit("uber_server", "UberSDR server (e.g. http://192.168.1.50:8080)")
    cfg["owrx_server"] = ask_fit("owrx_server", "OpenWebRX server (e.g. https://rf.siritech.net)")
    while True:
        loc = ask_fit("locator", "Your Maidenhead locator, for receiver distances (e.g. JO62 or JO62qm; blank = none)")
        if not loc or re.fullmatch(r"[A-Ra-r]{2}[0-9]{2}([A-Xa-x]{2})?", loc):
            cfg["locator"] = loc
            break
        print("  That isn't a locator: two letters, two digits, and optionally two more letters.")

    say("\n--- Optional extras -------------------------------------------------")
    if ask_yes("LP-500 / LP-700 wattmeter on the TX screen (needs LP-700-Server)?", False):
        cfg["lp700_on"] = 1
        cfg["lp700_host"] = ask_needed("lp700_host", "LP-700-Server address (e.g. 192.168.1.20; add :port if not 8089)")
    else:
        cfg["lp700_on"] = 0
    if ask_yes("SPE Expert amplifier on the TX screen (needs spe-remote)?", False):
        cfg["spe_on"] = 1
        cfg["spe_host"] = ask_needed("spe_host", "spe-remote address (e.g. 192.168.1.20; add :port if not 8888)")
    else:
        cfg["spe_on"] = 0

    if ask_yes("WireGuard VPN (reach a Flex at home from away)?", False):
        path = ask("WireGuard config file for the dial (blank = type the values)")
        wg = {}
        if path:
            try:
                wg = parse_wg_conf(os.path.expanduser(path))
            except OSError as e:
                say(f"  Can't read it: {e}")
        if not wg.get("wg_addr"):
            wg["wg_addr"] = ask_fit("wg_addr", "Dial's tunnel address (Address, e.g. 192.168.4.20/32)")
        if not wg.get("wg_key"):
            wg["wg_key"] = ask_secret_fit("wg_key", "Dial's private key (PrivateKey)")
        if not wg.get("wg_peer"):
            wg["wg_peer"] = ask_fit("wg_peer", "Server's public key (PublicKey under [Peer])")
        if "wg_psk" not in wg and not path:
            wg["wg_psk"] = ask_secret_fit("wg_psk", "Preshared key (blank = none)")
        if not wg.get("wg_endpoint"):
            wg["wg_endpoint"] = ask_fit("wg_endpoint", "Server (Endpoint, e.g. vpn.example.net:51820)")
        for k, v in wg.items():
            if not fits(k, v):
                die(f"{k} from the config file doesn't fit the dial.")
        i = ask_choice("Use the tunnel:", ["Auto: only when the radio isn't reachable directly", "Always"])
        cfg["wg_mode"] = 1 + i
        cfg.update(wg)
    else:
        cfg["wg_mode"] = 0

    if ask_yes("SmartLink (reach a Flex over the internet without a VPN)?", False):
        tok = ""
        if ask_yes("Sign in now with your SmartLink account?"):
            tok = smartlink_login()
        if not tok:
            tok = ask_secret_fit("sl_token", "SmartLink token (blank = set it later on the setup page)")
        cfg["sl_token"] = tok
        cfg["sl_radio"] = ask_fit("sl_radio", "Radio name or serial (blank = the account's first radio)")
        i = ask_choice("Use SmartLink:", ["Auto: only when the radio isn't on this network", "Always"])
        cfg["sl_mode"] = 1 + i
    else:
        cfg["sl_mode"] = 0

    return {k: v for k, v in cfg.items()}


SECRET = ("pass", "wg_key", "wg_psk", "sl_token")


def show(cfg):
    say("\n--- Summary ---------------------------------------------------------")
    for k, v in cfg.items():
        if any(k.startswith(s) for s in SECRET):
            v = "(set)" if v else "(none)"
        elif v == "":
            v = "(blank)"
        say(f"  {k:12} {v}")


# -------------------------------------------------------------------- OTA

def app_part(data):
    """The app image from a merged image (partition table magic at 0x8000),
    or the data as it is."""
    if len(data) > 0x10000 and data[0x8000:0x8002] == b"\xaa\x50":
        return data[0x10000:]
    return data


def ota(host, image):
    """Send the firmware to a running dial's /update (src/ota.rs)."""
    with open(image, "rb") as f:
        data = app_part(f.read())
    if data[:1] != b"\xe9":
        die(f"{image} is not an ESP32 firmware image.")
    name = data[80:112].split(b"\0")[0].decode(errors="replace")
    ver = data[48:80].split(b"\0")[0].decode(errors="replace")
    host = host.replace("http://", "").strip("/")
    say(f"Sending {name} {ver} ({len(data)} bytes) to http://{host}/update")
    if not ask_yes("Proceed?"):
        say("Nothing sent.")
        return
    conn = http.client.HTTPConnection(host, timeout=60)
    try:
        conn.putrequest("POST", "/update")
        conn.putheader("Content-Type", "application/octet-stream")
        conn.putheader("Content-Length", str(len(data)))
        conn.endheaders()
        step = 16384
        for i in range(0, len(data), step):
            conn.send(data[i:i + step])
            pct = min(100, (i + step) * 100 // len(data))
            print(f"\r  sent {pct}%", end="", flush=True)
        say("\n  waiting for the dial to check it...")
        r = conn.getresponse()
        msg = r.read().decode(errors="replace")
    except OSError as e:
        die(f"Could not send it: {e}")
    finally:
        conn.close()
    say(("  " if r.status == 200 else "  REFUSED: ") + msg)
    if r.status != 200:
        sys.exit(1)
    say("The dial restarts into the new firmware. If it doesn't stay up for")
    say("30 s, it goes back to the old one by itself.")


# ------------------------------------------------------------------ flash

def run(cmd):
    say("$ " + " ".join(cmd))
    r = subprocess.run(cmd)
    if r.returncode != 0:
        die("esptool failed (see above). Check the cable and the port, then try again.\n"
            "If the dial doesn't answer: hold BOOT, tap RESET, let go of BOOT, and run this again.")


def main():
    ap = argparse.ArgumentParser(description="Program a Knob Dial for a new site.")
    ap.add_argument("--settings-only", action="store_true", help="write only the settings, keep the firmware")
    ap.add_argument("--smartlink", action="store_true", help="sign in to SmartLink and print the token")
    ap.add_argument("--save", metavar="FILE", help="write the settings block to FILE and flash nothing")
    ap.add_argument("--ota", metavar="DIAL_IP", help="update a dial over Wi-Fi instead of USB (keeps its settings)")
    ap.add_argument("--port", help="the dial's serial port (default: pick from a list)")
    ap.add_argument("--image", default=IMAGE, help="firmware image (default: knob-dial-site.bin here)")
    ap.add_argument("--baud", default="921600")
    a = ap.parse_args()

    say("Knob Dial site installer")
    say("========================")

    if a.smartlink:
        tok = smartlink_login()
        if tok:
            say("\nToken (paste it into the dial's setup page, SmartLink, Token):\n")
            say(tok)
        return

    if a.ota:
        if not os.path.isfile(a.image):
            die(f"No firmware image at {a.image}.")
        ota(a.ota, a.image)
        return

    flash_fw = not a.settings_only and not a.save
    if flash_fw and not os.path.isfile(a.image):
        die(f"No firmware image at {a.image}.")

    plat = None
    if not a.save:
        plat = confirm_platform()

    cfg = questions(a.settings_only)
    show(cfg)
    block = settings_block(cfg)

    if a.save:
        with open(a.save, "wb") as f:
            f.write(block)
        say(f"\nSaved the settings block to {a.save} ({len(block)} bytes, for 0x{SETTINGS_AT:x}).")
        return

    esp = ensure_esptool(plat)
    major = esptool_major(esp)
    port = a.port or pick_port()

    # Which chip is this? Asked before anything is written: a wrong port
    # (another USB device, or the other dial) stops here.
    mac = chip_mac(esp, major, port, a.baud)
    if not mac:
        die(f"No ESP32-S3 answered on {port}: not the dial, or it needs download mode\n"
            "(hold BOOT, tap RESET, let go of BOOT) - or pick another port.")
    say(f"\nFound an ESP32-S3 on {port}, MAC {mac}.")
    if not ask_yes("Is this the dial to program?"):
        say("Nothing written.")
        return

    say("")
    if flash_fw:
        erase = ask_yes("Erase the whole flash first (a clean start; removes anything on it)?")
        say(f"\nAbout to write the site firmware and these settings to the dial on {port}.")
    else:
        erase = False
        say(f"\nAbout to write only these settings to the dial on {port} (the firmware stays).")
    if not ask_yes("Proceed?"):
        say("Nothing written.")
        return

    base = esp + ["--chip", "esp32s3", "--port", port, "--baud", a.baud]
    if erase:
        run(base + [sub(major, "erase-flash")])
    fd, cfg_path = tempfile.mkstemp(suffix=".bin", prefix="dialcfg-")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(block)
        args = [sub(major, "write-flash"), "--flash-size", "16MB"]
        if flash_fw:
            args += ["0x0", a.image]
        args += [f"0x{SETTINGS_AT:x}", cfg_path]
        run(base + args)
    finally:
        os.remove(cfg_path)

    say("\nDone. The dial restarts on its own (if not, press RESET or unplug it).")
    if any(k == "ssid" for k in cfg):
        say("It joins your Wi-Fi; its address shows on the screen's bottom line.")
    else:
        call = re.sub(r"[^a-z0-9]", "-", cfg.get("callsign", "").strip().lower())
        say(f"No Wi-Fi given: join {call + '-' if call else ''}knob-dial-setup (password vu2cpl1234)")
        say("and open http://192.168.71.1 to finish the setup.")
    say("To change settings later: hold the screen 5 s, join the setup network,")
    say("open http://192.168.71.1.")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        say("\nStopped; nothing more written.")
        sys.exit(130)
