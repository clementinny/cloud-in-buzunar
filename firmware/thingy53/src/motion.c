/* SPDX-License-Identifier: MIT */
/* The two sensors that stay on: the ADXL362 accelerometer and the BMM150 magnetometer. */
#include "motion.h"
#include "detect.h"

#include <zephyr/device.h>
#include <zephyr/drivers/sensor.h>
#include <zephyr/kernel.h>
#include <zephyr/logging/log.h>

LOG_MODULE_REGISTER(motion, LOG_LEVEL_INF);

static const struct device *const accelerometer = DEVICE_DT_GET(DT_NODELABEL(adxl362));
static const struct device *const magnetometer = DEVICE_DT_GET(DT_NODELABEL(bmm150));

static K_THREAD_STACK_DEFINE(stack, 2048);
static struct k_thread thread;
static atomic_t moved_flag;
static atomic_t valid;
static K_MUTEX_DEFINE(lock);
static int16_t latest[3];

static int sample(int16_t mg[3])
{
	struct sensor_value value[3];
	int err = sensor_sample_fetch(accelerometer);

	err = err ? err : sensor_channel_get(accelerometer, SENSOR_CHAN_ACCEL_XYZ, value);
	for (int i = 0; err == 0 && i < 3; i++) {
		mg[i] = (int16_t)sensor_ms2_to_mg(&value[i]);
	}
	return err;
}

static void watch(void *a, void *b, void *c)
{
	struct moved moved = {0};
	int16_t mg[3];

	ARG_UNUSED(a);
	ARG_UNUSED(b);
	ARG_UNUSED(c);
	while (true) {
		if (sample(mg) == 0) {
			atomic_set(&valid, 1);
			k_mutex_lock(&lock, K_FOREVER);
			memcpy(latest, mg, sizeof(latest));
			k_mutex_unlock(&lock);
			if (moved_sample(&moved, mg)) {
				atomic_set(&moved_flag, 1);
			}
		} else {
			atomic_set(&valid, 0);
		}
		k_msleep(1000 / MOTION_HZ);
	}
}

int motion_start(void)
{
	if (!device_is_ready(magnetometer)) {
		LOG_ERR("BMM150 not ready");
	}
	if (!device_is_ready(accelerometer)) {
		LOG_ERR("ADXL362 not ready");
		return -ENODEV;
	}
	k_thread_create(&thread, stack, K_THREAD_STACK_SIZEOF(stack), watch, NULL, NULL, NULL,
			K_PRIO_PREEMPT(5), 0, K_NO_WAIT);
	k_thread_name_set(&thread, "motion");
	return 0;
}

bool motion_took_move(void)
{
	return atomic_cas(&moved_flag, 1, 0);
}

void motion_read(struct reading *reading)
{
	reading->flags &= ~READING_MOTION;
	if (atomic_get(&valid)) {
		k_mutex_lock(&lock, K_FOREVER);
		memcpy(reading->acceleration, latest, sizeof(latest));
		k_mutex_unlock(&lock);
		reading->flags |= READING_MOTION;
	}
}

int field_read(struct reading *reading)
{
	struct sensor_value value[3];
	int err = device_is_ready(magnetometer) ? sensor_sample_fetch(magnetometer) : -ENODEV;

	reading->flags &= ~READING_FIELD;
	err = err ? err : sensor_channel_get(magnetometer, SENSOR_CHAN_MAGN_XYZ, value);
	if (err) {
		return err;
	}
	for (int i = 0; i < 3; i++) {
		/* From millionths of a gauss to tenths of a microtesla. */
		reading->field[i] = (int16_t)CLAMP(sensor_value_to_micro(&value[i]) / 1000, INT16_MIN, INT16_MAX);
	}
	reading->flags |= READING_FIELD;
	return 0;
}
