/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef SERICA_RUST_H
#define SERICA_RUST_H
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
    SR_VERSION = 1, SR_CAP_GLES = 1, SR_CAP_PREPARE_GLES = 2, SR_CAP_RENDER_CURRENT = 4,
    SR_CAP_CHECKPOINT = 8,
    SR_RETAIN_BC3 = 1, SR_PLAYER_PROFILE = 2, SR_PREPARE_GLES = 4,
    SR_OK = 0, SR_HIDDEN = 1,
    SR_INVALID = -1, SR_UNSUPPORTED = -2, SR_LIMIT = -3,
    SR_HANDLE = -4, SR_BUSY = -5, SR_PANIC = -6,
    SR_NIL = 0, SR_BOOL = 1, SR_NUMBER = 2, SR_TEXT = 3, SR_BYTES = 4
};

typedef uint64_t SrId;
typedef struct { const uint8_t *data; size_t len; } SrSpan;
typedef struct { uint32_t tag, reserved; double number; SrSpan span; } SrArg;
typedef struct { void *ctx; void (*emit)(void *, SrArg); } SrSink;
typedef struct {
    uint64_t frames, draw_calls, triangles, position_bytes;
    uint64_t layout_uploads, layout_bytes, atlas_uploads;
    uint64_t cpu_frames, masks, backdrop_copies;
} SrCounters;
typedef struct { uint32_t version, size; uint64_t features; } SrHeader;
typedef struct {
    SrHeader header;
    int32_t (*model)(const SrSpan *, size_t count, uint32_t flags, SrId *);
    int32_t (*actor)(SrId model, SrId *);
    int32_t (*clone_actor)(SrId actor, SrId *);
    int32_t (*assign)(SrId destination, SrId source);
    int32_t (*drop_handle)(SrId);
    int32_t (*call)(SrId, SrSpan method, const SrArg *, size_t count, SrSink);
    int32_t (*progress)(SrId, float frames);
    int32_t (*save)(SrId, SrSink);
    int32_t (*restore)(SrId, SrSpan state);
    int32_t (*rgba)(SrId, uint32_t w, uint32_t h, uint8_t *, size_t len, size_t stride);
    int32_t (*gles)(SrId, uint32_t w, uint32_t h, uint32_t *texture);
    int32_t (*release_gl)(SrId);
    int32_t (*counters)(SrId, SrCounters *);
    SrSpan (*last_error)(void);
} SrApiV1;

/* Check version and size before casting the returned pointer to const SrApiV1 *. */
const SrHeader *serica_rust_v1(void);
#ifdef __cplusplus
}
#endif
#endif
