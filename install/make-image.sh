#!/usr/bin/env bash
# Rebuild install/knob-dial-site.bin: the site firmware (`--features site`)
# merged with its bootloader and partition table into one image for 0x0,
# which install.py flashes with esptool.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -f ~/export-esp.sh ] && . ~/export-esp.sh
# Its own target dir, so it doesn't rebuild the shack build each time.
if [ -d /Volumes/HUB_NVME ]; then T=/Volumes/HUB_NVME/claude-scratch/esp-rs/target-site; else T=target-site; fi
CARGO_TARGET_DIR="$T" cargo build --release --features site
espflash save-image --chip esp32s3 --merge --skip-padding --flash-size 16mb \
  --partition-table partitions.csv --target-app-partition ota_0 \
  "$T/xtensa-esp32s3-none-elf/release/knob-dial" install/knob-dial-site.bin
ls -l install/knob-dial-site.bin
