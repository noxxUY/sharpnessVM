/* What both halves of the generated Neptune protocol expect from their project, reduced to memory buffers. */
#pragma once
#include <assert.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define unlikely(x) (x)
#define likely(x) (x)
extern bool npt_quiet;
#define npt_log(...) (npt_quiet ? 0 : (printf("  [npt] " __VA_ARGS__), printf("\n")))

typedef uint64_t npt_object_id;
typedef uint16_t npt_object_type;

struct npt_cs_encoder { uint8_t *cur, *end; bool fatal; };
struct npt_cs_decoder { const uint8_t *cur, *end; bool fatal, handle_miss; uint8_t *temp; size_t temp_used; };
#define TEMP_SIZE (1u << 20)

static inline void npt_cs_encoder_set_fatal(const struct npt_cs_encoder *e) { ((struct npt_cs_encoder *)e)->fatal = true; }
static inline void npt_cs_encoder_write(struct npt_cs_encoder *e, size_t size, const void *val, size_t val_size)
{
    if (size > (size_t)(e->end - e->cur)) { npt_cs_encoder_set_fatal(e); return; }
    memset(e->cur, 0, size);
    memcpy(e->cur, val, val_size);
    e->cur += size;
}

static inline void npt_cs_decoder_set_fatal(const struct npt_cs_decoder *d) { ((struct npt_cs_decoder *)d)->fatal = true; }
static inline bool npt_cs_decoder_get_fatal(const struct npt_cs_decoder *d) { return d->fatal; }
static inline void npt_cs_decoder_peek(const struct npt_cs_decoder *d, size_t size, void *val, size_t val_size)
{
    if (size > (size_t)(d->end - d->cur)) { npt_cs_decoder_set_fatal(d); memset(val, 0, val_size); return; }
    memcpy(val, d->cur, val_size);
}
static inline void npt_cs_decoder_read(struct npt_cs_decoder *d, size_t size, void *val, size_t val_size)
{
    npt_cs_decoder_peek(d, size, val, val_size);
    if (!d->fatal) d->cur += size;
}
static inline void *npt_cs_decoder_get_blob_storage(struct npt_cs_decoder *d, size_t size)
{
    return size > (size_t)(d->end - d->cur) ? NULL : (void *)d->cur;
}
static inline void *npt_cs_decoder_alloc_temp(struct npt_cs_decoder *d, size_t size)
{
    size = ((size ? size : 1) + 15) & ~(size_t)15;
    if (!d->temp || size > TEMP_SIZE - d->temp_used) { npt_cs_decoder_set_fatal(d); return NULL; }
    void *p = d->temp + d->temp_used;
    d->temp_used += size;
    return p;
}
static inline void *npt_cs_decoder_alloc_temp_array(struct npt_cs_decoder *d, size_t element, size_t count)
{
    if (count && element > TEMP_SIZE / count) { npt_cs_decoder_set_fatal(d); return NULL; }
    return npt_cs_decoder_alloc_temp(d, element * count);
}
static inline void npt_cs_decoder_reset_temp_pool(struct npt_cs_decoder *d) { d->temp_used = 0; }

static inline npt_object_id npt_object_get_id(const void *h) { return (uintptr_t)h; }
static inline void *npt_object_from_id(npt_object_id id) { return (void *)(uintptr_t)id; }
static inline npt_object_id npt_win32_handle_get_id(const void *h) { return (uintptr_t)h; }
static inline void *npt_win32_handle_from_id(npt_object_id id) { return (void *)(uintptr_t)id; }

/* The "wire": host.c runs one encoded command and returns the size of its reply, or -1 if it was refused. */
int host_execute(const void *cmd, size_t size, void *reply, size_t reply_cap);
/* Copies the first pixel of each quadrant of a staging texture. */
bool host_read_pixels(uint64_t context, uint64_t texture, uint32_t w, uint32_t h, uint32_t out[4]);
bool native_checks(void);
