/*
 * The C decoder of detools in the same program as `probe`, to compare them.
 * It has no limit on the new image and no SHA-256, and it writes single bytes
 * to flash.
 */

#include <stddef.h>
#include <stdint.h>

#include "detools.h"

struct parameters {
    uint8_t *old;
    size_t old_length;
    const uint8_t *patch;
    size_t patch_length;
    uint8_t *new_image;
    size_t new_capacity;
    uint8_t *window;
    size_t window_length;
    uint8_t *page;
    size_t page_length;
    uint8_t sha256[32];
    /* Written by the program. */
    uint32_t result;
    uint32_t new_size;
    uint32_t state_size;
};

#define PARAMETERS ((volatile struct parameters *)0x30000000)

static size_t old_offset;
static size_t new_offset;

static int old_read(void *argument, uint8_t *buffer, size_t size)
{
    for (size_t i = 0; i < size; i++) {
        buffer[i] = PARAMETERS->old[old_offset++];
    }
    return 0;
}

static int old_seek(void *argument, int offset)
{
    old_offset += offset;
    return 0;
}

static int new_write(void *argument, const uint8_t *buffer, size_t size)
{
    for (size_t i = 0; i < size; i++) {
        PARAMETERS->new_image[new_offset++] = buffer[i];
    }
    return 0;
}

static struct detools_apply_patch_t apply;

void start(void)
{
    volatile struct parameters *parameters = PARAMETERS;
    const uint8_t *patch = parameters->patch;
    size_t length = parameters->patch_length;
    int result = detools_apply_patch_init(&apply, old_read, old_seek, length, new_write, 0);

    for (size_t at = 0; at < length && result == 0; at += 64) {
        size_t chunk = length - at < 64 ? length - at : 64;
        result = detools_apply_patch_process(&apply, &patch[at], chunk);
    }
    if (result == 0) {
        result = detools_apply_patch_finalize(&apply);
    }
    parameters->state_size = sizeof(apply);
    parameters->result = result < 0;
    parameters->new_size = result < 0 ? 0 : result;
    extern void halt(void);
    halt();
}

__attribute__((noinline)) void halt(void)
{
    for (;;) {
        __asm__ volatile("");
    }
}

/* The base: the parameters and the copy loops, without the decoder. */
void start_base(void)
{
    uint8_t byte;
    old_seek(0, (int)PARAMETERS->patch_length);
    old_read(0, &byte, 1);
    new_write(0, &byte, 1);
    extern void halt(void);
    halt();
}
