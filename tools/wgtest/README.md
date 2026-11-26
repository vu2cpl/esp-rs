# wgtest

Checks the dial's WireGuard code (`src/wg/proto.rs`, compiled here
unchanged) against [boringtun](https://github.com/cloudflare/boringtun),
Cloudflare's WireGuard implementation, acting as the server: the
handshake with and without a preshared key, packets both ways (1 byte to a
full 1392-byte payload), and refusal of replayed or damaged packets.

Run it from outside the repo folder, so the firmware's `.cargo/config.toml`
and `rust-toolchain.toml` don't apply:

```bash
cd /Volumes/HUB_NVME/claude-scratch/esp-rs && RUSTFLAGS="" CARGO_TARGET_DIR=/Volumes/HUB_NVME/claude-scratch/esp-rs/wgtest-target cargo +stable run --release --manifest-path ~/projects/esp-rs/tools/wgtest/Cargo.toml
```

It ends with `ALL OK`. First run: 2026-11-26, all passed.
