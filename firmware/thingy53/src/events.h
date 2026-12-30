/* SPDX-License-Identifier: MIT */
#pragma once

#include <stdbool.h>
#include <stdint.h>

/* Things that happened, kept until the phone confirms that the server has them. */
#define EVENTS_KEPT 32
#define EVENT_DATA  12
#define EVENT_SIZE  24
#define ACK_SIZE    6

enum event_kind {
	EVENT_MOVED = 1,
	EVENT_LIGHT = 2, /* u16 before, u16 after */
	EVENT_FIELD = 3, /* 3 x i16 before, 3 x i16 after */
	/* A lasting vibration: u16 level that counted as strong, tenths of a mg. */
	EVENT_SHAKE = 4,
	/* u16 strongest horizontal, u16 vertical, tenths of a mg; u16 duration, tenths of a second;
	 * u32 number of the event that began it; u16 samples of the wave that follows. */
	EVENT_SHAKEN = 5,
	/* A loud noise: u16 strongest, u16 usual before it, tenths of dB(A); u16 tenths of a second. */
	EVENT_LOUD = 6,
	/* Recognised by the network: u8 which (1 voice, 2 smoke alarm, 3 breaking glass), u8 how
	 * likely in %, u16 loudest of that second, tenths of dB(A). */
	EVENT_HEARD = 7,
};

struct event {
	int64_t at_ms;
	uint32_t sequence;
	uint8_t kind;
	uint8_t data[EVENT_DATA];
};

struct events {
	struct event kept[EVENTS_KEPT];
	uint32_t next; /* number of the next event; the first is 1 */
	uint32_t confirmed;
	uint16_t boot; /* other after each start, so that the numbers can begin again */
};

void events_start(struct events *events, uint16_t boot);
uint32_t events_add(struct events *events, uint8_t kind, const uint8_t *data, uint8_t length, int64_t now);
/* The message of the phone: u16 boot, u32 number of the last event that the server has. */
bool events_confirm(struct events *events, const uint8_t message[ACK_SIZE]);
/* The first event after `sequence` that still waits, or NULL. */
const struct event *events_after(const struct events *events, uint32_t sequence);
void event_encode(const struct events *events, const struct event *event, int64_t now, uint8_t out[EVENT_SIZE]);
