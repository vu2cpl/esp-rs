# tls12test

Builds the dial's TLS 1.2 client (`src/tls12.rs`, compiled here unchanged)
for the Mac, so it can be tested before flashing.

- `tls12test HOST PORT`: HTTPS GET against any TLS 1.2 server.
- `tls12test IP PORT wan|gui|state HANDLE SECS`: the SmartLink radio link.
  The handle comes from `tools/flex/smartlink_probe.py --run`. `wan` only
  validates, `gui` sends the dial's Flex TRX opening with a **test** client
  id (never the dial's), `state` lists the radio's clients and slices.

Build from outside the repo folder, so the firmware's `.cargo/config.toml`
and `rust-toolchain.toml` don't apply:

```bash
cd /Volumes/HUB_NVME/claude-scratch/esp-rs && RUSTFLAGS="" CARGO_TARGET_DIR=/Volumes/HUB_NVME/claude-scratch/esp-rs/tls12test-target cargo +stable build --release --manifest-path ~/projects/esp-rs/tools/tls12test/Cargo.toml
```

Then, for example:

```bash
TLS12_MODE=state python3 ~/projects/esp-rs/tools/flex/smartlink_probe.py 6400 --run /Volumes/HUB_NVME/claude-scratch/esp-rs/tls12test-target/release/tls12test --secs 6
```

First use 2026-12-01: the radio link worked from the Mac before the dial.
