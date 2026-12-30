/* SPDX-License-Identifier: MIT */
/*
 * CloudInBuzunar sensor node for the Nordic Thingy:53, stage 4: air, light, battery,
 * movement, magnetic field and vibrations. Sends measurements and events to one paired phone, nothing else. No sound is recorded.
 */
#include "air.h"
#include "battery.h"
#include "console.h"
#include "crash.h"
#include "detect.h"
#include "events.h"
#include "light.h"
#include "link.h"
#include "microphone.h"
#include "motion.h"
#include "window.h"

#include <stdlib.h>
#include <string.h>

#include <app_version.h>
#include <zephyr/drivers/gpio.h>
#include <zephyr/drivers/watchdog.h>
#include <zephyr/kernel.h>
#include <zephyr/logging/log.h>
#include <zephyr/random/random.h>
#include <zephyr/sys/byteorder.h>
#include <zephyr/sys/reboot.h>

LOG_MODULE_REGISTER(node, LOG_LEVEL_INF);

#define TICK_MS       500
#define SEND_EVERY_MS 10000
/* The gas sensor has a heater: measuring rarely keeps the temperature honest. */
#define AIR_EVERY_MS  60000
#define FROZEN_MS     30000
/* USB needs a moment before anything that could fail, or its log would never be seen. */
#define LOOK_FIRST_MS 6000
#define CALM_AFTER_MS 120000
/* After too many crashes, everything is tried again from time to time. */
#define RETRY_AFTER_MS (10 * 60 * 1000)
#define AIR_RETRY_MS  5000
/* What the phone did not confirm is sent once more. */
#define REPEAT_MS     30000
/* The hand that moved the node also changed the light and the field around it. */
#define AFTER_MOVE_MS 5000

static const struct gpio_dt_spec button = GPIO_DT_SPEC_GET(DT_ALIAS(sw0), gpios);
static const struct gpio_dt_spec blue = GPIO_DT_SPEC_GET(DT_ALIAS(led2), gpios);
static const struct device *const watchdog = DEVICE_DT_GET(DT_ALIAS(watchdog0));

static struct events events;
static struct lit lit;
static struct field field;

/* The recorded wave that goes to the phone in small parts. */
static struct {
	uint32_t event;
	uint16_t samples, next;
	bool waiting;
} sending;

/* In order, because the phone confirms all the events up to a number. */
static void send_waiting(int64_t now)
{
	uint8_t packet[EVENT_SIZE];
	const struct event *event = events_after(&events, 0);

	while (event) {
		event_encode(&events, event, now, packet);
		if (!link_send_event(packet)) {
			return;
		}
		event = events_after(&events, event->sequence);
	}
}

static uint32_t happened(uint8_t kind, const void *data, uint8_t length, int64_t now)
{
	uint32_t number = events_add(&events, kind, data, length, now);

	LOG_INF("Event %u, kind %u", number, kind);
	send_waiting(k_uptime_get());
	return number;
}

/* A lasting vibration is announced when it begins, and described when its wave was recorded. */
static void look_for_shakes(int64_t now)
{
	static uint32_t begun;
	struct shake_report report;
	uint8_t data[EVENT_DATA] = {0};
	int64_t began;
	uint16_t level;

	if (motion_took_shake(&began, &level)) {
		sys_put_le16(level, data);
		begun = happened(EVENT_SHAKE, data, 2, began);
	}
	if (motion_took_report(&report)) {
		sys_put_le16(report.horizontal, &data[0]);
		sys_put_le16(report.vertical, &data[2]);
		sys_put_le16(report.duration, &data[4]);
		sys_put_le32(begun, &data[6]);
		sys_put_le16(report.samples, &data[10]);
		sending.event = happened(EVENT_SHAKEN, data, 12, now);
		sending.samples = report.samples;
		sending.next = 0;
		sending.waiting = true;
	}
}

