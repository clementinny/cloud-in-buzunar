/* SPDX-License-Identifier: MIT */
#include "sound.h"

#include <math.h>
#include <string.h>

/*
 * The microphone gives a sine of -26 dBFS at 94 dB, and the processor adds 3.2 dB: that is an RMS
 * of 1678, so 94 = 20 log10(1678) + 29.5. By the example in the specification of the processor the
 * result is 10.7 dB too much. The server takes it away, like the warmth of the case.
 */
#define FULL_DB     29.5f
/* The first two seconds hold the start of the microphone. */
#define SETTLE      (2 * SOUND_BLOCKS_1S)
/* 75 dB really: see above. */
#define LOUD_LEAST  85.7f
#define LOUD_OVER   20.0f
#define USUAL_RISE  (1.0f / (20 * SOUND_BLOCKS_1S))
#define USUAL_FALL  (1.0f / (5 * SOUND_BLOCKS_1S))
#define CALM        SOUND_BLOCKS_1S
#define LONGEST     (10 * SOUND_BLOCKS_1S)
#define PAUSE       (60 * SOUND_BLOCKS_1S)

/* A-weighting (IEC 61672) at 16 kHz, by the bilinear transform; right to 0.5 dB below 4 kHz. */
#define GAIN 0.529092774f
static const float filter[3][4] = {
	/* b1, b2, a1, a2; b0 is 1 */
	{-2.0f, 1.0f, -1.98388676f, 0.98395167f},
	{-2.0f, 1.0f, -1.70550963f, 0.71598758f},
	{2.0f, 1.0f, 0.82156382f, 0.16874178f},
};

static uint16_t tenths(float db)
{
	return db <= 0 ? 0 : (uint16_t)(db * 10 + 0.5f);
}

void sound_start(struct sound *s)
{
	memset(s, 0, sizeof(*s));
	s->settling = SETTLE;
}

static float level_of(struct sound *s, const int16_t *samples)
{
	float sum = 0;

	for (int i = 0; i < SOUND_BLOCK; i++) {
		float x = samples[i] * GAIN;

		for (int k = 0; k < 3; k++) {
			float y = x + s->state[k][0];

			s->state[k][0] = filter[k][0] * x - filter[k][2] * y + s->state[k][1];
			s->state[k][1] = filter[k][1] * x - filter[k][3] * y;
			x = y;
		}
		sum += x * x;
	}
	sum /= SOUND_BLOCK;
	return sum > 0.001f ? 10 * log10f(sum) + FULL_DB : 0;
}

bool sound_block(struct sound *s, const int16_t samples[SOUND_BLOCK], struct loud *loud)
{
	float level = level_of(s, samples);

	s->level = level;

	if (s->settling > 0) {
		s->settling--;
		s->usual = level;
		return false;
	}
	s->energy += pow(10, level / 10);
	s->blocks++;
	s->loudest = fmaxf(s->loudest, level);

	if (s->pause > 0) {
		s->pause--;
	} else if (!s->active && level >= LOUD_LEAST && level >= s->usual + LOUD_OVER) {
		s->active = true;
		s->calm = 0;
		s->now = (struct loud){.usual = tenths(s->usual)};
	}
	s->usual += (level - s->usual) * (level > s->usual ? USUAL_RISE : USUAL_FALL);
	if (!s->active) {
		return false;
	}
	s->now.since++;
	if (tenths(level) > s->now.strongest) {
		s->now.strongest = tenths(level);
	}
	s->calm = level * 10 < s->now.usual + LOUD_OVER * 5 ? s->calm + 1 : 0;
	if (s->calm < CALM && s->now.since < LONGEST) {
		return false;
	}
	s->active = false;
	s->pause = PAUSE;
	s->now.blocks = s->now.since - s->calm;
	*loud = s->now;
	return true;
}

bool sound_take(struct sound *s, uint16_t *average, uint16_t *loudest)
{
	if (s->blocks == 0) {
		return false;
	}
	*average = tenths(10 * log10f((float)(s->energy / s->blocks)));
	*loudest = tenths(s->loudest);
	s->energy = 0;
	s->blocks = 0;
	s->loudest = 0;
	return true;
}
