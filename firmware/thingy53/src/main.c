/* SPDX-License-Identifier: MIT */
/*
 * CloudInBuzunar sensor node for the Nordic Thingy:53, stage 1: air, light and battery.
 * Sends measurements to one paired phone and nothing else. No sound is recorded.
 */
#include "air.h"
#include "battery.h"
#include "console.h"
#include "crash.h"
#include "light.h"
#include "link.h"
#include "window.h"

#include <stdlib.h>

#include <app_version.h>
#include <zephyr/drivers/gpio.h>
#include <zephyr/drivers/watchdog.h>
#include <zephyr/kernel.h>
#include <zephyr/logging/log.h>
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

static const struct gpio_dt_spec button = GPIO_DT_SPEC_GET(DT_ALIAS(sw0), gpios);
static const struct gpio_dt_spec blue = GPIO_DT_SPEC_GET(DT_ALIAS(led2), gpios);
static const struct device *const watchdog = DEVICE_DT_GET(DT_ALIAS(watchdog0));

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
	LOG_INF("#%u light r=%u g=%u b=%u ir=%u battery=%umV %u%%", r->sequence, r->red, r->green,
		r->blue, r->infrared, r->battery_mv, r->battery_percent);
}

int main(void)
{
	struct reading reading = {0};
	struct window window = {0};
	int64_t next_air = 0;
	int64_t next_send = 0;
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
	if (!careful) {
		LOG_INF("Starting the air sensor");
		(void)air_init();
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
			(void)light_read(&reading);
			(void)battery_read(&reading);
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
