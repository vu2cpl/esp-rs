/* Knob Dial build of libopus (decoder, fixed point, no malloc).
 * Included before every libopus source (-include). The pseudostack scratch
 * comes from the firmware (PSRAM, Rust side: opus_esp_scratch); the decoder
 * state is placed by the caller with opus_decoder_init, so opus_alloc is
 * never meant to run and returns NULL. */
#ifndef OPUS_ESP_H
#define OPUS_ESP_H
#include <stddef.h>
void *opus_esp_scratch(size_t size);
#define OVERRIDE_OPUS_ALLOC
#define OVERRIDE_OPUS_ALLOC_SCRATCH
#define OVERRIDE_OPUS_FREE
static inline void *opus_alloc(size_t size) { (void)size; return NULL; }
static inline void *opus_alloc_scratch(size_t size) { return opus_esp_scratch(size); }
static inline void opus_free(void *p) { (void)p; }
#endif
