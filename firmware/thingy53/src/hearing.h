/* SPDX-License-Identifier: MIT */
#pragma once

#include "spectrum.h"

#include <stdbool.h>
#include <stdint.h>

/* Which of three kinds of sound was in the last second, from a small neural network. */
enum heard { HEARD_VOICE, HEARD_SMOKE_ALARM, HEARD_GLASS, HEARD_KINDS };

/* Twice a second. */
#define HEARING_HZ 2

/* Unpacks the network; false if it does not fit the memory kept for it. */
bool hearing_start(void);
void hearing_look(float picture[SPECTRUM_FRAMES][SPECTRUM_BANDS], float likely[HEARD_KINDS]);

/* One look proves little. This decides when something was really heard. */
struct judge {
	float limit[HEARD_KINDS]; /* of what the network says */
	uint32_t recent[HEARD_KINDS]; /* the last 32 looks, one bit each */
	uint32_t pause[HEARD_KINDS];  /* looks until the same may be told again */
};

void judge_start(struct judge *judge);
/* Returns a bit for each kind heard now; `level` is the loudest of the last second, dB(A) raw. */
uint8_t judge_look(struct judge *judge, const float likely[HEARD_KINDS], float level);
