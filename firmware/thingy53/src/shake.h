/* SPDX-License-Identifier: MIT */
#pragma once

#include <stdbool.h>
#include <stdint.h>

/*
 * Tells a lasting vibration from a knock. The same steps, with the same numbers, are in
 * ShakeDetector.java of the Android app: an earthquake counts only when both have felt it.
 */
#define SHAKE_HZ     50
#define SHAKE_WINDOW 100 /* two seconds */

enum shake_change { SHAKE_NOTHING, SHAKE_BEGAN, SHAKE_ENDED };

struct shake {
	float floor;     /* mg; weaker than this is never a shake */
	float mean[3];   /* gravity */
	float drift[3];  /* how far gravity seems to have turned away from it */
	float last[4][3];
	float usual;     /* energy of the usual noise, mg squared */
	float total;     /* energy of all the samples of this shake */
	float horizontal, vertical; /* the strongest so far, mg */
	uint8_t busy[SHAKE_WINDOW];
	uint16_t position, count;
	uint16_t settling;
	uint32_t samples; /* since the first strong sample */
	bool started, active;
};

void shake_start(struct shake *shake, float floor);
enum shake_change shake_sample(struct shake *shake, const float mg[3]);
/* The level that counts as strong now, in mg. */
float shake_level(const struct shake *shake);
