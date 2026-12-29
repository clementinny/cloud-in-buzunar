/* SPDX-License-Identifier: MIT */
/*
 * The VM3011 microphone, on a thread of its own. Each eighth of a second of sound becomes one
 * number and is then erased. No function gives the samples to the rest of the program.
 */
#include "microphone.h"

#include <string.h>
#include <zephyr/audio/dmic.h>
#include <zephyr/device.h>
#include <zephyr/kernel.h>
#include <zephyr/logging/log.h>

LOG_MODULE_REGISTER(microphone, LOG_LEVEL_INF);

#define BLOCK_BYTES (SOUND_BLOCK * sizeof(int16_t))
#define WAIT_MS     1000
#define RETRY_MS    5000

static const struct device *const pdm = DEVICE_DT_GET(DT_NODELABEL(pdm0));
K_MEM_SLAB_DEFINE_STATIC(blocks, BLOCK_BYTES, 6, 4);
static K_THREAD_STACK_DEFINE(stack, 2048);
static struct k_thread thread;
static K_MUTEX_DEFINE(lock);
static struct sound sound;
static struct loud loud;
static int64_t loud_began;
static bool loud_waiting;

static int listen(void)
{
	struct pcm_stream_cfg stream = {
		.pcm_rate = SOUND_HZ,
		.pcm_width = 16,
		.block_size = BLOCK_BYTES,
		.mem_slab = &blocks,
	};
	struct dmic_cfg config = {
		/* Below 1.2 MHz the microphone goes to its low power mode, with more noise. */
		.io = {.min_pdm_clk_freq = 1200000, .max_pdm_clk_freq = 3250000,
		       .min_pdm_clk_dc = 40, .max_pdm_clk_dc = 60},
		.streams = &stream,
		.channel = {.req_num_streams = 1, .req_num_chan = 1,
			    .req_chan_map_lo = dmic_build_channel_map(0, 0, PDM_CHAN_LEFT)},
	};
	int err = dmic_configure(pdm, &config);

	return err ? err : dmic_trigger(pdm, DMIC_TRIGGER_START);
}

static void hear(void *a, void *b, void *c)
{
	bool told = false;

	ARG_UNUSED(a);
	ARG_UNUSED(b);
	ARG_UNUSED(c);
	while (true) {
		void *samples;
		size_t size;
		int err = listen();

		k_mutex_lock(&lock, K_FOREVER);
		sound_start(&sound);
		k_mutex_unlock(&lock);
		while (err == 0 && (err = dmic_read(pdm, 0, &samples, &size, WAIT_MS)) == 0) {
			struct loud found;

			k_mutex_lock(&lock, K_FOREVER);
			if (size == BLOCK_BYTES && sound_block(&sound, samples, &found)) {
				loud = found;
				loud_began = k_uptime_get() - found.since * 1000 / SOUND_BLOCKS_1S;
				loud_waiting = true;
			}
			k_mutex_unlock(&lock);
			memset(samples, 0, BLOCK_BYTES);
			k_mem_slab_free(&blocks, samples);
			told = false;
		}
		/* Said once, tried for ever. */
		if (!told) {
			LOG_ERR("The microphone stopped (%d)", err);
			told = true;
		}
		(void)dmic_trigger(pdm, DMIC_TRIGGER_STOP);
		k_msleep(RETRY_MS);
		while (dmic_read(pdm, 0, &samples, &size, 0) == 0) {
			k_mem_slab_free(&blocks, samples);
		}
	}
}

int microphone_start(void)
{
	if (!device_is_ready(pdm)) {
		LOG_ERR("The microphone is not ready");
		return -ENODEV;
	}
	/* After the motion sensor: half a second of sound can wait in the driver. */
	k_thread_create(&thread, stack, K_THREAD_STACK_SIZEOF(stack), hear, NULL, NULL, NULL,
			K_PRIO_PREEMPT(6), K_FP_REGS, K_NO_WAIT);
	k_thread_name_set(&thread, "microphone");
	return 0;
}

void microphone_read(struct reading *reading)
{
	reading->flags &= ~READING_SOUND;
	k_mutex_lock(&lock, K_FOREVER);
	if (sound_take(&sound, &reading->sound, &reading->loudest)) {
		reading->flags |= READING_SOUND;
	}
	k_mutex_unlock(&lock);
}

bool microphone_took_loud(struct loud *out, int64_t *began_ms)
{
	bool waiting;

	k_mutex_lock(&lock, K_FOREVER);
	waiting = loud_waiting;
	loud_waiting = false;
	*out = loud;
	*began_ms = loud_began;
	k_mutex_unlock(&lock);
	return waiting;
}
