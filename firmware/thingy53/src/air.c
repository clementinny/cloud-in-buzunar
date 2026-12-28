/* SPDX-License-Identifier: MIT */
/* Temperature, humidity, pressure and gas resistance from the BME688, through Bosch's own code. */
#include "air.h"

#include <string.h>

#include <bme68x.h>
#include <zephyr/device.h>
#include <zephyr/drivers/i2c.h>
#include <zephyr/kernel.h>
#include <zephyr/logging/log.h>

LOG_MODULE_REGISTER(air, LOG_LEVEL_INF);

#define HEATER_C  320
#define HEATER_MS 150
#define CHUNK     32

static const struct i2c_dt_spec bus = I2C_DT_SPEC_GET(DT_NODELABEL(bme688));

static struct bme68x_dev sensor;
static struct bme68x_conf conf = {
	.os_hum = BME68X_OS_2X,
	.os_temp = BME68X_OS_8X,
	.os_pres = BME68X_OS_4X,
	.filter = BME68X_FILTER_OFF,
	.odr = BME68X_ODR_NONE,
};
static struct bme68x_heatr_conf heater = {
	.enable = BME68X_ENABLE,
	.heatr_temp = HEATER_C,
	.heatr_dur = HEATER_MS,
};
static bool ready;

static int8_t bus_read(uint8_t reg, uint8_t *data, uint32_t length, void *context)
{
	ARG_UNUSED(context);
	return i2c_burst_read_dt(&bus, reg, data, length) ? -1 : 0;
}

/* Bosch's code sends the first value and then pairs of (register, value) in one transfer. */
static int8_t bus_write(uint8_t reg, const uint8_t *data, uint32_t length, void *context)
{
	uint8_t packet[CHUNK + 1];

	ARG_UNUSED(context);
	if (length > CHUNK) {
		return -1;
	}
	packet[0] = reg;
	memcpy(&packet[1], data, length);
	return i2c_write_dt(&bus, packet, length + 1) ? -1 : 0;
}

static void pause_us(uint32_t period, void *context)
{
	ARG_UNUSED(context);
	k_usleep(period);
}

int air_init(void)
{
	int8_t result;

	ready = false;
	if (!i2c_is_ready_dt(&bus)) {
		return -ENODEV;
	}
	sensor = (struct bme68x_dev){
		.intf = BME68X_I2C_INTF,
		.read = bus_read,
		.write = bus_write,
		.delay_us = pause_us,
		.amb_temp = 25,
	};
	result = bme68x_init(&sensor);
	if (result == BME68X_OK) {
		result = bme68x_set_conf(&conf, &sensor);
	}
	if (result == BME68X_OK) {
		result = bme68x_set_heatr_conf(BME68X_FORCED_MODE, &heater, &sensor);
	}
	if (result != BME68X_OK) {
		LOG_ERR("BME688 not ready (%d)", result);
		return -EIO;
	}
	LOG_INF("BME688 ready, variant %u", sensor.variant_id);
	ready = true;
	return 0;
}

int air_read(struct reading *reading)
{
	struct bme68x_data data = {0};
	uint8_t fields = 0;
	int8_t result;

	reading->flags &= ~(READING_AIR | READING_GAS);
	if (!ready && air_init() != 0) {
		return -EIO;
	}
	result = bme68x_set_op_mode(BME68X_FORCED_MODE, &sensor);
	if (result == BME68X_OK) {
		k_usleep(bme68x_get_meas_dur(BME68X_FORCED_MODE, &conf, &sensor) + HEATER_MS * 1000);
		result = bme68x_get_data(BME68X_FORCED_MODE, &data, &fields, &sensor);
	}
	if (result != BME68X_OK || fields == 0) {
		LOG_WRN("BME688 gave no data (%d)", result);
		ready = false; /* start again from the beginning next time */
		return -EIO;
	}
	reading->temperature_centi = data.temperature;
	reading->humidity_centi = data.humidity / 10;
	reading->pressure_pa = data.pressure;
	reading->flags |= READING_AIR;
	if ((data.status & BME68X_GASM_VALID_MSK) && (data.status & BME68X_HEAT_STAB_MSK)) {
		reading->gas_ohm = data.gas_resistance;
		reading->flags |= READING_GAS;
	}
	return 0;
}
