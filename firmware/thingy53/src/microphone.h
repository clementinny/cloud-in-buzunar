/* SPDX-License-Identifier: MIT */
#pragma once

#include "reading.h"
#include "sound.h"

#include <stdbool.h>
#include <stdint.h>

int microphone_start(void);
/* How loud it was since the last reading. */
void microphone_read(struct reading *reading);
bool microphone_took_loud(struct loud *loud, int64_t *began_ms);
