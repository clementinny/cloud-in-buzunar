/* SPDX-License-Identifier: MIT */
/*
 * The two sensors that stay on, the ADXL362 accelerometer and the BMM150 magnetometer, and the
 * BMI270, a better accelerometer that is switched on only to record a shake.
 */
#include "motion.h"
#include "detect.h"
#include "shake.h"

#include <math.h>
#include <string.h>
#include <zephyr/device.h>
#include <zephyr/drivers/sensor.h>
#include <zephyr/drivers/spi.h>
#include <zephyr/kernel.h>
#include <zephyr/logging/log.h>

LOG_MODULE_REGISTER(motion, LOG_LEVEL_INF);

#define PERIOD_MS (1000 / SHAKE_HZ)
#define FLOOR_MG  4.0f
/* After the shake has ended, a little of the silence that follows. */
#define AFTER_END (SHAKE_HZ * 3)
/* The better sensor needs a moment to wake up; its first values are zero. */
#define WAKE_UP   (SHAKE_HZ / 5)

static const struct device *const accelerometer = DEVICE_DT_GET(DT_NODELABEL(adxl362));
static const struct device *const recorder = DEVICE_DT_GET(DT_NODELABEL(bmi270));
static const struct device *const magnetometer = DEVICE_DT_GET(DT_NODELABEL(bmm150));
static const struct spi_dt_spec adxl_bus =
	SPI_DT_SPEC_GET(DT_NODELABEL(adxl362), SPI_WORD_SET(8) | SPI_TRANSFER_MSB);

static K_THREAD_STACK_DEFINE(stack, 3072);
static struct k_thread thread;
static atomic_t moved_flag, shake_flag, report_flag;
static atomic_t valid, level_now;
static K_MUTEX_DEFINE(lock);
static float latest[3];
static int64_t shake_began;
static uint16_t shake_strong;
static struct shake_report report;

static int16_t before[WAVE_BEFORE][3];
static uint16_t before_at;
static int16_t wave[WAVE_LENGTH][3];
/* The wave belongs to this thread until it is reported, then to the main one until it is sent. */
static atomic_t wave_taken;

static int sample(const struct device *sensor, float mg[3])
{
	struct sensor_value value[3];
	int err = sensor_sample_fetch(sensor);

	err = err ? err : sensor_channel_get(sensor, SENSOR_CHAN_ACCEL_XYZ, value);
	for (int i = 0; err == 0 && i < 3; i++) {
		mg[i] = sensor_value_to_float(&value[i]) * (1000.0f / 9.80665f);
	}
	return err;
}

/* The driver leaves the ADXL362 in its normal mode; this one has a third of the noise. */
static void quieter(void)
{
	uint8_t message[] = {0x0a, 0x2d, 0x22}; /* write POWER_CTL: ultralow noise, measuring */
	const struct spi_buf buffer = {.buf = message, .len = sizeof(message)};
	const struct spi_buf_set all = {.buffers = &buffer, .count = 1};
	int err = spi_write_dt(&adxl_bus, &all);

	if (err) {
		LOG_WRN("Low noise mode refused (%d)", err);
	}
}

static int recorder_switch(bool on)
{
	const struct sensor_value range = {.val1 = 4}, oversampling = {.val1 = 1};
	const struct sensor_value rate = {.val1 = on ? 100 : 0};
	int err = device_is_ready(recorder) ? 0 : -ENODEV;

	if (on) {
		err = err ? err : sensor_attr_set(recorder, SENSOR_CHAN_ACCEL_XYZ, SENSOR_ATTR_FULL_SCALE, &range);
		err = err ? err : sensor_attr_set(recorder, SENSOR_CHAN_ACCEL_XYZ, SENSOR_ATTR_OVERSAMPLING, &oversampling);
	}
	return err ? err : sensor_attr_set(recorder, SENSOR_CHAN_ACCEL_XYZ, SENSOR_ATTR_SAMPLING_FREQUENCY, &rate);
}

