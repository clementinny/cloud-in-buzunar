/* SPDX-License-Identifier: MIT */
#pragma once

#include <stdbool.h>
#include <stdint.h>

/* The decisions, without hardware, so that they can be tested on the computer. */

#define MOTION_HZ 25

/* Lifted, carried or turned. A knock on the desk is too short to count. */
struct moved {
	float base[3];   /* where gravity points while the node rests, in mg */
	float mean[3];   /* the last fraction of a second */
	uint32_t recent; /* one bit for each of the last samples: far from the base */
	uint16_t turned;
	uint16_t settling;
	bool started;
};

bool moved_sample(struct moved *moved, const int16_t mg[3]);

/* A lamp, not a cloud: the level changes at once and stays changed. */
struct lit {
	float level;
	uint8_t changed;
	bool started;
};

bool lit_sample(struct lit *lit, uint16_t level, uint16_t *before);

/* Something magnetic or made of steel came near or went away. In tenths of a microtesla. */
struct field {
	float base[3];
	uint8_t changed;
	bool started;
};

bool field_sample(struct field *field, const int16_t now[3], int16_t before[3]);
/* After the node itself was moved, its field is another one. */
void field_forget(struct field *field);
