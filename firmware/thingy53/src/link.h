/* SPDX-License-Identifier: MIT */
#pragma once

#include "events.h"
#include "reading.h"

#include <stdbool.h>

int link_start(void);
/* Keeps the reading for whoever asks, and sends it to the paired phone if it listens. */
void link_publish(const struct reading *reading);
/* Sends one event; false when nobody listens or the radio is busy. */
bool link_send_event(const uint8_t packet[EVENT_SIZE]);
/* One part of a recorded wave. */
bool link_send_wave(const uint8_t *packet, uint16_t length);
/* The last confirmation of the phone, once. */
bool link_took_confirmation(uint8_t message[ACK_SIZE]);
/* True once after a phone began to listen: what waits is sent again. */
bool link_took_listener(void);
/* While allowed, a new phone may pair; the code appears in the USB log. */
void link_allow_pairing(bool allowed);
/* True once after a phone has paired. */
bool link_took_pairing(void);
