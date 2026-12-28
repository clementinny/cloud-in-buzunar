/* SPDX-License-Identifier: MIT */
#pragma once

#include <stdbool.h>
#include <stdint.h>

/* A new phone can pair only for a short time after the button on top was held down. */
#define WINDOW_HOLD_MS 3000
#define WINDOW_OPEN_MS 120000

struct window {
	int64_t pressed_at;  /* 0 = not pressed */
	int64_t open_until;
	bool handled;        /* this press has already opened the window */
};

/* Returns true at the moment when the window opens. Times are milliseconds since the start, > 0. */
bool window_button(struct window *window, bool pressed, int64_t now);
bool window_is_open(const struct window *window, int64_t now);
void window_close(struct window *window);
