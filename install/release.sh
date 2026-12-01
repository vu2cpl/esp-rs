#!/usr/bin/env bash
# Put a firmware release where the dials' menu (Firmware, Check) finds it:
# the app image and the manifest the dial reads (src/ota.rs),
#   <site repo>/knob-dial/<build>.json  {"version","path","size"}
#   <site repo>/knob-dial/knob-dial-<build>-<version>.bin
# in a local clone of vu2cpl.github.io (vu2cpl.com). It commits nothing:
# check, then commit and push the site repo yourself.
#
#   install/release.sh site            (default)
#   install/release.sh shack
# Bump `version` in Cargo.toml first: a dial offers only a later version.
set -euo pipefail
cd "$(dirname "$0")/.."
BUILD="${1:-site}"
SITE_REPO="${SITE_REPO:-$HOME/projects/vu2cpl.github.io}"
[ -d "$SITE_REPO/.git" ] || { echo "No site repo at $SITE_REPO (set SITE_REPO)" >&2; exit 1; }
[ -f ~/export-esp.sh ] && . ~/export-esp.sh
VER=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)
if [ -d /Volumes/HUB_NVME ]; then BASE=/Volumes/HUB_NVME/claude-scratch/esp-rs; else BASE=.; fi
case "$BUILD" in
  site)  T="$BASE/target-site"; FEAT=(--features site) ;;
  shack) T="$BASE/target-shack"; FEAT=() ;;
  *) echo "usage: $0 [site|shack]" >&2; exit 1 ;;
esac
CARGO_TARGET_DIR="$T" cargo build --release ${FEAT[@]+"${FEAT[@]}"}
OUT="$SITE_REPO/knob-dial"
mkdir -p "$OUT"
BIN="knob-dial-$BUILD-$VER.bin"
espflash save-image --chip esp32s3 --flash-size 16mb --partition-table partitions.csv \
  --target-app-partition ota_0 "$T/xtensa-esp32s3-none-elf/release/knob-dial" "$OUT/$BIN"
SIZE=$(wc -c < "$OUT/$BIN" | tr -d ' ')
printf '{"version": "%s", "path": "/knob-dial/%s", "size": %s}\n' "$VER" "$BIN" "$SIZE" > "$OUT/$BUILD.json"
echo "Wrote $OUT/$BIN ($SIZE B) and $OUT/$BUILD.json:"
cat "$OUT/$BUILD.json"
echo "Next: check them, then commit and push $SITE_REPO."