static void keep(int16_t out[3], const float mg[3])
{
	for (int i = 0; i < 3; i++) {
		float value = roundf(mg[i] * 10);

		out[i] = (int16_t)CLAMP(value, INT16_MIN, INT16_MAX);
	}
}

/* The two sensors do not agree about gravity: moves the first part of the wave to the second. */
static void join(uint16_t seam, uint16_t to)
{
	uint16_t quiet = MIN(seam, SHAKE_HZ * 2), last = MIN(to - seam, SHAKE_HZ * 2);

	for (int k = 0; k < 3 && quiet > 0 && last > 0; k++) {
		int32_t first = 0, second = 0, shift;

		for (int i = 0; i < quiet; i++) {
			first += wave[i][k];
		}
		for (int i = to - last; i < to; i++) {
			second += wave[i][k];
		}
		shift = second / last - first / quiet;
		for (int i = 0; i < seam; i++) {
			wave[i][k] = (int16_t)CLAMP(wave[i][k] + shift, INT16_MIN, INT16_MAX);
		}
	}
}

/* The strongest of the wave itself; it was recorded by the better sensor. */
static void measure(uint16_t from, uint16_t to, struct shake_report *r)
{
	float mean[3] = {0}, weight = 0, horizontal = 0, vertical = 0;

	for (int i = from; i < to; i++) {
		for (int k = 0; k < 3; k++) {
			mean[k] += (float)wave[i][k] / (to - from);
		}
	}
	for (int k = 0; k < 3; k++) {
		weight += mean[k] * mean[k];
	}
	for (int i = from + 3; i < to; i++) {
		float energy = 0, along = 0;

		for (int k = 0; k < 3; k++) {
			float smooth = (wave[i][k] + wave[i - 1][k] + wave[i - 2][k] + wave[i - 3][k]) / 4.0f - mean[k];

			energy += smooth * smooth;
			along += smooth * mean[k];
		}
		along = weight > 0 ? along * along / weight : 0;
		vertical = fmaxf(vertical, along);
		horizontal = fmaxf(horizontal, energy - along);
	}
	r->horizontal = (uint16_t)MIN(sqrtf(horizontal), UINT16_MAX);
	r->vertical = (uint16_t)MIN(sqrtf(vertical), UINT16_MAX);
}

