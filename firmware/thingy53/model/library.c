/* SPDX-License-Identifier: MIT */
/* The code of the node, as a library for the training: cc -O2 -shared -fPIC -I../src -I. */
#include "../src/spectrum.c"
#ifdef WITH_MODEL
#include "../src/hearing.c"
#endif

/* The pictures of many windows, one after another. */
void pictures(const int16_t *samples, int windows, int length, float *out)
{
	static struct spectrum s;

	for (int i = 0; i < windows; i++) {
		spectrum_start(&s);
		spectrum_feed(&s, samples + (long)i * length, length);
		spectrum_picture(&s, (float(*)[SPECTRUM_BANDS])(out + (long)i * SPECTRUM_FRAMES * SPECTRUM_BANDS));
	}
}

#ifdef WITH_MODEL
/* Looks twice a second over a long sound, as the node does. Returns how many looks there were. */
int listen(const int16_t *samples, long count, float *likely)
{
	static struct spectrum s;
	static float picture[SPECTRUM_FRAMES][SPECTRUM_BANDS];
	int looks = 0, step = 8000;

	spectrum_start(&s);
	for (long at = 0; at + step <= count; at += step) {
		spectrum_feed(&s, samples + at, step);
		if (s.frames < SPECTRUM_FRAMES) {
			continue;
		}
		spectrum_picture(&s, picture);
		hearing_look(picture, likely + looks * HEARD_KINDS);
		looks++;
	}
	return looks;
}

/* For given limits: writes what was told at each look. */
void judge_all(const float *limits, const float *likely, const float *levels, int looks, uint8_t *told)
{
	struct judge j;

	judge_start(&j);
	memcpy(j.limit, limits, sizeof(j.limit));
	for (int i = 0; i < looks; i++) {
		told[i] = judge_look(&j, likely + i * HEARD_KINDS, levels[i]);
	}
}
#endif
