/* SPDX-License-Identifier: MIT */
#pragma once

#include "reading.h"

int air_init(void);
/* Takes about 0.3 s, most of it heating the gas sensor. Clears its flags when it fails. */
int air_read(struct reading *reading);