static void listen_for_noise(void)
{
	uint8_t data[EVENT_DATA] = {0};
	struct loud loud;
	int64_t began;

	if (microphone_took_loud(&loud, &began)) {
		sys_put_le16(loud.strongest, &data[0]);
		sys_put_le16(loud.usual, &data[2]);
		sys_put_le16(loud.blocks * 10 / SOUND_BLOCKS_1S, &data[4]);
		(void)happened(EVENT_LOUD, data, 6, began);
	}
	for (int kind = 0; kind < HEARD_KINDS; kind++) {
		struct recognised what;

		if (microphone_took_heard(kind, &what)) {
			data[0] = kind + 1;
			data[1] = what.likely;
			sys_put_le16(what.level, &data[2]);
			(void)happened(EVENT_HEARD, data, 4, what.at_ms);
		}
	}
}

/* The parts of a wave: u16 start, u32 event, u16 part, u16 parts, then up to 7 samples of 3 x i16. */
#define PART_HEAD    10
#define PART_SAMPLES 7

static void send_wave(void)
{
	const int16_t (*wave)[3] = motion_wave();
	uint16_t parts = (sending.samples + PART_SAMPLES - 1) / PART_SAMPLES;
	uint8_t packet[PART_HEAD + PART_SAMPLES * 6];

	while (sending.waiting) {
		uint16_t from = sending.next * PART_SAMPLES;
		uint16_t count = MIN(PART_SAMPLES, sending.samples - from);

		sys_put_le16(events.boot, &packet[0]);
		sys_put_le32(sending.event, &packet[2]);
		sys_put_le16(sending.next, &packet[6]);
		sys_put_le16(parts, &packet[8]);
		for (int i = 0; i < count; i++) {
			for (int k = 0; k < 3; k++) {
				sys_put_le16((uint16_t)wave[from + i][k], &packet[PART_HEAD + 6 * i + 2 * k]);
			}
		}
		if (!link_send_wave(packet, PART_HEAD + count * 6)) {
			return;
		}
		if (++sending.next == parts) {
			LOG_INF("Wave of event %u sent, %u parts", sending.event, parts);
			sending.waiting = false;
			motion_wave_sent();
		}
	}
}

static void put_values(uint8_t *out, const int16_t *values, int count)
{
	for (int i = 0; i < count; i++) {
		out[2 * i] = (uint16_t)values[i] & 0xff;
		out[2 * i + 1] = (uint16_t)values[i] >> 8;
	}
}

/* Twice a second: what must be noticed at once. */
static void look_around(struct reading *r, bool pairing, int64_t now)
{
	static int64_t calm_from;
	uint8_t data[EVENT_DATA];
	uint16_t before;
	int16_t values[6];

	if (motion_took_move()) {
		calm_from = now + AFTER_MOVE_MS;
		happened(EVENT_MOVED, NULL, 0, now);
	}
	/* The LED blinks next to the light sensor. */
	if (pairing) {
		lit.started = false;
		r->flags &= ~READING_LIGHT;
	} else if (light_read(r) == 0) {
		if (now < calm_from) {
			lit.started = false;
		} else if (lit_sample(&lit, r->green, &before)) {
			values[0] = (int16_t)before;
			values[1] = (int16_t)r->green;
			put_values(data, values, 2);
			happened(EVENT_LIGHT, data, 4, now);
		}
	}
	if (field_read(r) == 0) {
		if (now < calm_from) {
			field_forget(&field);
		} else if (field_sample(&field, r->field, values)) {
			memcpy(&values[3], r->field, sizeof(r->field));
			put_values(data, values, 6);
			happened(EVENT_FIELD, data, 12, now);
		}
	}
}

static int watchdog_start(void)
{
	const struct wdt_timeout_cfg limit = {
		.window.max = FROZEN_MS,
		.flags = WDT_FLAG_RESET_SOC,
	};
	int channel = device_is_ready(watchdog) ? wdt_install_timeout(watchdog, &limit) : -ENODEV;
	int err = channel < 0 ? channel : wdt_setup(watchdog, WDT_OPT_PAUSE_HALTED_BY_DBG);

	return err ? err : channel;
}

/* The light sensor is next to the LED, so the LED is on only while a phone may pair. */
static void show_pairing(bool open)
{
	if (open) {
		(void)gpio_pin_toggle_dt(&blue);
	} else {
		(void)gpio_pin_set_dt(&blue, 0);
	}
}

