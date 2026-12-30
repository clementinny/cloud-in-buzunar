/* SPDX-License-Identifier: MIT */
#include "console.h"

#include <hal/nrf_ipc.h>
#include <hal/nrf_reset.h>
#include <zephyr/drivers/uart.h>
#include <zephyr/kernel.h>
#include <zephyr/logging/log.h>
#include <zephyr/sys/crc.h>
#include <zephyr/sys/reboot.h>

LOG_MODULE_REGISTER(console, LOG_LEVEL_INF);

#define BOOTLOADER_SIZE 0x10000
#define PART            0x4000

static const struct device *const usb = DEVICE_DT_GET(DT_CHOSEN(zephyr_console));
static const volatile uint32_t *const shared = (const volatile uint32_t *)DT_REG_ADDR(DT_CHOSEN(zephyr_ipc_shm));

static void radio(void)
{
	LOG_INF("Radio processor %s", NRF_RESET->NETWORK.FORCEOFF & 1 ? "held off" : "running");
	LOG_INF("Shared memory %p: %08x %08x %08x %08x", (const void *)shared, shared[0], shared[1],
		shared[2], shared[3]);
	for (int i = 0; i < NRFX_ARRAY_SIZE(NRF_IPC->EVENTS_RECEIVE); i++) {
		if (NRF_IPC->EVENTS_RECEIVE[i]) {
			LOG_INF("Signal %d is waiting", i);
		}
	}
}

static void bootloader(void)
{
	for (uint32_t at = 0; at < BOOTLOADER_SIZE; at += PART) {
		LOG_INF("Bootloader %05x: %08x", at, crc32_ieee((const uint8_t *)at, PART));
	}
}

void console_poll(void)
{
	unsigned char c;

	while (device_is_ready(usb) && uart_poll_in(usb, &c) == 0) {
		if (c == 'i') {
			radio();
		} else if (c == 'b') {
			bootloader();
		} else if (c == 'r') {
			LOG_WRN("Restarting");
			k_msleep(200);
			sys_reboot(SYS_REBOOT_COLD);
		}
	}
}
