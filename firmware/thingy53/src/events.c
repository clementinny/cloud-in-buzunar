/* SPDX-License-Identifier: MIT */
#include "events.h"

#include <string.h>

static uint32_t oldest(const struct events *e)
{
	uint32_t first = e->next > EVENTS_KEPT ? e->next - EVENTS_KEPT : 1;

	return e->confirmed + 1 > first ? e->confirmed + 1 : first;
}

void events_start(struct events *e, uint16_t boot)
{
	memset(e, 0, sizeof(*e));
	e->next = 1;
	e->boot = boot;
}

uint32_t events_add(struct events *e, uint8_t kind, const uint8_t *data, uint8_t length, int64_t now)
{
	struct event *slot = &e->kept[e->next % EVENTS_KEPT];

	*slot = (struct event){.at_ms = now, .sequence = e->next, .kind = kind};
	if (data) {
		memcpy(slot->data, data, length < EVENT_DATA ? length : EVENT_DATA);
	}
	return e->next++;
}

bool events_confirm(struct events *e, const uint8_t m[ACK_SIZE])
{
	uint16_t boot = m[0] | m[1] << 8;
	uint32_t sequence = m[2] | m[3] << 8 | (uint32_t)m[4] << 16 | (uint32_t)m[5] << 24;

	/* A confirmation from before the restart is about other events. */
	if (boot != e->boot || sequence >= e->next || sequence <= e->confirmed) {
		return false;
	}
	e->confirmed = sequence;
	return true;
}

const struct event *events_after(const struct events *e, uint32_t sequence)
{
	uint32_t first = oldest(e);
	uint32_t wanted = sequence + 1 > first ? sequence + 1 : first;

	return wanted < e->next ? &e->kept[wanted % EVENTS_KEPT] : NULL;
}

void event_encode(const struct events *e, const struct event *event, int64_t now, uint8_t out[EVENT_SIZE])
{
	uint32_t age = (uint32_t)((now - event->at_ms) / 100);

	out[0] = 1;
	out[1] = event->kind;
	out[2] = e->boot & 0xff;
	out[3] = e->boot >> 8;
	for (int i = 0; i < 4; i++) {
		out[4 + i] = event->sequence >> (8 * i) & 0xff;
		out[8 + i] = age >> (8 * i) & 0xff;
	}
	memcpy(&out[12], event->data, EVENT_DATA);
}
