/* SPDX-License-Identifier: MIT */
#include "window.h"

bool window_button(struct window *w, bool pressed, int64_t now)
{
	if (!pressed) {
		w->pressed_at = 0;
		w->handled = false;
		return false;
	}
	if (w->pressed_at == 0) {
		w->pressed_at = now;
	}
	if (w->handled || now - w->pressed_at < WINDOW_HOLD_MS) {
		return false;
	}
	w->handled = true;
	w->open_until = now + WINDOW_OPEN_MS;
	return true;
}

bool window_is_open(const struct window *w, int64_t now)
{
	return now < w->open_until;
}

void window_close(struct window *w)
{
	w->open_until = 0;
}
