/* SPDX-License-Identifier: MIT */
#pragma once

#include <stdint.h>

/* What the phone receives. Little-endian, documented in README.md; the version changes with it. */
#define READING_VERSION 3
#define READING_SIZE    49

enum reading_flag {
	READING_USB = 1 << 0,     /* powered from USB, so it is also charging or full */
	READING_AIR = 1 << 1,     /* temperature, humidity and pressure are valid */
	READING_GAS = 1 << 2,     /* the heater was stable, so the gas resistance is valid */
	READING_LIGHT = 1 << 3,
	READING_BATTERY = 1 << 4,
	READING_FIELD = 1 << 5,
	READING_MOTION = 1 << 6,
	READING_SOUND = 1 << 7,
};

struct reading {
	uint8_t flags;
	uint32_t sequence;
	uint32_t uptime_s;
	int16_t temperature_centi;  /* as measured: the server subtracts the self-heating */
	uint16_t humidity_centi;
	uint32_t pressure_pa;
	uint32_t gas_ohm;           /* relative to this room, not a CO2 value */
	uint16_t red, green, blue, infrared;
	uint16_t battery_mv;
	uint8_t battery_percent;
	int16_t field[3];           /* magnetic, tenths of a microtesla */
	int16_t acceleration[3];    /* mg; at rest it shows how the node lies */
	uint16_t sound, loudest;    /* tenths of dB(A): average and loudest since the last reading */
};

void reading_encode(const struct reading *reading, uint8_t out[READING_SIZE]);
