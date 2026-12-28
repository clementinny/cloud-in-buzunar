/* SPDX-License-Identifier: MIT */
#include "battery.h"

#include <hal/nrf_usbreg.h>
#include <zephyr/device.h>
#include <zephyr/drivers/fuel_gauge.h>

static const struct device *const gauge = DEVICE_DT_GET(DT_NODELABEL(fuel_gauge));

int battery_read(struct reading *reading)
{
	union fuel_gauge_prop_val voltage, charge;
	int err = device_is_ready(gauge) ? 0 : -ENODEV;

	reading->flags &= ~(READING_BATTERY | READING_USB);
	if (nrf_usbreg_status_get(NRF_USBREGULATOR) & NRF_USBREG_STATUS_VBUSDETECT_MASK) {
		reading->flags |= READING_USB;
	}
	err = err ? err : fuel_gauge_get_prop(gauge, FUEL_GAUGE_VOLTAGE, &voltage);
	err = err ? err : fuel_gauge_get_prop(gauge, FUEL_GAUGE_RELATIVE_STATE_OF_CHARGE, &charge);
	if (err == 0) {
		reading->battery_mv = voltage.voltage / 1000;
		reading->battery_percent = charge.relative_state_of_charge;
		reading->flags |= READING_BATTERY;
	}
	return err;
}
