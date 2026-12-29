/* SPDX-License-Identifier: MIT */
#include "detect.h"

#define FAR_MG     150.0f
#define TURNED_MG  100.0f /* about 6 degrees */
#define RESTING_MG 50.0f
#define WINDOW     12     /* half a second */
#define FAR_COUNT  6
#define SETTLE     (MOTION_HZ * 2)
#define AFTERWARDS (MOTION_HZ * 15)

#define LIT_FACTOR 1.6f
#define LIT_LEAST  12.0f

#define FIELD_STEP 120.0f

static float square(const float a[3], const float b[3])
{
	float sum = 0;

	for (int i = 0; i < 3; i++) {
		sum += (a[i] - b[i]) * (a[i] - b[i]);
	}
	return sum;
}

static void follow(float value[3], const float target[3], float share)
{
	for (int i = 0; i < 3; i++) {
		value[i] += (target[i] - value[i]) * share;
	}
}

bool moved_sample(struct moved *m, const int16_t mg[3])
{
	const float now[3] = {mg[0], mg[1], mg[2]};
	float away;

	if (!m->started) {
		*m = (struct moved){.started = true, .settling = SETTLE};
		follow(m->base, now, 1);
		follow(m->mean, now, 1);
		return false;
	}
	follow(m->mean, now, 0.15f);
	if (m->settling > 0) {
		/* Learns the new place; the last part of the movement is not a second one. */
		m->settling--;
		follow(m->base, m->mean, 0.2f);
		m->recent = 0;
		m->turned = 0;
		return false;
	}
	away = square(now, m->base);
	m->recent = (m->recent << 1 | (away > FAR_MG * FAR_MG)) & ((1u << WINDOW) - 1);
	m->turned = square(m->mean, m->base) > TURNED_MG * TURNED_MG ? m->turned + 1 : 0;
	if (away < RESTING_MG * RESTING_MG) {
		follow(m->base, now, 0.002f);
	}
	if (__builtin_popcount(m->recent) >= FAR_COUNT || m->turned >= MOTION_HZ) {
		m->settling = AFTERWARDS;
		return true;
	}
	return false;
}

bool lit_sample(struct lit *l, uint16_t level, uint16_t *before)
{
	bool other;

	if (!l->started) {
		*l = (struct lit){.level = level, .started = true};
		return false;
	}
	other = level > l->level * LIT_FACTOR + LIT_LEAST || l->level > level * LIT_FACTOR + LIT_LEAST;
	if (!other) {
		l->changed = 0;
		l->level += (level - l->level) * 0.1f;
		return false;
	}
	if (++l->changed < 2) {
		return false;
	}
	*before = (uint16_t)(l->level + 0.5f);
	l->level = level;
	l->changed = 0;
	return true;
}

bool field_sample(struct field *f, const int16_t value[3], int16_t before[3])
{
	const float now[3] = {value[0], value[1], value[2]};

	if (!f->started) {
		*f = (struct field){.started = true};
		follow(f->base, now, 1);
		return false;
	}
	if (square(now, f->base) < FIELD_STEP * FIELD_STEP) {
		f->changed = 0;
		follow(f->base, now, 0.02f);
		return false;
	}
	if (++f->changed < 3) {
		return false;
	}
	for (int i = 0; i < 3; i++) {
		before[i] = (int16_t)f->base[i];
	}
	follow(f->base, now, 1);
	f->changed = 0;
	return true;
}

void field_forget(struct field *f)
{
	f->started = false;
}
