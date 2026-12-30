/* SPDX-License-Identifier: MIT */
/*
 * The VM3011 microphone, on a thread of its own. Each eighth of a second of sound becomes one
 * number, and a coarse picture of its pitches for the network that knows three kinds of sound.
 * Then it is erased; the picture, from which words cannot be made again, is overwritten after a
 * second. No function gives the samples or the picture to the rest of the program.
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
#define AGAIN_MS    50
#define RETRY_MS    5000

static const struct device *const pdm = DEVICE_DT_GET(DT_NODELABEL(pdm0));
/*
 * A second and a half of sound. When the phone comes back, the keys of the encryption keep the
 * processor busy for longer than half a second. The driver's queue is as long, in the overlay.
 */
K_MEM_SLAB_DEFINE_STATIC(blocks, BLOCK_BYTES, 14, 4);
static K_THREAD_STACK_DEFINE(stack, 3072);
static struct k_thread thread;
static K_MUTEX_DEFINE(lock);
static struct sound sound;
static struct loud loud;
static int64_t loud_began;
static bool loud_waiting;
static struct spectrum spectrum;
static struct judge judge;
static struct recognised heard[HEARD_KINDS];
static uint8_t heard_waiting;
static atomic_t look_us;
static bool can_hear;

/* Below this (35 dB really) the room is silent, and the network may rest. */
#define SILENT 46.0f

static void recognise(const int16_t *samples)
{
	static float picture[SPECTRUM_FRAMES][SPECTRUM_BANDS];
	static float levels[SOUND_BLOCKS_1S];
	static uint32_t count;
	float likely[HEARD_KINDS] = {0}, loudest = 0;
	uint8_t found;

	spectrum_feed(&spectrum, samples, SOUND_BLOCK);
	levels[count++ % SOUND_BLOCKS_1S] = sound.level;
	if (count % (SOUND_BLOCKS_1S / HEARING_HZ) != 0 || spectrum.frames < SPECTRUM_FRAMES) {
		return;
	}
	for (int i = 0; i < SOUND_BLOCKS_1S; i++) {
		loudest = MAX(loudest, levels[i]);
	}
	if (loudest >= SILENT) {
		uint32_t began = k_cycle_get_32();

		spectrum_picture(&spectrum, picture);
		hearing_look(picture, likely);
		atomic_set(&look_us, k_cyc_to_us_near32(k_cycle_get_32() - began));
	}
	found = judge_look(&judge, likely, loudest);
	if (found == 0) {
		return;
	}
	k_mutex_lock(&lock, K_FOREVER);
	for (int k = 0; k < HEARD_KINDS; k++) {
		if (found & BIT(k)) {
			heard[k] = (struct recognised){.at_ms = k_uptime_get(),
						       .level = (uint16_t)(loudest * 10),
						       .likely = (uint8_t)(likely[k] * 100)};
		}
	}
	heard_waiting |= found;
	k_mutex_unlock(&lock);
}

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
		spectrum_start(&spectrum);
		while (err == 0 && (err = dmic_read(pdm, 0, &samples, &size, WAIT_MS)) == 0) {
			struct loud found;

			k_mutex_lock(&lock, K_FOREVER);
			if (size == BLOCK_BYTES && sound_block(&sound, samples, &found)) {
				loud = found;
				loud_began = k_uptime_get() - found.since * 1000 / SOUND_BLOCKS_1S;
				loud_waiting = true;
			}
			k_mutex_unlock(&lock);
			if (can_hear && size == BLOCK_BYTES) {
				recognise(samples);
			}
			memset(samples, 0, BLOCK_BYTES);
			k_mem_slab_free(&blocks, samples);
			told = false;
		}
		(void)dmic_trigger(pdm, DMIC_TRIGGER_STOP);
		/* Said once, tried for ever: at once after a gap, slowly if it does not work. */
		if (!told) {
			LOG_ERR("The microphone stopped (%d)", err);
		}
		k_msleep(told ? RETRY_MS : AGAIN_MS);
		told = true;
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
	judge_start(&judge);
	can_hear = hearing_start();
	if (!can_hear) {
		LOG_ERR("The network does not fit");
	}
	/* After the motion sensor: more than a second of sound can wait in the driver. */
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

bool microphone_took_heard(enum heard kind, struct recognised *what)
{
	bool waiting;

	k_mutex_lock(&lock, K_FOREVER);
	waiting = heard_waiting & BIT(kind);
	heard_waiting &= ~BIT(kind);
	*what = heard[kind];
	k_mutex_unlock(&lock);
	return waiting;
}

uint32_t microphone_look_us(void)
{
	return (uint32_t)atomic_get(&look_us);
}
