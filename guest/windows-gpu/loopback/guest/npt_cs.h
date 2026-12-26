#pragma once
#include "../shim.h"
struct npt_ring { unsigned commands; size_t bytes; };
struct npt_ring_submit_command { struct npt_cs_encoder enc; struct npt_cs_decoder dec; uint8_t *cmd; size_t size; uint8_t *reply; size_t reply_size; int got; bool staged; };
struct npt_cs_encoder *npt_ring_submit_command_init(struct npt_ring *, struct npt_ring_submit_command *, void *, size_t, size_t);
void npt_ring_submit_command(struct npt_ring *, struct npt_ring_submit_command *);
struct npt_cs_decoder *npt_ring_get_command_reply(struct npt_ring *, struct npt_ring_submit_command *);
void npt_ring_free_command_reply(struct npt_ring *, struct npt_ring_submit_command *);
static inline uint64_t npt_guest_host_address_to_wire(uint64_t a) { return a; }
static inline uint64_t npt_guest_host_address_from_wire(uint64_t a) { return a; }
