/* SPDX-License-Identifier: MIT */
#include "crash.h"

static uint32_t sum(const struct crash_note *n)
{
	return ~(n->magic ^ (n->restarts * 31) ^ (n->reason * 37) ^ (n->pc * 41) ^ (n->lr * 43));
}

static void seal(struct crash_note *n)
{
	n->magic = CRASH_MAGIC;
	n->check = sum(n);
}

bool crash_note_valid(const struct crash_note *n)
{
	return n->magic == CRASH_MAGIC && n->check == sum(n);
}

void crash_note_calm(struct crash_note *n)
{
	n->restarts = 0;
	n->reason = CRASH_NONE;
	n->pc = 0;
	n->lr = 0;
	seal(n);
}

void crash_note_start(struct crash_note *n)
{
	if (!crash_note_valid(n)) {
		crash_note_calm(n);
	}
	n->restarts++;
	seal(n);
}

void crash_note_fatal(struct crash_note *n, uint32_t reason, uint32_t pc, uint32_t lr)
{
	n->reason = reason;
	n->pc = pc;
	n->lr = lr;
	seal(n);
}
