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
and `tx.png` (the TX screen with four sample transmissions)
into the folder given (default `out`). The HA content is sample data in
`src/sample.txt`, in the format HA's template returns (`src/ha_pages.j2`).
