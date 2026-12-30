/* SPDX-License-Identifier: MIT */
/* Runs on the computer: cc -I../src test_logic.c ../src/reading.c ../src/window.c ../src/crash_note.c
 *     ../src/detect.c ../src/events.c ../src/shake.c ../src/sound.c
 *     ../src/spectrum.c ../src/hearing.c -lm */
#undef NDEBUG
#include "crash.h"
#include "detect.h"
#include "events.h"
#include "hearing.h"
#include "reading.h"
#include "shake.h"
#include "sound.h"
#include "window.h"

#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* The same bytes are expected by the tests of the Android app. */
static void test_reading(void)
{
	const struct reading reading = {
		.flags = READING_USB | READING_AIR | READING_GAS | READING_LIGHT | READING_BATTERY |
			 READING_FIELD | READING_MOTION | READING_SOUND,
		.sequence = 0x01020304,
		.uptime_s = 86400,
		.temperature_centi = -525,
		.humidity_centi = 4312,
		.pressure_pa = 101325,
		.gas_ohm = 123456,
		.red = 1, .green = 256, .blue = 65535, .infrared = 7,
		.battery_mv = 4100,
		.battery_percent = 93,
		.field = {-300, 12, 1000},
		.acceleration = {-5, 2, 998},
		.sound = 385, .loudest = 721,
	};
	const uint8_t expected[READING_SIZE] = {
		0x03, 0xff, 0x04, 0x03, 0x02, 0x01, 0x80, 0x51, 0x01, 0x00, 0xf3, 0xfd,
		0xd8, 0x10, 0xcd, 0x8b, 0x01, 0x00, 0x40, 0xe2, 0x01, 0x00, 0x01, 0x00,
		0x00, 0x01, 0xff, 0xff, 0x07, 0x00, 0x04, 0x10, 0x5d, 0xd4, 0xfe,
		0x0c, 0x00, 0xe8, 0x03, 0xfb, 0xff, 0x02, 0x00, 0xe6, 0x03,
		0x81, 0x01, 0xd1, 0x02,
	};
	uint8_t packet[READING_SIZE + 1];

	memset(packet, 0xaa, sizeof(packet));
	reading_encode(&reading, packet);
	assert(memcmp(packet, expected, READING_SIZE) == 0);
	assert(packet[READING_SIZE] == 0xaa);
}

static void test_window(void)
{
	struct window w = {0};

	assert(!window_is_open(&w, 1));
	/* A short press does nothing, and two short ones do not add up. */
	assert(!window_button(&w, true, 1000));
	assert(!window_button(&w, true, 3500));
	assert(!window_button(&w, false, 3600));
	assert(!window_button(&w, true, 3700));
	assert(!window_button(&w, true, 6600));
	/* Held for three seconds: opens once, for two minutes. */
	assert(window_button(&w, true, 6700));
	assert(window_is_open(&w, 6700));
	assert(!window_button(&w, true, 200000));
	assert(window_is_open(&w, 6700 + WINDOW_OPEN_MS - 1));
	assert(!window_is_open(&w, 6700 + WINDOW_OPEN_MS));
	/* Closes at once when a phone has paired. */
	assert(!window_button(&w, false, 300000));
	assert(!window_button(&w, true, 300500));
	assert(window_button(&w, true, 303500));
	window_close(&w);
	assert(!window_is_open(&w, 303501));
}

static void test_crash_note(void)
{
	struct crash_note n;

	/* Memory after power-on is random: it is never read as a crash. */
	memset(&n, 0x5a, sizeof(n));
	assert(!crash_note_valid(&n));
	crash_note_start(&n);
	assert(n.restarts == 1 && n.reason == CRASH_NONE);
	crash_note_fatal(&n, 2, 0x1234, 0x5678);
	crash_note_start(&n);
	assert(n.restarts == 2 && n.reason == 2 && n.pc == 0x1234 && n.lr == 0x5678);
	n.pc++;
	assert(!crash_note_valid(&n));
	n.pc--;
	crash_note_calm(&n);
	crash_note_start(&n);
	assert(n.restarts == 1 && n.reason == CRASH_NONE);
}

