/* SPDX-License-Identifier: MIT */
#include "light.h"

#include <zephyr/device.h>
#include <zephyr/drivers/sensor.h>

static const struct device *const sensor = DEVICE_DT_GET(DT_NODELABEL(bh1749));

static int channel(enum sensor_channel channel, uint16_t *out)
{
	struct sensor_value value;
	int err = sensor_channel_get(sensor, channel, &value);

	if (err == 0) {
		*out = value.val1;
	}
	return err;
}

int light_read(struct reading *reading)
{
	int err = device_is_ready(sensor) ? sensor_sample_fetch(sensor) : -ENODEV;

	reading->flags &= ~READING_LIGHT;
	err = err ? err : channel(SENSOR_CHAN_RED, &reading->red);
	err = err ? err : channel(SENSOR_CHAN_GREEN, &reading->green);
	err = err ? err : channel(SENSOR_CHAN_BLUE, &reading->blue);
	err = err ? err : channel(SENSOR_CHAN_IR, &reading->infrared);
	if (err == 0) {
		reading->flags |= READING_LIGHT;
	}
	return err;
}
