# minimp3

The music player's MP3 decoder (`src/media.rs`): `minimp3.h` from
[lieff/minimp3](https://github.com/lieff/minimp3), CC0 1.0 (`LICENSE`),
copied from the `minimp3-sys` 0.3.2 crate. `build.rs` compiles
`minimp3_esp.c` with the Xtensa gcc, Layer III only, no SIMD.

**Why C:** the pure-Rust port (`nanomp3-core` 0.2) stops the Xtensa LLVM
backend ("Cannot select: i32 = Constant<4608>" in `mp3dec_decode_frame`,
12-12-2026). The gcc build of the C original has no such problem.

**One change** (marked `ESP DIAL PATCH`): `mp3dec_decode_frame` kept its
~16 KB `mp3dec_scratch_t` on the stack, more than core 0 can spare. It now
uses the buffer `minimp3_scratch` points to, which the firmware sets to a
PSRAM buffer before the first decode (one decoder only).
