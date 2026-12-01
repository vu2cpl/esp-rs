#!/usr/bin/env bash
# ============================================================
#  flash.sh — build the firmware and flash it to a port picked LIVE.
#
#  Shack rule: never pin the serial port. Boards re-enumerate to different
#  /dev names (and CP2102s share serial 0001), so enumerate and pick each run.
#  This board uses native USB (/dev/cu.usbmodem*), no CP2102.
#
#  Usage:
#    ./flash.sh           # build release + flash + open the monitor
#    ./flash.sh --no-monitor
#
#  First flash only: the factory firmware runs USB HID, so put the board in
#  download mode: switch off, hold BOOT (pin in the hole next to USB-C),
#  switch on, let go.
# ============================================================
set -euo pipefail
cd "$(dirname "$0")"

MONITOR=1
[[ "${1:-}" == "--no-monitor" ]] && MONITOR=0

if [[ -f "$HOME/export-esp.sh" ]]; then
  # shellcheck disable=SC1091
  . "$HOME/export-esp.sh"
else
  echo "Xtensa toolchain not set up. Run: cargo install espup espflash --locked && espup install" >&2
  exit 1
fi

# ── enumerate serial ports (macOS + Linux) ────────────────
shopt -s nullglob
if [[ "$(uname)" == "Darwin" ]]; then
  PORTS=(/dev/cu.usbmodem* /dev/cu.usbserial*)
else
  PORTS=(/dev/ttyACM* /dev/ttyUSB*)
fi
shopt -u nullglob

if   [[ ${#PORTS[@]} -eq 0 ]]; then
  echo "No serial ports found. Is the dial plugged in and switched on?" >&2; exit 1
elif [[ ${#PORTS[@]} -eq 1 ]]; then
  PORT="${PORTS[0]}"; echo "Using only port: $PORT"
else
  echo "Multiple ports — select the dial:"
  select p in "${PORTS[@]}"; do [[ -n "${p:-}" ]] && PORT="$p" && break; done
fi
: "${PORT:?No port selected}"

# ── refuse a busy port (monitor or another app holding it) ──
if command -v lsof >/dev/null && lsof "$PORT" >/dev/null 2>&1; then
  echo "⚠  $PORT is busy:" >&2
  lsof "$PORT" | tail -n +2 >&2
  echo "   That may not be the dial at all. Close the app holding it or pick another port." >&2
  exit 1
fi

cargo build --release
ELF="${CARGO_TARGET_DIR:-target}/xtensa-esp32s3-none-elf/release/knob-dial"

# 16 MB flash, our partition table. Never --flash-mode qio on this board
# (it reset-loops); espflash's default DIO is right. The app goes to ota_0
# and "otadata" is erased, so the dial starts what was just written even
# after an update over Wi-Fi put the running firmware in ota_1.
ARGS=(--chip esp32s3 --flash-size 16mb --partition-table partitions.csv --target-app-partition ota_0 --erase-parts otadata --port "$PORT")
[[ $MONITOR -eq 1 ]] && ARGS+=(--monitor)
echo "→ espflash flash ${ARGS[*]} $ELF"
exec espflash flash "${ARGS[@]}" "$ELF"