static void watch(void *a, void *b, void *c)
{
	static struct shake shake;
	struct moved moved = {0};
	struct shake_report now = {0};
	int64_t next = k_uptime_get();
	uint16_t recorded = 0, left = 0, seam = 0;
	bool recording = false, better = false, second = false;
	float mg[3], fine[3];

	ARG_UNUSED(a);
	ARG_UNUSED(b);
	ARG_UNUSED(c);
	shake_start(&shake, FLOOR_MG);
	while (true) {
		next += PERIOD_MS;
		if (sample(accelerometer, mg) == 0) {
			enum shake_change change = shake_sample(&shake, mg);

			atomic_set(&valid, 1);
			atomic_set(&level_now, (atomic_val_t)(shake_level(&shake) * 10));
			k_mutex_lock(&lock, K_FOREVER);
			memcpy(latest, mg, sizeof(latest));
			k_mutex_unlock(&lock);
			second = !second;
			if (second) {
				const int16_t rough[3] = {(int16_t)mg[0], (int16_t)mg[1], (int16_t)mg[2]};

				if (moved_sample(&moved, rough)) {
					atomic_set(&moved_flag, 1);
				}
			}
			if (change == SHAKE_BEGAN) {
				k_mutex_lock(&lock, K_FOREVER);
				shake_began = next - (int64_t)shake.samples * PERIOD_MS;
				shake_strong = (uint16_t)(shake_level(&shake) * 10);
				k_mutex_unlock(&lock);
				atomic_set(&shake_flag, 1);
				if (!recording && atomic_cas(&wave_taken, 0, 1)) {
					recording = true;
					better = recorder_switch(true) == 0;
					now = (struct shake_report){.began_ms = shake_began};
					for (int i = 0; i < WAVE_BEFORE; i++) {
						memcpy(wave[i], before[(before_at + i) % WAVE_BEFORE], sizeof(wave[i]));
					}
					recorded = WAVE_BEFORE;
					seam = 0;
					left = WAVE_LENGTH - WAVE_BEFORE;
				}
			}
			if (recording) {
				bool use = better && recorded >= WAVE_BEFORE + WAKE_UP && sample(recorder, fine) == 0;

				/* All of the rest comes from the same sensor, or the wave would have steps. */
				if (use && seam == 0) {
					seam = recorded;
				} else if (!use && seam > 0) {
					memcpy(fine, (float[]){wave[recorded - 1][0] / 10.0f, wave[recorded - 1][1] / 10.0f,
							       wave[recorded - 1][2] / 10.0f}, sizeof(fine));
					use = true;
				}
				keep(wave[recorded++], use ? fine : mg);
				left--;
				if (change == SHAKE_ENDED) {
					now.duration = (uint16_t)(shake.samples * 10 / SHAKE_HZ);
					left = MIN(left, AFTER_END);
				}
				if (left == 0) {
					recording = false;
					if (better) {
						(void)recorder_switch(false);
					}
					if (now.duration == 0) {
						now.duration = (uint16_t)(shake.samples * 10 / SHAKE_HZ);
					}
					now.samples = recorded;
					if (seam > 0) {
						join(seam, recorded);
					}
					measure(0, recorded, &now);
					k_mutex_lock(&lock, K_FOREVER);
					report = now;
					k_mutex_unlock(&lock);
					atomic_set(&report_flag, 1);
				}
			}
			keep(before[before_at], mg);
			before_at = (before_at + 1) % WAVE_BEFORE;
		} else {
			atomic_set(&valid, 0);
		}
		if (k_uptime_get() > next + 1000) {
			next = k_uptime_get(); /* the sensor did not answer for long: do not hurry after it */
		}
		k_sleep(K_TIMEOUT_ABS_MS(next));
	}
}

int motion_start(void)
{
	if (!device_is_ready(magnetometer)) {
		LOG_ERR("BMM150 not ready");
	}
	if (recorder_switch(false) != 0) {
		LOG_ERR("BMI270 not ready");
	}
	if (!device_is_ready(accelerometer)) {
		LOG_ERR("ADXL362 not ready");
		return -ENODEV;
	}
	quieter();
	k_thread_create(&thread, stack, K_THREAD_STACK_SIZEOF(stack), watch, NULL, NULL, NULL,
			K_PRIO_PREEMPT(5), K_FP_REGS, K_NO_WAIT);
	k_thread_name_set(&thread, "motion");
	return 0;
}

bool motion_took_move(void)
{
	return atomic_cas(&moved_flag, 1, 0);
}

bool motion_took_shake(int64_t *began_ms, uint16_t *level)
{
	if (!atomic_cas(&shake_flag, 1, 0)) {
		return false;
	}
	k_mutex_lock(&lock, K_FOREVER);
	*began_ms = shake_began;
	*level = shake_strong;
	k_mutex_unlock(&lock);
	return true;
}

bool motion_took_report(struct shake_report *out)
{
	if (!atomic_cas(&report_flag, 1, 0)) {
		return false;
	}
	k_mutex_lock(&lock, K_FOREVER);
	*out = report;
	k_mutex_unlock(&lock);
	return true;
}

const int16_t (*motion_wave(void))[3]
{
	return wave;
}

void motion_wave_sent(void)
{
	atomic_set(&wave_taken, 0);
}

uint16_t motion_level(void)
{
	return (uint16_t)atomic_get(&level_now);
}

void motion_read(struct reading *reading)
{
	reading->flags &= ~READING_MOTION;
	if (atomic_get(&valid)) {
		k_mutex_lock(&lock, K_FOREVER);
		for (int i = 0; i < 3; i++) {
			reading->acceleration[i] = (int16_t)latest[i];
		}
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
