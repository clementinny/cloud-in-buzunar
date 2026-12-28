/* SPDX-License-Identifier: MIT */
#pragma once

/*
 * One-letter commands over the USB cable, for finding faults on a board without a debug chip:
 *   i  state of the radio processor and of the memory shared with it
 *   b  checksums of the bootloader, to tell which version it is
 *   r  restart
 */
void console_poll(void);
