/* SPDX-License-Identifier: MIT */
#pragma once

#include "reading.h"

#include <stdbool.h>

/* Watches the accelerometer on a thread of its own. */
int motion_start(void);
/* True once after the node was moved. */
bool motion_took_move(void);
void motion_read(struct reading *reading);
int field_read(struct reading *reading);