static int moves(struct moved *m, int samples, int x, int y, int z)
{
	const int16_t mg[3] = {(int16_t)x, (int16_t)y, (int16_t)z};
	int count = 0;

	while (samples-- > 0) {
		count += moved_sample(m, mg);
	}
	return count;
}

static void test_moved(void)
{
	struct moved m = {0};

	assert(moves(&m, 200, 0, 0, 1000) == 0);
	/* A knock on the desk, and another one. */
	assert(moves(&m, 3, 0, 0, 1600) == 0);
	assert(moves(&m, 40, 0, 0, 1000) == 0);
	assert(moves(&m, 3, 400, 0, 900) == 0);
	assert(moves(&m, 40, 0, 0, 1000) == 0);
	/* Lifted: shaken for a second. Counts once, also while it is carried. */
	assert(moves(&m, 25, 300, 200, 1100) == 1);
	assert(moves(&m, 25 * 10, 300, 200, 1100) == 0);
	/* Put down in the same way: nothing more once it has settled. */
	assert(moves(&m, 25 * 30, 0, 0, 1000) <= 1);
	assert(moves(&m, 25 * 60, 0, 0, 1000) == 0);
	/* Tilted slowly by about ten degrees and left so. */
	for (int i = 0; i < 100; i++) {
		assert(moves(&m, 1, i * 174 / 100, 0, 990) == 0 || i > 50);
	}
	m = (struct moved){0};
	(void)moves(&m, 200, 0, 0, 1000);
	assert(moves(&m, 25 * 5, 140, 0, 990) == 1);
}

static void test_lit(void)
{
	struct lit l = {0};
	uint16_t before = 0;

	/* The noise of a dark room. */
	for (int i = 0; i < 100; i++) {
		assert(!lit_sample(&l, 4 + i % 8, &before));
	}
	/* One odd sample is not a lamp; two are. */
	assert(!lit_sample(&l, 90, &before));
	assert(!lit_sample(&l, 6, &before));
	assert(!lit_sample(&l, 90, &before));
	assert(lit_sample(&l, 92, &before));
	assert(before >= 4 && before <= 12);
	assert(!lit_sample(&l, 91, &before));
	assert(!lit_sample(&l, 6, &before));
	assert(lit_sample(&l, 6, &before));
	assert(before == 92);
	/* The sun rises: a hundred times brighter, but slowly. */
	for (int level = 6; level < 3000; level += 1 + level / 100) {
		assert(!lit_sample(&l, (uint16_t)level, &before));
	}
}

static void test_field(void)
{
	const int16_t closed[3] = {-200, 100, 450}, open[3] = {-210, 90, 300};
	struct field f = {0};
	int16_t now[3], before[3];

	for (int i = 0; i < 50; i++) {
		now[0] = closed[0] + i % 5;
		now[1] = closed[1] - i % 7;
		now[2] = closed[2] + i % 3;
		assert(!field_sample(&f, now, before));
	}
	assert(!field_sample(&f, open, before));
	assert(!field_sample(&f, open, before));
	assert(field_sample(&f, open, before));
	assert(before[2] > 440);
	assert(!field_sample(&f, open, before));
	field_forget(&f);
	assert(!field_sample(&f, closed, before));
	assert(!field_sample(&f, closed, before));
}

static void test_events(void)
{
	static struct events e;
	const uint8_t data[4] = {5, 0, 0x2c, 1};
	const uint8_t expected[EVENT_SIZE] = {1, 2, 0xcd, 0xab, 1, 0, 0, 0, 25, 0, 0, 0, 5, 0, 0x2c, 1};
	uint8_t packet[EVENT_SIZE];

	events_start(&e, 0xabcd);
	assert(events_after(&e, 0) == NULL);
	assert(events_add(&e, EVENT_LIGHT, data, sizeof(data), 1000) == 1);
	event_encode(&e, events_after(&e, 0), 3500, packet);
	assert(memcmp(packet, expected, EVENT_SIZE) == 0);
	assert(events_add(&e, EVENT_MOVED, NULL, 0, 2000) == 2);
	/* From before a restart, or about events that did not happen yet. */
	assert(!events_confirm(&e, (const uint8_t[]){0, 0, 1, 0, 0, 0}));
	assert(!events_confirm(&e, (const uint8_t[]){0xcd, 0xab, 3, 0, 0, 0}));
	assert(events_after(&e, 0)->sequence == 1);
	assert(events_confirm(&e, (const uint8_t[]){0xcd, 0xab, 1, 0, 0, 0}));
	assert(events_after(&e, 0)->sequence == 2 && events_after(&e, 2) == NULL);
	/* Without a phone for long, the newest are kept. */
	for (int i = 0; i < 100; i++) {
		(void)events_add(&e, EVENT_MOVED, NULL, 0, 3000 + i);
	}
	assert(events_after(&e, 0)->sequence == 102 - EVENTS_KEPT + 1);
	assert(events_after(&e, 101)->at_ms == 3099);
}

