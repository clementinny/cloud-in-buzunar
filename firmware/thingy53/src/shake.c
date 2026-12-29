/* SPDX-License-Identifier: MIT */
#include "shake.h"

#include <math.h>
#include <string.h>

#define SETTLE      (SHAKE_HZ * 5)
#define LONGEST     (SHAKE_HZ * 60)
#define BEGIN_COUNT 50
#define END_COUNT   15
/* Times the usual energy: about two and a half times its amplitude. */
#define OVER_USUAL  6.0f
#define USUAL_SHARE (1.0f / (SHAKE_HZ * 30))
/* One hard knock must not move the idea of where gravity points. */
#define MEAN_LIMIT  20.0f
#define MEAN_SHARE  0.005f
/*
 * When most of what is felt does not swing, the device was tilted or put down elsewhere. What
 * remains in the drift after a knock is more than what is felt then, and does not count.
 */
#define DRIFT_SHARE 0.02f
#define DRIFT_PART  0.6f
#define DRIFT_MOST  1.6f
#define TILT_SHARE  0.05f
/* Ten times calmer than usual: whatever made the noise is over, so it is forgotten sooner. */
#define CALM_SHARE  (1.0f / (SHAKE_HZ * 3))
/* Being carried must not make it deaf: 900 is 30 mg, squared. */
#define USUAL_MOST  900.0f

static float limited(float value, float limit)
{
	return value > limit ? limit : value < -limit ? -limit : value;
}

static float strong(const struct shake *s)
{
	float least = s->floor * s->floor;
	float over = s->usual * OVER_USUAL;

	return over > least ? over : least;
}

void shake_start(struct shake *s, float floor)
{
	memset(s, 0, sizeof(*s));
	s->floor = floor;
	s->usual = floor * floor / OVER_USUAL;
}

float shake_level(const struct shake *s)
{
	return sqrtf(strong(s));
}

enum shake_change shake_sample(struct shake *s, const float mg[3])
{
	float away[3], smooth[3] = {0}, energy = 0, along = 0, weight = 0, turned = 0, across;
	bool over, tilted;

	if (!s->started) {
		s->started = true;
		s->settling = SETTLE;
		memcpy(s->mean, mg, sizeof(s->mean));
	}
	for (int i = 0; i < 3; i++) {
		away[i] = mg[i] - s->mean[i];
		if (s->settling) {
			s->mean[i] += away[i] * 0.05f;
			s->drift[i] = 0;
		}
	}
	memmove(s->last[1], s->last[0], sizeof(s->last) - sizeof(s->last[0]));
	memcpy(s->last[0], away, sizeof(away));
	if (s->settling) {
		s->settling--;
		return SHAKE_NOTHING;
	}
	/* The mean of four samples: what remains is slower than about ten hertz. */
	for (int i = 0; i < 3; i++) {
		for (int k = 0; k < 4; k++) {
			smooth[i] += s->last[k][i] / 4;
		}
		energy += smooth[i] * smooth[i];
		s->drift[i] += (away[i] - s->drift[i]) * DRIFT_SHARE;
		turned += s->drift[i] * s->drift[i];
	}
	tilted = turned > DRIFT_PART * energy && turned < DRIFT_MOST * energy;
	for (int i = 0; i < 3; i++) {
		s->mean[i] += tilted ? s->drift[i] * TILT_SHARE
				     : limited(away[i], MEAN_LIMIT) * MEAN_SHARE;
		along += smooth[i] * s->mean[i];
		weight += s->mean[i] * s->mean[i];
	}
	over = energy > strong(s);
	if (!s->active) {
		float most = 4 * strong(s) / OVER_USUAL;

		s->usual += ((energy < most ? energy : most) - s->usual) *
			    (energy < s->usual / 10 ? CALM_SHARE : USUAL_SHARE);
	}
	s->count += over - s->busy[s->position];
	s->busy[s->position] = over;
	s->position = (s->position + 1) % SHAKE_WINDOW;
	if (s->count == 0 && !s->active) {
		s->samples = 0;
		s->total = 0;
		s->horizontal = 0;
		s->vertical = 0;
		return SHAKE_NOTHING;
	}
	s->samples++;
	s->total += energy;
	along = weight > 0 ? along * along / weight : 0;
	across = energy > along ? energy - along : 0;
	s->horizontal = fmaxf(s->horizontal, sqrtf(across));
	s->vertical = fmaxf(s->vertical, sqrtf(along));
	if (!s->active && s->count >= BEGIN_COUNT) {
		s->active = true;
		return SHAKE_BEGAN;
	}
	if (s->active && (s->count < END_COUNT || s->samples >= LONGEST)) {
		if (s->samples >= LONGEST) {
			/* A machine nearby, or the node was carried away: this is now the usual. */
			s->settling = SETTLE;
			s->usual = fmaxf(s->usual, fminf(s->total / s->samples, USUAL_MOST));
			memset(s->busy, 0, sizeof(s->busy));
			s->count = 0;
		}
		s->active = false;
		return SHAKE_ENDED;
	}
	return SHAKE_NOTHING;
}
