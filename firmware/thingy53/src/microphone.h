/* SPDX-License-Identifier: MIT */
#pragma once

#include "hearing.h"
#include "reading.h"
#include "sound.h"

#include <stdbool.h>
#include <stdint.h>

int microphone_start(void);
/* How loud it was since the last reading. */
void microphone_read(struct reading *reading);
bool microphone_took_loud(struct loud *loud, int64_t *began_ms);

struct recognised {
	int64_t at_ms;
	uint16_t level;  /* tenths of dB(A) */
	uint8_t likely;  /* % */
};

bool microphone_took_heard(enum heard kind, struct recognised *what);
/* How long one look of the network took, in microseconds. */
uint32_t microphone_look_us(void);