/* The same signals, with the same results, are in ShakeTest.java. */
static struct shake shaken;
static uint32_t noise;
static int began, ended;
static struct shake at_end;
static float gravity[3] = {0, 0, 1000};

static void feel(int samples, float amplitude, float hertz, float rough)
{
	for (int i = 0; i < samples; i++) {
		float mg[3], wave = amplitude * sinf(6.2831853f * hertz * (float)i / SHAKE_HZ);

		for (int k = 0; k < 3; k++) {
			noise = noise * 1103515245u + 12345u;
			mg[k] = rough * ((float)(noise >> 16 & 0x7fff) / 16384.0f - 1.0f);
		}
		mg[0] += gravity[0] + wave;
		mg[1] += gravity[1] + wave / 2;
		mg[2] += gravity[2];
		switch (shake_sample(&shaken, mg)) {
		case SHAKE_BEGAN:
			began++;
			break;
		case SHAKE_ENDED:
			ended++;
			at_end = shaken;
			break;
		default:
			break;
		}
	}
}

static void test_shake(void)
{
	noise = 1;
	shake_start(&shaken, 4);
	/* An hour with the noise of the real sensor. */
	feel(SHAKE_HZ * 3600, 0, 1, 7);
	assert(began == 0);
	/* Knocks, one after another for ten seconds, each a tenth of a second long. */
	for (int i = 0; i < 10; i++) {
		feel(5, 600, 8, 7);
		feel(45, 0, 1, 7);
	}
	assert(began == 0);
	feel(SHAKE_HZ * 20, 0, 1, 7);
	/* A weak earthquake, 2 % of gravity at two hertz, for eight seconds. */
	feel(SHAKE_HZ * 8, 20, 2, 7);
	assert(began == 1 && ended == 0);
	feel(SHAKE_HZ * 5, 0, 1, 7);
	assert(ended == 1);
	assert(at_end.samples >= SHAKE_HZ * 8 && at_end.samples <= SHAKE_HZ * 11);
	assert(at_end.horizontal > 15 && at_end.horizontal < 32);
	assert(at_end.vertical < 8);
	/* A machine that starts and does not stop becomes the usual noise. */
	feel(SHAKE_HZ * 60 * 20, 30, 5, 7);
	assert(began == 2 && ended == 2);
	/* When it stops, the detector becomes sensitive again. */
	feel(SHAKE_HZ * 300, 0, 1, 7);
	feel(SHAKE_HZ * 8, 20, 2, 7);
	assert(began == 3);
	/* Carried to another place and put down on another side: after half a minute it feels again. */
	for (int seconds = 15; seconds <= 90; seconds += 25) {
		float first = gravity[0];

		feel(SHAKE_HZ * 60, 0, 1, 7);
		feel(SHAKE_HZ * seconds, 0, 1, 700);
		gravity[0] = gravity[2];
		gravity[2] = first;
		feel(SHAKE_HZ * 30, 0, 1, 7);
		began = 0;
		feel(SHAKE_HZ * 6, 60, 2, 7);
		assert(began == 1);
	}
}

/* A tone of a given RMS for some eighths of a second; returns how many loud noises were told. */
static struct sound heard;
static struct loud told;

