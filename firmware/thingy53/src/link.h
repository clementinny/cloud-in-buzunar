/* SPDX-License-Identifier: MIT */
#pragma once

#include "reading.h"

#include <stdbool.h>

int link_start(void);
/* Keeps the reading for whoever asks, and sends it to the paired phone if it listens. */
void link_publish(const struct reading *reading);
/* While allowed, a new phone may pair; the code appears in the USB log. */
void link_allow_pairing(bool allowed);
/* True once after a phone has paired. */
bool link_took_pairing(void);