static void report(const struct reading *r)
{
	LOG_INF("#%u flags=%02x air=%d.%02uC %u.%02u%% %uPa gas=%uohm", r->sequence, r->flags,
		r->temperature_centi / 100, (unsigned int)(abs(r->temperature_centi) % 100),
		r->humidity_centi / 100, r->humidity_centi % 100, r->pressure_pa, r->gas_ohm);
	LOG_INF("#%u field %d %d %d, lies %d %d %d, calm below %u/10 mg", r->sequence, r->field[0], r->field[1], r->field[2],
		r->acceleration[0], r->acceleration[1], r->acceleration[2], motion_level());
	LOG_INF("#%u light r=%u g=%u b=%u ir=%u battery=%umV %u%%", r->sequence, r->red, r->green,
		r->blue, r->infrared, r->battery_mv, r->battery_percent);
	LOG_INF("#%u sound %u, loudest %u tenths of dB(A), a look takes %u us", r->sequence, r->sound,
		r->loudest, microphone_look_us());
}

int main(void)
{
	struct reading reading = {0};
	struct window window = {0};
	int64_t next_air = 0;
	int64_t next_send = 0;
	int64_t next_repeat = 0;
	uint8_t confirmation[ACK_SIZE];
	bool careful, calm = false;
	int dog;

	LOG_INF("CloudInBuzunar node %s", APP_VERSION_STRING);
	/* First of all: after a restart the old watchdog may still be running, waiting to be fed. */
	dog = watchdog_start();
	if (dog < 0) {
		LOG_ERR("The watchdog did not start (%d)", dog);
	}
	careful = crash_report();
	k_msleep(LOOK_FIRST_MS);
	(void)gpio_pin_configure_dt(&button, GPIO_INPUT);
	(void)gpio_pin_configure_dt(&blue, GPIO_OUTPUT_INACTIVE);
	events_start(&events, (uint16_t)sys_rand32_get());
	if (!careful) {
		LOG_INF("Starting the air sensor");
		(void)air_init();
		LOG_INF("Starting the motion sensors");
		(void)motion_start();
		LOG_INF("Starting the microphone");
		(void)microphone_start();
		LOG_INF("Starting Bluetooth");
		(void)link_start();
		LOG_INF("Started");
	}

	while (true) {
		int64_t now = k_uptime_get();
		bool open;

		if (window_button(&window, gpio_pin_get_dt(&button) > 0, now)) {
			LOG_WRN("A new phone can pair for the next 2 minutes");
		}
		if (link_took_pairing()) {
			window_close(&window);
		}
		open = window_is_open(&window, now);
		console_poll();
		link_allow_pairing(open);
		show_pairing(open);

		if (!calm && !careful && now >= CALM_AFTER_MS) {
			calm = true;
			crash_forget();
		}
		if (!careful && now >= next_air) {
			(void)air_read(&reading);
			/* The first time, the heater of the gas sensor is still cold. */
			next_air = now + (reading.flags & READING_GAS ? AIR_EVERY_MS : AIR_RETRY_MS);
		}
		if (!careful) {
			look_for_shakes(now);
			look_around(&reading, open, now);
			listen_for_noise();
			if (link_took_confirmation(confirmation)) {
				(void)events_confirm(&events, confirmation);
			}
			if (link_took_listener()) {
				next_repeat = 0;
				sending.next = 0; /* the link broke in the middle of a wave */
			}
			if (now >= next_repeat) {
				next_repeat = now + REPEAT_MS;
				send_waiting(now);
			}
			send_wave();
		}
		if (careful && now >= next_send) {
			next_send = now + SEND_EVERY_MS;
			LOG_ERR("Careful mode, up for %u s", (uint32_t)(now / 1000));
			crash_describe();
			if (now >= RETRY_AFTER_MS) {
				crash_forget();
				sys_reboot(SYS_REBOOT_COLD);
			}
		} else if (now >= next_send) {
			next_send = now + SEND_EVERY_MS;
			(void)battery_read(&reading);
			motion_read(&reading);
			microphone_read(&reading);
			reading.sequence++;
			reading.uptime_s = (uint32_t)(now / 1000);
			link_publish(&reading);
			report(&reading);
		}
		if (dog >= 0) {
			(void)wdt_feed(watchdog, dog);
		}
		k_msleep(TICK_MS);
	}
}