static int hear(int blocks, float rms, float hertz)
{
	static int16_t samples[SOUND_BLOCK];
	static double phase;
	int count = 0;

	for (int n = 0; n < blocks; n++) {
		for (int i = 0; i < SOUND_BLOCK; i++) {
			samples[i] = (int16_t)lrint(rms * 1.41421356 * sin(phase));
			phase = fmod(phase + 6.283185307 * hertz / SOUND_HZ, 6.283185307);
		}
		count += sound_block(&heard, samples, &told);
	}
	return count;
}

static void test_sound(void)
{
	uint16_t average, loudest;

	sound_start(&heard);
	assert(!sound_take(&heard, &average, &loudest));
	hear(16 + 80, 1678, 1000);
	assert(sound_take(&heard, &average, &loudest));
	assert(abs(average - 940) <= 2 && abs(loudest - 940) <= 2);
	/* The same strength is heard less at 100 Hz: 19 dB. */
	hear(8, 1678, 100);
	(void)sound_take(&heard, &average, &loudest);
	hear(8, 1678, 100);
	assert(sound_take(&heard, &average, &loudest) && abs(average - 748) <= 5);
	assert(!sound_take(&heard, &average, &loudest));

	/* A quiet room at 40 dB, then a slammed door: 94 dB for half a second. */
	sound_start(&heard);
	assert(hear(480, 3.4f, 1000) == 0);
	assert(hear(4, 1678, 1000) == 0);
	/* Told after a second of quiet; the filter itself needs a moment to become quiet. */
	assert(hear(7, 3.4f, 1000) == 0);
	assert(hear(3, 3.4f, 1000) == 1);
	assert(abs(told.strongest - 940) <= 3 && abs(told.usual - 400) <= 20);
	assert(told.blocks >= 4 && told.blocks <= 6 && told.since == told.blocks + 8);
	/* Again within a minute: not told twice. */
	assert(hear(4, 1678, 1000) + hear(40, 3.4f, 1000) == 0);
	assert(hear(480, 3.4f, 1000) == 0);
	/* Voices next to it, 65 dB, are not a loud noise. */
	assert(hear(80, 60, 1000) == 0);
	assert(hear(480, 3.4f, 1000) == 0);
	/* Music that starts is told once, and then it is the usual. */
	assert(hear(8 * 1200, 900, 1000) == 1);
	assert(told.blocks == 80);
}

/* What the network says is measured by the training; here, that it runs and that beeps are an alarm. */
static void test_hearing(void)
{
	static struct spectrum s;
	static float picture[SPECTRUM_FRAMES][SPECTRUM_BANDS];
	static int16_t samples[SOUND_BLOCK];
	struct judge judge;
	float likely[HEARD_KINDS];
	uint32_t random = 7, at = 0;
	int alarms = 0, others = 0;

	assert(hearing_start());
	judge_start(&judge);
	/* A minute of the quiet room, then twenty seconds of a smoke alarm: 3.1 kHz, half a second on and off. */
	spectrum_start(&s);
	for (int block = 0; block < 80 * SOUND_BLOCKS_1S; block++) {
		bool on = block >= 60 * SOUND_BLOCKS_1S && block / 4 % 2 == 0;

		for (int i = 0; i < SOUND_BLOCK; i++, at++) {
			random = random * 1103515245u + 12345u;
			samples[i] = (int16_t)((float)(random >> 16 & 0xff) / 12 - 10 +
					       (on ? 1500 * sinf(6.2831853f * (float)(at % 160) * 3100 / SOUND_HZ) : 0));
		}
		spectrum_feed(&s, samples, SOUND_BLOCK);
		if (block % 4 == 3 && s.frames >= SPECTRUM_FRAMES) {
			uint8_t heard;

			spectrum_picture(&s, picture);
			hearing_look(picture, likely);
			heard = judge_look(&judge, likely, 90);
			alarms += heard >> HEARD_SMOKE_ALARM & 1;
			others += (heard & ~(1 << HEARD_SMOKE_ALARM)) != 0;
			assert(block >= 60 * SOUND_BLOCKS_1S || heard == 0);
		}
	}
	assert(alarms == 1 && others == 0);
}

int main(void)
{
	test_reading();
	test_window();
	test_crash_note();
	test_moved();
	test_lit();
	test_field();
	test_events();
	test_shake();
	test_sound();
	test_hearing();
	puts("ok");
	return 0;
}
