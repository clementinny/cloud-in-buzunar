/* SPDX-License-Identifier: MIT */
#pragma once

#include <stdbool.h>
#include <stdint.h>

/* The board has no debug chip: after a crash, the only witness is the next start. */
#define CRASH_LIMIT 3

struct crash_note {
	uint32_t magic;
	uint32_t restarts; /* since the last time everything worked for a while */
	uint32_t reason;   /* K_ERR_...; CRASH_NONE when there was no fatal error */
	uint32_t pc;
	uint32_t lr;
	uint32_t check;
};

#define CRASH_MAGIC 0x43494231
#define CRASH_NONE  0xffffffff

/* The logic without hardware, so that it can be tested on the computer. */
bool crash_note_valid(const struct crash_note *note);
void crash_note_start(struct crash_note *note);
void crash_note_fatal(struct crash_note *note, uint32_t reason, uint32_t pc, uint32_t lr);
void crash_note_calm(struct crash_note *note);

/* Logs why the board started and what went wrong before. True: start only what cannot fail. */
bool crash_report(void);
void crash_describe(void);
/* Everything has worked for a while. */
void crash_forget(void);
