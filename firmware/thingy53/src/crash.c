/* SPDX-License-Identifier: MIT */
#include "crash.h"

#include <zephyr/drivers/hwinfo.h>
#include <zephyr/fatal.h>
#include <zephyr/kernel.h>
#include <zephyr/logging/log.h>
#include <zephyr/sys/reboot.h>

LOG_MODULE_REGISTER(crash, LOG_LEVEL_INF);

/*
 * The last bytes of the application's memory. The bootloader and this program fill it from the
 * other end, so the note outlives a restart; its checksum tells when it did not.
 */
#define NOTE_ADDRESS (DT_REG_ADDR(DT_CHOSEN(zephyr_sram)) + DT_REG_SIZE(DT_CHOSEN(zephyr_sram)) - 64)
static struct crash_note *const note = (struct crash_note *)NOTE_ADDRESS;

void k_sys_fatal_error_handler(unsigned int reason, const struct arch_esf *esf)
{
	crash_note_fatal(note, reason, esf ? esf->basic.pc : 0, esf ? esf->basic.lr : 0);
	sys_reboot(SYS_REBOOT_COLD);
	CODE_UNREACHABLE;
}

void crash_describe(void)
{
	if (note->reason != CRASH_NONE) {
		LOG_ERR("The last crash: reason %u at 0x%08x, called from 0x%08x", note->reason,
			note->pc, note->lr);
	}
}

bool crash_report(void)
{
	uint32_t cause = 0;
	bool careful;

	crash_note_start(note);
	careful = note->restarts > CRASH_LIMIT;
	(void)hwinfo_get_reset_cause(&cause);
	(void)hwinfo_clear_reset_cause();
	LOG_INF("Reset cause 0x%x, start %u since the last calm one", cause, note->restarts);
	crash_describe();
	if (careful) {
		LOG_ERR("Too many restarts: Bluetooth and the sensors stay off");
	}
	return careful;
}

void crash_forget(void)
{
	crash_note_calm(note);
}
