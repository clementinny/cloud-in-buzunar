/* SPDX-License-Identifier: MIT */
#pragma once

#include <stdint.h>

/*
 * What the model sees of the sound: the energy in 40 bands of pitch, 62 times a second, over the
 * last second. The training uses this same code, so the model meets nothing new on the node.
 */
#define SPECTRUM_BANDS  40
#define SPECTRUM_FRAMES 64
#define SPECTRUM_WINDOW 512
#define SPECTRUM_HOP    256

struct spectrum {
	float samples[SPECTRUM_WINDOW];
	uint16_t filled;
	float bands[SPECTRUM_FRAMES][SPECTRUM_BANDS]; /* natural logarithms, in a ring */
	uint16_t next;
	uint32_t frames;
};

void spectrum_start(struct spectrum *spectrum);
void spectrum_feed(struct spectrum *spectrum, const int16_t *samples, int count);
/* The last second, oldest first, without its mean: how loud it was does not matter. */
void spectrum_picture(const struct spectrum *spectrum, float out[SPECTRUM_FRAMES][SPECTRUM_BANDS]);
