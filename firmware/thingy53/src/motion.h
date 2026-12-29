/* SPDX-License-Identifier: MIT */
#pragma once

#include "reading.h"

#include <stdbool.h>

/* Five seconds before a shake and up to forty after it began, at 50 Hz. */
#define WAVE_BEFORE 250
#define WAVE_LENGTH 2250

struct shake_report {
	uint16_t horizontal, vertical; /* strongest, tenths of a mg */
	uint16_t duration;             /* tenths of a second */
	uint16_t samples;              /* of the recorded wave */
	int64_t began_ms;
};

/* Watches the accelerometer on a thread of its own, and records shakes with the better one. */
int motion_start(void);
/* True once after the node was moved. */
bool motion_took_move(void);
/* True once after a lasting vibration began: when, and the level that counted as strong. */
bool motion_took_shake(int64_t *began_ms, uint16_t *level);
/* True once after its wave was recorded. The wave stays unchanged until motion_wave_sent(). */
bool motion_took_report(struct shake_report *report);
const int16_t (*motion_wave(void))[3];
void motion_wave_sent(void);
/* The vibration that counts as strong now, in tenths of a mg: it follows the noise. */
uint16_t motion_level(void);
void motion_read(struct reading *reading);
int field_read(struct reading *reading);
