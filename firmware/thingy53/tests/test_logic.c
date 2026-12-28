/* SPDX-License-Identifier: MIT */
/* Runs on the computer: cc -I../src test_logic.c ../src/reading.c ../src/window.c ../src/crash_note.c */
#undef NDEBUG
#include "crash.h"
#include "reading.h"
#include "window.h"

#include <assert.h>
#include <stdio.h>
#include <string.h>

/* The same bytes are expected by the tests of the Android app. */
static void test_reading(void)
{
	const struct reading reading = {
		.flags = READING_USB | READING_AIR | READING_GAS | READING_LIGHT | READING_BATTERY,
		.sequence = 0x01020304,
		.uptime_s = 86400,
		.temperature_centi = -525,
		.humidity_centi = 4312,
		.pressure_pa = 101325,
		.gas_ohm = 123456,
		.red = 1, .green = 256, .blue = 65535, .infrared = 7,
		.battery_mv = 4100,
		.battery_percent = 93,
	};
	const uint8_t expected[READING_SIZE] = {
		0x01, 0x1f, 0x04, 0x03, 0x02, 0x01, 0x80, 0x51, 0x01, 0x00, 0xf3, 0xfd,
		0xd8, 0x10, 0xcd, 0x8b, 0x01, 0x00, 0x40, 0xe2, 0x01, 0x00, 0x01, 0x00,
		0x00, 0x01, 0xff, 0xff, 0x07, 0x00, 0x04, 0x10, 0x5d,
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

int main(void)
{
	test_reading();
	test_window();
	test_crash_note();
	puts("ok");
	return 0;
}
