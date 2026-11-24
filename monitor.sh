#!/usr/bin/env bash
# ============================================================
#  monitor.sh — serial log from a port picked LIVE (never pinned).
#  Ctrl-C to quit. Decodes panics against the last release build.
# ============================================================
set -euo pipefail
cd "$(dirname "$0")"
[[ -f "$HOME/export-esp.sh" ]] && . "$HOME/export-esp.sh"

shopt -s nullglob
if [[ "$(uname)" == "Darwin" ]]; then
  PORTS=(/dev/cu.usbmodem* /dev/cu.usbserial*)
else
  PORTS=(/dev/ttyACM* /dev/ttyUSB*)
fi
shopt -u nullglob

if   [[ ${#PORTS[@]} -eq 0 ]]; then
  echo "No serial ports found." >&2; exit 1
elif [[ ${#PORTS[@]} -eq 1 ]]; then
  PORT="${PORTS[0]}"; echo "Using only port: $PORT"
else
  echo "Multiple ports — select the dial:"
  select p in "${PORTS[@]}"; do [[ -n "${p:-}" ]] && PORT="$p" && break; done
fi
: "${PORT:?No port selected}"

ELF="${CARGO_TARGET_DIR:-target}/xtensa-esp32s3-none-elf/release/knob-dial"
ARGS=(--chip esp32s3 --port "$PORT")
[[ -f "$ELF" ]] && ARGS+=(--elf "$ELF")
exec espflash monitor "${ARGS[@]}"
