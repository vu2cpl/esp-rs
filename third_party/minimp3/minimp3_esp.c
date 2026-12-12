/* The dial's MP3 decoder: minimp3 (CC0, lieff/minimp3, as shipped in the
 * minimp3-sys 0.3.2 crate), Layer III only, no SIMD. See README. */
#define MINIMP3_IMPLEMENTATION
#define MINIMP3_ONLY_MP3
#define MINIMP3_NO_SIMD
#include "minimp3.h"

void *minimp3_scratch;

size_t minimp3_scratch_size(void) { return sizeof(mp3dec_scratch_t); }
size_t minimp3_dec_size(void) { return sizeof(mp3dec_t); }
