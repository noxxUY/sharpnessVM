#pragma once
#include "../shim.h"
struct npt_dispatch_context;
struct npt_wire_object_ref;
/* The two GCC built-ins the generated host code uses. */
static inline bool npt_mul_overflow(uint64_t a, uint64_t b, uint64_t *r) { *r = a * b; return a && *r / a != b; }
#define __builtin_mul_overflow(a, b, r) npt_mul_overflow((a), (b), (r))
static inline void **npt_com_vtable(void *obj) { return *(void ***)obj; }
#define NPT_COM_VTBL_FUNC(type, vtable, idx) ((type)(vtable)[idx])
static inline bool npt_cs_decoder_take_handle_miss(struct npt_cs_decoder *d) { bool m = d->handle_miss; d->handle_miss = false; return m; }
static inline bool npt_cs_encoder_acquire(struct npt_cs_encoder *e) { return !e->fatal; }
static inline void npt_cs_encoder_release(struct npt_cs_encoder *e) { (void)e; }
void *npt_cs_handle_lookup(struct npt_dispatch_context *, npt_object_id, npt_object_type);
void npt_cs_handle_register_guest_id(struct npt_dispatch_context *, uint64_t, void *, npt_object_type);
void npt_cs_handle_register_failed_guest_id(struct npt_dispatch_context *, uint64_t);
void npt_cs_handle_register_canonical_guest_id(struct npt_dispatch_context *, uint64_t, void *, npt_object_type, struct npt_wire_object_ref *);
static inline void *npt_win32_handle_replace(struct npt_dispatch_context *c, npt_object_id id) { (void)c; return (void *)(uintptr_t)id; }
static inline void *npt_event_handle_replace(struct npt_dispatch_context *c, npt_object_id id) { (void)c; (void)id; return NULL; }
