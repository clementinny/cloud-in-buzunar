/* SPDX-License-Identifier: MIT */
#include "hearing.h"
#include "model.h"

#include <math.h>
#include <string.h>

/*
 * The network is a list of layers over a picture of time, pitch and channels. Each is a 3 x 3
 * convolution of the first channel, a 3 x 3 one of every channel by itself, or a mix of the
 * channels at one point. Then the mean and the maximum over time go to one last mix.
 */
#define LAYERS ((int)(sizeof(model_layers) / sizeof(model_layers[0])))

static float weights[MODEL_WEIGHTS];
static float buffer[2][MODEL_LARGEST];
static float pooled[MODEL_POOLED];

bool hearing_start(void)
{
	const int8_t *from = model_weights;
	const float *scale = model_scales;
	float *to = weights;

	for (int i = 0; i <= LAYERS; i++) {
		int out = i < LAYERS ? model_layers[i].out : HEARD_KINDS;
		int each = i == LAYERS ? MODEL_POOLED : model_layers[i].kind == MODEL_MIX ? model_layers[i].in : 9;

		for (int c = 0; c < out; c++, scale++) {
			for (int k = 0; k < each; k++) {
				if (to == weights + MODEL_WEIGHTS) {
					return false;
				}
				*to++ = *from++ * *scale;
			}
		}
	}
	return to == weights + MODEL_WEIGHTS;
}

/* 3 x 3 with zeros around the picture; `spread`: the input has one channel for all. */
static void convolve(const float *in, int rows, int columns, int channels, int stride, bool spread,
		     const float *weight, const float *bias, float *out)
{
	int from = spread ? 1 : channels;

	for (int r = 0; r < rows; r += stride) {
		for (int q = 0; q < columns; q += stride) {
			for (int c = 0; c < channels; c++) {
				const float *w = &weight[c * 9];
				float sum = bias[c];

				for (int i = 0; i < 3; i++) {
					int y = r + i - 1;

					if (y < 0 || y >= rows) {
						continue;
					}
					for (int j = 0; j < 3; j++) {
						int x = q + j - 1;

						if (x >= 0 && x < columns) {
							sum += w[i * 3 + j] * in[(y * columns + x) * from + (spread ? 0 : c)];
						}
					}
				}
				*out++ = sum > 0 ? sum : 0;
			}
		}
	}
}

static void mix(const float *in, int points, int from, int to, const float *weight, const float *bias, float *out)
{
	for (int p = 0; p < points; p++, in += from) {
		const float *w = weight;

		for (int c = 0; c < to; c++, w += from) {
			float sum = bias[c];

			for (int k = 0; k < from; k++) {
				sum += w[k] * in[k];
			}
			*out++ = sum > 0 ? sum : 0;
		}
	}
}

void hearing_look(float picture[SPECTRUM_FRAMES][SPECTRUM_BANDS], float likely[HEARD_KINDS])
{
	const float *in = &picture[0][0], *weight = weights, *bias = model_biases;
	int rows = SPECTRUM_FRAMES, columns = SPECTRUM_BANDS, channels = 1;

	for (int i = 0; i < LAYERS; i++) {
		const struct model_layer *layer = &model_layers[i];
		float *out = buffer[i % 2];

		if (layer->kind == MODEL_MIX) {
			mix(in, rows * columns, layer->in, layer->out, weight, bias, out);
			weight += layer->in * layer->out;
		} else {
			convolve(in, rows, columns, layer->out, layer->stride, layer->kind == MODEL_FIRST, weight, bias, out);
			weight += layer->out * 9;
			rows = (rows + layer->stride - 1) / layer->stride;
			columns = (columns + layer->stride - 1) / layer->stride;
		}
		bias += layer->out;
		channels = layer->out;
		in = out;
	}
	for (int k = 0; k < columns * channels; k++) {
		float sum = 0, most = 0;

		for (int r = 0; r < rows; r++) {
			float value = in[r * columns * channels + k];

			sum += value;
			most = value > most ? value : most;
		}
		pooled[k] = sum / rows;
		pooled[columns * channels + k] = most;
	}
	for (int c = 0; c < HEARD_KINDS; c++) {
		float sum = bias[c];

		for (int k = 0; k < MODEL_POOLED; k++) {
			sum += *weight++ * pooled[k];
		}
		likely[c] = 1 / (1 + expf(-sum));
	}
}

/* Raw levels of the node: 10.7 dB more than the real ones. */
#define GLASS_LEAST 72.0f
/* A real one is 85 dB at three metres; an alarm clock or a phone is weaker. */
#define SMOKE_LEAST 66.0f
#define VOICE_LEAST 52.0f

static const struct {
	uint8_t looks, needed; /* so many of the last looks */
	uint32_t pause;
	float least;
	float limit; /* by model/report.txt */
} rules[HEARD_KINDS] = {
	/* Two of the last four seconds, then nothing new for ten minutes after the last word. */
	[HEARD_VOICE] = {8, 4, 600 * HEARING_HZ, VOICE_LEAST, 0.7f},
	/* Beeps have pauses. A microwave oven stops before this. */
	[HEARD_SMOKE_ALARM] = {24, 12, 120 * HEARING_HZ, SMOKE_LEAST, 0.7f},
	/* Dishes and keys are close to it: the server believes it only in a quiet room, or when it is very sure. */
	[HEARD_GLASS] = {2, 1, 60 * HEARING_HZ, GLASS_LEAST, 0.95f},
};

void judge_start(struct judge *j)
{
	memset(j, 0, sizeof(*j));
	for (int k = 0; k < HEARD_KINDS; k++) {
		j->limit[k] = rules[k].limit;
	}
}

uint8_t judge_look(struct judge *j, const float likely[HEARD_KINDS], float level)
{
	uint8_t heard = 0;

	for (int k = 0; k < HEARD_KINDS; k++) {
		uint32_t looks = (1u << rules[k].looks) - 1;
		bool enough;

		j->recent[k] = j->recent[k] << 1 | (likely[k] >= j->limit[k] && level >= rules[k].least);
		enough = __builtin_popcount(j->recent[k] & looks) >= rules[k].needed;
		if (enough && j->pause[k] == 0) {
			heard |= 1u << k;
		}
		if (enough) {
			j->pause[k] = rules[k].pause;
		} else if (j->pause[k] > 0) {
			j->pause[k]--;
		}
	}
	return heard;
}
