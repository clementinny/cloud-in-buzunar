/* SPDX-License-Identifier: MIT */
#include "reading.h"

static uint8_t *put16(uint8_t *at, uint16_t value)
{
	*at++ = value & 0xff;
	*at++ = value >> 8;
	return at;
}

static uint8_t *put32(uint8_t *at, uint32_t value)
{
	return put16(put16(at, value & 0xffff), value >> 16);
}

void reading_encode(const struct reading *r, uint8_t out[READING_SIZE])
{
	uint8_t *at = out;

	*at++ = READING_VERSION;
	*at++ = r->flags;
	at = put32(at, r->sequence);
	at = put32(at, r->uptime_s);
	at = put16(at, (uint16_t)r->temperature_centi);
	at = put16(at, r->humidity_centi);
	at = put32(at, r->pressure_pa);
	at = put32(at, r->gas_ohm);
	at = put16(at, r->red);
	at = put16(at, r->green);
	at = put16(at, r->blue);
	at = put16(at, r->infrared);
	at = put16(at, r->battery_mv);
	*at++ = r->battery_percent;
	for (int i = 0; i < 3; i++) {
		at = put16(at, (uint16_t)r->field[i]);
	}
	for (int i = 0; i < 3; i++) {
		at = put16(at, (uint16_t)r->acceleration[i]);
	}
	at = put16(at, r->sound);
	(void)put16(at, r->loudest);
}
