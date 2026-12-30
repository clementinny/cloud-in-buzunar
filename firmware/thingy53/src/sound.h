/* SPDX-License-Identifier: MIT */
#pragma once

#include <stdbool.h>
#include <stdint.h>

/*
 * How loud it is, and nothing else: of the sound only its energy is kept. A block is an eighth of
 * a second, the time over which a sound level meter in the "fast" position averages.
 */
#define SOUND_HZ         16000
#define SOUND_BLOCK      2000
#define SOUND_BLOCKS_1S  (SOUND_HZ / SOUND_BLOCK)

/* A noise that stood out; the levels are in tenths of a decibel, dB(A). */
struct loud {
	uint16_t strongest, usual;
	uint16_t blocks; /* how long it lasted */
	uint16_t since;  /* blocks since it began */
};

struct sound {
	float state[3][2];  /* of the filter that hears like a person */
	double energy;      /* of all the blocks since the last look */
	uint32_t blocks;
	float loudest;
	float usual;        /* dB: rises slowly, falls faster */
	float level;        /* of the last block, dB */
	uint16_t settling, pause, calm;
	bool active;
	struct loud now;
};

void sound_start(struct sound *sound);
/* True when a loud noise has just ended, or has lasted long enough to be told. */
bool sound_block(struct sound *sound, const int16_t samples[SOUND_BLOCK], struct loud *loud);
/* The average and the loudest eighth of a second since the last call. False: nothing was heard. */
bool sound_take(struct sound *sound, uint16_t *average, uint16_t *loudest);
