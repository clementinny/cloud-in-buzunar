/* SPDX-License-Identifier: MIT */
#include "spectrum.h"

#include <math.h>
#include <stdbool.h>
#include <string.h>

#define RATE  16000
#define HALF  (SPECTRUM_WINDOW / 2)
#define LOW   100.0f
#define HIGH  7600.0f
#define PI    3.14159265358979f
/* Far below the noise of the microphone, so that silence is not made of large differences. */
#define FLOOR 1.0f

static float window[SPECTRUM_WINDOW], turn_re[HALF], turn_im[HALF];
static float edges[SPECTRUM_BANDS + 2]; /* of the triangular bands, in bins */
static bool ready;

static float mel(float hertz)
{
	return 2595.0f * log10f(1 + hertz / 700);
}

static void prepare(void)
{
	float low = mel(LOW), step = (mel(HIGH) - low) / (SPECTRUM_BANDS + 1);

	for (int i = 0; i < SPECTRUM_WINDOW; i++) {
		window[i] = 0.5f - 0.5f * cosf(2 * PI * i / SPECTRUM_WINDOW);
	}
	for (int i = 0; i < HALF; i++) {
		turn_re[i] = cosf(2 * PI * i / SPECTRUM_WINDOW);
		turn_im[i] = -sinf(2 * PI * i / SPECTRUM_WINDOW);
	}
	for (int i = 0; i < SPECTRUM_BANDS + 2; i++) {
		edges[i] = 700 * (powf(10, (low + step * i) / 2595.0f) - 1) * SPECTRUM_WINDOW / RATE;
	}
	ready = true;
}

/* A complex transform of HALF points, in place. */
static void transform(float *re, float *im)
{
	for (int i = 1, j = 0; i < HALF; i++) {
		int bit = HALF >> 1;

		for (; j & bit; bit >>= 1) {
			j ^= bit;
		}
		j ^= bit;
		if (i < j) {
			float r = re[i], m = im[i];

			re[i] = re[j];
			im[i] = im[j];
			re[j] = r;
			im[j] = m;
		}
	}
	for (int size = 2; size <= HALF; size <<= 1) {
		int half = size / 2, step = SPECTRUM_WINDOW / size;

		for (int at = 0; at < HALF; at += size) {
			for (int k = 0; k < half; k++) {
				float c = turn_re[k * step], s = turn_im[k * step];
				float *ar = &re[at + k], *ai = &im[at + k], *br = ar + half, *bi = ai + half;
				float r = *br * c - *bi * s, m = *br * s + *bi * c;

				*br = *ar - r;
				*bi = *ai - m;
				*ar += r;
				*ai += m;
			}
		}
	}
}

static void add_frame(struct spectrum *s)
{
	static float re[HALF], im[HALF], power[HALF];
	float *out = s->bands[s->next];

	/* The even samples become the real part and the odd ones the imaginary part. */
	for (int i = 0; i < HALF; i++) {
		re[i] = s->samples[2 * i] * window[2 * i];
		im[i] = s->samples[2 * i + 1] * window[2 * i + 1];
	}
	transform(re, im);
	power[0] = 0;
	for (int i = 1; i < HALF; i++) {
		int j = HALF - i;
		float er = (re[i] + re[j]) / 2, ei = (im[i] - im[j]) / 2;
		float or = (im[i] + im[j]) / 2, oi = (re[j] - re[i]) / 2;
		float r = er + or * turn_re[i] - oi * turn_im[i];
		float m = ei + or * turn_im[i] + oi * turn_re[i];

		power[i] = (r * r + m * m) / SPECTRUM_WINDOW;
	}
	for (int band = 0; band < SPECTRUM_BANDS; band++) {
		float left = edges[band], top = edges[band + 1], right = edges[band + 2];
		float sum = 0, weight = 0;

		for (int i = (int)left + 1; i < right && i < HALF; i++) {
			float part = i < top ? (i - left) / (top - left) : (right - i) / (right - top);

			sum += part * power[i];
			weight += part;
		}
		/* The lowest bands are narrower than the distance between two bins. */
		if (weight < 0.5f) {
			sum = power[(int)(top + 0.5f)];
			weight = 1;
		}
		out[band] = logf(sum / weight + FLOOR);
	}
	s->next = (s->next + 1) % SPECTRUM_FRAMES;
	s->frames++;
}

void spectrum_start(struct spectrum *s)
{
	if (!ready) {
		prepare();
	}
	memset(s, 0, sizeof(*s));
}

void spectrum_feed(struct spectrum *s, const int16_t *samples, int count)
{
	for (int i = 0; i < count; i++) {
		s->samples[s->filled++] = samples[i];
		if (s->filled == SPECTRUM_WINDOW) {
			add_frame(s);
			s->filled = SPECTRUM_WINDOW - SPECTRUM_HOP;
			memmove(s->samples, &s->samples[SPECTRUM_HOP], s->filled * sizeof(float));
		}
	}
}

void spectrum_picture(const struct spectrum *s, float out[SPECTRUM_FRAMES][SPECTRUM_BANDS])
{
	float mean = 0;

	for (int t = 0; t < SPECTRUM_FRAMES; t++) {
		const float *from = s->bands[(s->next + t) % SPECTRUM_FRAMES];

		for (int f = 0; f < SPECTRUM_BANDS; f++) {
			out[t][f] = from[f];
			mean += from[f];
		}
	}
	mean /= SPECTRUM_FRAMES * SPECTRUM_BANDS;
	for (int t = 0; t < SPECTRUM_FRAMES; t++) {
		for (int f = 0; f < SPECTRUM_BANDS; f++) {
			out[t][f] = (out[t][f] - mean) / 3;
		}
	}
}
