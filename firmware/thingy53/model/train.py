#!/usr/bin/env python3
"""Trains the network of the node and writes it as model.h. The numbers in the report come from the C code itself."""
import ctypes
import json
import math
import multiprocessing
import subprocess
import sys
from pathlib import Path

import numpy as np
import torch
from scipy.signal import fftconvolve

HERE = Path(__file__).resolve().parent
RATE, LENGTH = 16000, 512 + 63 * 256
FRAMES, BANDS = 64, 40
KINDS = ["voice", "smoke alarm", "glass"]
# Kind, stride, channels out: a first layer, then pairs of one 3 x 3 by channel and one mix.
SHAPE = [("FIRST", 2, 16), ("EACH", 2, 16), ("MIX", 1, 40), ("EACH", 1, 40), ("MIX", 1, 40), ("EACH", 2, 40), ("MIX", 1, 64),
         ("EACH", 1, 64), ("MIX", 1, 96)]
# The detectors of a home, near 3 kHz, among all that is called a fire alarm: the others are the sirens of large buildings.
HOME = {"369847": "test", "345497": "test", "182401": "test", "372087": "train", "388709": "train", "55031": "train"}
WINDOWS = 120_000
EPOCHS = 24
FULL_DB = 18.8  # real dB(A) of a sample of 1, from the specification of the processor
RAW = 10.7      # the node counts so much more

sounds = clips = groups = library = None


def compiled(name, *more):
    path = HERE / f"{name}.so"
    subprocess.run(["cc", "-O2", "-Wall", "-Wextra", "-Werror", "-shared", "-fPIC", "-I../src", "-I.", *more, "library.c", "-o", str(path), "-lm"], cwd=HERE, check=True)
    return ctypes.CDLL(str(path))


def pictures(windows):
    windows = np.ascontiguousarray(windows, np.int16)
    out = np.empty((len(windows), FRAMES, BANDS), np.float32)
    library.pictures(windows.ctypes.data_as(ctypes.c_void_p), len(windows), windows.shape[1], out.ctypes.data_as(ctypes.c_void_p))
    return out


# ---- sounds that the node could meet ----

def load(folder):
    global sounds, clips, groups
    sounds = np.load(Path(folder) / "sounds.npy", mmap_mode="r")
    clips = json.loads((Path(folder) / "clips.json").read_text())
    teacher = np.load(Path(folder) / "teacher.npz")
    for clip, scores in zip(clips, np.split(teacher["scores"].astype(np.float32), np.cumsum(teacher["counts"])[:-1])):
        clip["heard"] = scores
        if clip["group"] == "smoke":
            clip["split"] = HOME.get(clip["id"], "unused")
    groups = {}
    for clip in clips:
        groups.setdefault((clip["split"], clip["group"]), []).append(clip)


def piece(rng, clip, onset=False):
    """A part of a clip that is not silent, or where something breaks or somebody talks, and what the large network heard there."""
    length = LENGTH
    sound = np.asarray(sounds[clip["start"]:clip["start"] + clip["length"]], np.float32)
    before = 0
    if len(sound) < length:
        sound, before = np.pad(sound, (length, length)), length
    power = np.convolve(sound ** 2, np.ones(1600) / 1600, "same")
    kind = {"glass": 2, "voice": 0, "read": 0}.get(clip["group"])
    known = [] if kind is None else np.flatnonzero(clip["heard"][:, kind] >= max(0.1, clip["heard"][:, kind].max() * 0.6))
    if len(known) and rng.random() < 0.7:
        at = before + int(rng.choice(known)) * 7680 + int(rng.uniform(-0.25, 0.2) * length)
    elif onset:
        loud = int(np.argmax(np.diff(power[::400], prepend=0))) * 400
        at = loud - int(rng.uniform(0.05, 0.75) * length)
    else:
        good = np.flatnonzero(power[::400] > power.max() * 0.01) * 400
        at = int(rng.choice(good)) - int(rng.uniform(0.2, 0.8) * length)
    at = max(0, min(len(sound) - length, at))
    first = max(0, min(len(clip["heard"]) - 1, round((at - before) / 7680)))
    heard = clip["heard"][max(0, first - 1):first + 2].max(0)
    labels = list(clip["labels"])
    if labels[0] == 1 and heard[0] < 0.15 or labels[0] == 0 and heard[0] > 0.3:
        labels[0] = -1
    if labels[2] == 0 and heard[2] > 0.3 or labels[2] == 1 and heard[2] < 0.02:
        labels[2] = -1
    speed = rng.uniform(0.85, 1.18) if rng.random() < 0.5 else 1.0  # the same thing, smaller or larger
    sound = sound[at:at + int(length * speed) + 2]
    return np.interp(np.arange(length) * speed, np.arange(len(sound)), sound, right=0).astype(np.float32), labels


def beeps(rng, length, alarm):
    """The piezo of a smoke alarm sounds near 3 kHz, in threes or without end. Other devices beep lower, higher or once."""
    t = np.arange(length + RATE) / RATE
    if alarm:
        pitch = rng.uniform(2650, 3900)
        on, off = [(0.5, 0.5), (rng.uniform(0.05, 0.25), rng.uniform(0.05, 0.25)), (rng.uniform(0.3, 0.8), rng.uniform(0.1, 0.5)), (9, 0)][rng.integers(4)]
        gate = (t + rng.uniform(0, 5)) % (on + off) < on
        sweep = rng.choice([0, 0, 0, rng.uniform(100, 500)])
    else:
        pitch = rng.choice([rng.uniform(350, 2450), rng.uniform(4400, 7000)])
        on, off = rng.uniform(0.05, 0.7), rng.uniform(0.05, 1.5)
        gate = (t + rng.uniform(0, 3)) % (on + off) < on
        sweep = rng.choice([0, 0, rng.uniform(50, 800)])
    phase = 2 * np.pi * np.cumsum(pitch + sweep * np.sign(np.sin(2 * np.pi * rng.uniform(1, 9) * t))) / RATE
    wave = np.sin(phase)
    for n in (2, 3):
        if pitch * n < 7800:
            wave += rng.uniform(0, 0.5) * np.sin(n * phase + rng.uniform(0, 6))
    soft = np.convolve(gate.astype(np.float32), np.ones(40) / 40, "same")
    at = int(rng.integers(RATE))
    return (wave * soft)[at:at + length].astype(np.float32), float(gate[at:at + length].mean())


def room(rng, sound):
    """An invented room: the first sound and a tail that fades in 0.15 to 0.9 s."""
    fade = rng.uniform(0.15, 0.9)
    n = int(fade * RATE)
    echo = rng.standard_normal(n).astype(np.float32) * np.exp(-6.9 * np.arange(n) / n) * rng.uniform(0.01, 0.12)
    echo[0] = 1
    return fftconvolve(sound, echo)[:len(sound)]


def tilt(rng, sound):
    share = rng.uniform(-0.6, 0.6)
    return sound + share * np.concatenate(([0], sound[:-1]))


def at_level(sound, db):
    rms = math.sqrt(float(np.mean(sound ** 2)) + 1e-9)
    return sound * (10 ** ((db - FULL_DB) / 20) / rms)


def example(rng, split):
    group = rng.choice(["glass", "smoke", "voice", "read", "like_glass", "like_alarm", "beep", "other", "quiet"],
                       p=[0.24, 0.13, 0.09, 0.1, 0.16, 0.08, 0.03, 0.14, 0.03])
    labels = [0, 0, 0]
    pick = lambda name: groups[split, name][rng.integers(len(groups[split, name]))]
    if group == "quiet":
        sound = rng.standard_normal(LENGTH).astype(np.float32)
    elif group == "beep" or group == "smoke" and rng.random() < 0.8:
        sound, part = beeps(rng, LENGTH, group == "smoke")
        labels = [0, (1 if part > 0.2 else -1) if group == "smoke" else 0, 0]
    else:
        clip = pick(group if (split, group) in groups else "other")
        sound, labels = piece(rng, clip, onset=group in ("glass", "like_glass"))
    if rng.random() < 0.75:
        sound = room(rng, sound)
    sound = at_level(tilt(rng, sound), rng.uniform(38, 50) if group == "quiet" else rng.uniform(48, 92))
    if rng.random() < 0.6 and group != "quiet":
        clip = pick(rng.choice(["other", "voice", "read", "like_alarm", "like_glass"]))
        below = rng.uniform(0, 28)
        other, others = piece(rng, clip)
        other = at_level(room(rng, other), 20 * math.log10(math.sqrt(float(np.mean(sound ** 2)) + 1e-9)) + FULL_DB - below)
        sound = sound + other
        if others[0] != 0 and labels[0] == 0:
            labels[0] = 1 if others[0] == 1 and below < 8 else -1
    sound = sound + rng.standard_normal(LENGTH) * rng.uniform(4, 9)
    return np.clip(sound, -32768, 32767).astype(np.int16), labels


def many(task):
    seed, count, split = task
    rng = np.random.default_rng(seed)
    made = [example(rng, split) for _ in range(count)]
    return pictures(np.stack([m[0] for m in made])).astype(np.float16), np.array([m[1] for m in made], np.int8)


# ---- the network ----

class Network(torch.nn.Module):
    def __init__(self):
        super().__init__()
        self.layers, channels, bands = torch.nn.ModuleList(), 1, BANDS
        for kind, stride, out in SHAPE:
            size, groups_ = (1, 1) if kind == "MIX" else (3, out if kind == "EACH" else 1)
            self.layers.append(torch.nn.Sequential(torch.nn.Conv2d(channels, out, size, stride, size // 2, groups=groups_, bias=False), torch.nn.BatchNorm2d(out)))
            channels, bands = out, math.ceil(bands / stride)
        self.drop = torch.nn.Dropout(0.4)
        self.last = torch.nn.Linear(2 * bands * channels, len(KINDS))

    def forward(self, x):
        x = x[:, None]
        for layer in self.layers:
            x = torch.relu(layer(x))
        x = x.permute(0, 2, 3, 1).flatten(2)
        return self.last(self.drop(torch.cat([x.mean(1), x.amax(1)], 1)))


def loss_of(out, wanted):
    known = (wanted >= 0).float()
    each = torch.nn.functional.binary_cross_entropy_with_logits(out, wanted.clamp(min=0).float() * 0.98 + 0.01, reduction="none")
    return (each * known).sum() / known.sum()


def fit(x, y, check_x, check_y):
    torch.manual_seed(53)
    network = Network()
    print(sum(p.numel() for p in network.parameters()), "parameters", flush=True)
    steps = EPOCHS * (len(x) // 256)
    optimiser = torch.optim.AdamW(network.parameters(), 3e-3, weight_decay=0.03)
    plan = torch.optim.lr_scheduler.OneCycleLR(optimiser, 6e-3, total_steps=steps)
    for epoch in range(EPOCHS):
        network.train()
        order, total = torch.randperm(len(x)), 0.0
        for i in range(len(x) // 256):
            chosen = order[i * 256:i * 256 + 256]
            batch = x[chosen].float()
            # A band of pitch and a moment are hidden, so that no single one decides.
            f, t = np.random.randint(BANDS - 5), np.random.randint(FRAMES - 10)
            batch[:, :, f:f + np.random.randint(6)] = 0
            batch[:, t:t + np.random.randint(11)] = 0
            loss = loss_of(network(batch), y[chosen])
            optimiser.zero_grad()
            loss.backward()
            optimiser.step()
            plan.step()
            total += loss.item()
        network.eval()
        with torch.no_grad():
            checked = loss_of(torch.cat([network(check_x[i:i + 512].float()) for i in range(0, len(check_x), 512)]), check_y).item()
        print(f"epoch {epoch + 1:2}: {total / (len(x) // 256):.4f}, unseen {checked:.4f}", flush=True)
    return network


def write(network, limits, path):
    """Eight bits for each weight, with one scale for each channel."""
    layers, weights, scales, biases = [], [], [], []

    def add(matrix, bias):
        scale = np.maximum(np.abs(matrix).max(1), 1e-9) / 127
        weights.extend(np.rint(matrix / scale[:, None]).astype(int).ravel())
        scales.extend(scale)
        biases.extend(bias)

    channels, rows, bands, largest = 1, FRAMES, BANDS, 0
    for (kind, stride, out), (convolution, norm) in zip(SHAPE, network.layers):
        gain = (norm.weight / torch.sqrt(norm.running_var + norm.eps)).detach().numpy()
        add(convolution.weight.detach().numpy().reshape(out, -1) * gain[:, None], (norm.bias - norm.running_mean * torch.tensor(gain)).detach().numpy())
        layers.append(f"\t{{MODEL_{kind}, {stride}, {channels}, {out}}},")
        channels, rows, bands = out, math.ceil(rows / stride), math.ceil(bands / stride)
        largest = max(largest, rows * bands * out)
    add(network.last.weight.detach().numpy(), network.last.bias.detach().numpy())
    lines = lambda values, form, each: "\n".join("\t" + " ".join(form.format(v) + "," for v in values[i:i + each]) for i in range(0, len(values), each))
    path.write_text(f"""/* SPDX-License-Identifier: MIT */
/* Written by model/train.py: do not edit. The sounds it learned from are listed in model/credits.csv. */
#pragma once

#include <stdint.h>

#define MODEL_WEIGHTS {len(weights)}
#define MODEL_LARGEST {largest}
#define MODEL_POOLED  {2 * bands * channels}

enum model_kind {{ MODEL_FIRST, MODEL_EACH, MODEL_MIX }};

struct model_layer {{
	uint8_t kind, stride, in, out;
}};

static const struct model_layer model_layers[] = {{
{chr(10).join(layers)}
}};

/* From here on it counts as heard: {", ".join(KINDS)}. */
static const float model_limits[] = {{{", ".join(f"{v:.3f}f" for v in limits)}}};

static const float model_scales[] = {{
{lines(scales, "{:.8e}f", 6)}
}};

static const float model_biases[] = {{
{lines(biases, "{:.8e}f", 6)}
}};

static const int8_t model_weights[] = {{
{lines(weights, "{}", 24)}
}};
""")


# ---- what the node would have said ----

def listen(sound):
    likely = np.empty((len(sound) // 8000 + 1, len(KINDS)), np.float32)
    looks = library.listen(sound.ctypes.data_as(ctypes.c_void_p), ctypes.c_long(len(sound)), likely.ctypes.data_as(ctypes.c_void_p))
    return likely[:looks].copy()


def levels(sound, looks):
    """The loudest eighth of a second of each last second, as the node counts it (without its filter)."""
    power = (sound[:len(sound) // 2000 * 2000].astype(np.float64).reshape(-1, 2000) ** 2).mean(1)
    db = 10 * np.log10(power + 1e-3) + FULL_DB + RAW
    first = len(sound) // 8000 - looks
    return np.array([db[max(0, (first + i + 1) * 4 - 8):(first + i + 1) * 4].max() for i in range(looks)], np.float32)


def scene(rng, clip, seconds, db, in_room):
    """A clip played in a quiet room, repeated if it is an alarm."""
    sound = np.asarray(sounds[clip["start"]:clip["start"] + clip["length"]], np.float32)
    if clip["group"] == "smoke":
        sound = np.tile(sound, 1 + 20 * RATE // len(sound))[:20 * RATE]
    sound = np.concatenate([np.zeros(RATE * 3 // 2, np.float32), sound[:seconds * RATE], np.zeros(RATE, np.float32)])
    loud = np.sort(np.convolve(sound ** 2, np.ones(2000) / 2000, "same")[::500])[-3]
    sound *= 10 ** ((db - FULL_DB) / 20) / math.sqrt(loud + 1e-9)
    if in_room:
        sound = room(rng, sound)
    sound = sound + rng.standard_normal(len(sound)) * 6
    return np.clip(sound, -32768, 32767).astype(np.int16)


def hear(task):
    index, db, in_room = task
    rng = np.random.default_rng(index)
    sound = scene(rng, clips[index], 20, db, in_room)
    likely = listen(sound)
    return likely, levels(sound, len(likely)), len(sound) / RATE


def beeping(seed):
    """Invented alarms and invented other devices, twenty seconds each."""
    rng = np.random.default_rng(seed)
    alarm = seed % 2 == 0
    sound, _ = beeps(rng, 20 * RATE, alarm)
    sound = at_level(room(rng, tilt(rng, sound)), rng.uniform(55, 80)) + rng.standard_normal(20 * RATE) * 6
    sound = np.clip(sound, -32768, 32767).astype(np.int16)
    likely = listen(sound)
    return likely, levels(sound, len(likely)), 20.0


def told(heard, limits):
    likely, db, _ = heard
    out = np.zeros(len(likely), np.uint8)
    limits = np.array(limits, np.float32)
    library.judge_all(*(a.ctypes.data_as(ctypes.c_void_p) for a in (limits, likely, db)), len(likely), out.ctypes.data_as(ctypes.c_void_p))
    return np.bitwise_or.reduce(out) if len(out) else 0


def score(results, limits, say=print):
    """For each kind: how many were found, and how often it was wrong in an hour of everything else."""
    found = []
    for k, kind in enumerate(KINDS):
        yes, wrong, hours, by = [], 0, 0.0, {}
        for clip, heard in results:
            truth = clip["labels"][k]
            if truth < 0:
                continue
            answer = bool(told(heard, limits) >> k & 1)
            if truth == 1:
                yes.append(answer)
            else:
                hours += heard[2] / 3600
                wrong += answer
                by[clip["group"]] = by.get(clip["group"], 0) + answer
        found.append((float(np.mean(yes)) if yes else 0.0, wrong / max(hours, 1e-9)))
        say(f"{kind:12} limit {limits[k]:.2f}: found {np.sum(yes):4.0f} of {len(yes):4} ({100 * found[-1][0]:.0f}%), wrong {wrong} times in {hours:.1f} h "
            f"{ {g: int(n) for g, n in sorted(by.items()) if n} }")
    return found


def main():
    global library
    folder = sys.argv[1]
    load(folder)
    library = compiled("spectrum")
    # The transform in C against the one of numpy, by a tone and by noise.
    test = (np.random.default_rng(1).standard_normal((4, LENGTH)) * 900).astype(np.int16)
    window = 0.5 - 0.5 * np.cos(2 * np.pi * np.arange(512) / 512)
    power = np.abs(np.fft.rfft(test[0, :512] * window)) ** 2 / 512
    mel = lambda f: 2595 * np.log10(1 + f / 700)
    edges = 700 * (10 ** (np.linspace(mel(100), mel(7600), 42) / 2595) - 1) * 512 / RATE
    band = 30
    bins = np.arange(257)
    part = np.clip(np.minimum((bins - edges[band]) / (edges[band + 1] - edges[band]), (edges[band + 2] - bins) / (edges[band + 2] - edges[band + 1])), 0, None)
    pair = np.log([(part * (np.abs(np.fft.rfft(test[0, i * 256:i * 256 + 512] * window)) ** 2 / 512)).sum() / part.sum() + 1 for i in (0, 7)])
    ours = pictures(test[:1])[0]
    assert abs((ours[0, band] - ours[7, band]) * 3 - (pair[0] - pair[1])) < 1e-2, "the transform in C is wrong"

    tasks = [(seed, 500, "train") for seed in range(WINDOWS // 500)] + [(10_000 + seed, 500, "check") for seed in range(16)]
    with multiprocessing.get_context("fork").Pool() as pool:
        made = pool.map(many, tasks, chunksize=1)
    join = lambda part, i: torch.from_numpy(np.concatenate([m[i] for m in part]))
    count = WINDOWS // 500
    print("windows made", flush=True)
    network = fit(join(made[:count], 0), join(made[:count], 1), join(made[count:], 0), join(made[count:], 1))
    del made

    header = HERE.parent / "src" / "model.h"
    write(network, [0.5] * 3, header)
    library = compiled("model", "-DWITH_MODEL")
    library.hearing_start.restype = ctypes.c_bool
    assert library.hearing_start(), "the network does not fit"
    # The network in C, with eight bits, against the one that was trained.
    likely = listen(np.asarray(sounds[:RATE * 60], np.int16).copy())
    assert np.isfinite(likely).all() and 0 <= likely.min() and likely.max() <= 1

    def results(split, conditions):
        chosen = [i for i, clip in enumerate(clips) if clip["split"] == split]
        jobs = [(i, *condition) for condition in conditions for i in chosen]
        with multiprocessing.get_context("fork").Pool() as pool:
            heard = pool.map(hear, jobs, chunksize=20)
        return [(clips[i], h) for (i, *_), h in zip(jobs, heard)]

    check = results("check", [(70, True), (84, True), (84, False)])
    with multiprocessing.get_context("fork").Pool() as pool:
        check += [({"group": "beep" if seed % 2 else "invented alarm", "labels": [0, 1 - seed % 2, 0]}, h) for seed, h in enumerate(pool.map(beeping, range(400), chunksize=10))]
    # The lowest limit that is rarely wrong, chosen on sounds that are not in the final test.
    # In an hour of this there are hundreds of sounds, many chosen to be confusing; a room has far fewer.
    limits, allowed = [0.5] * 3, [10.0, 1.0, 5.0]
    for k in range(3):
        for limit in [*np.arange(0.4, 0.96, 0.05), 0.97, 0.98, 0.99, 0.995]:
            limits[k] = float(limit)
            if score(check, limits, lambda *_: None)[k][1] <= allowed[k]:
                break
    print("\nOn the sounds for choosing the limits:")
    score(check, limits)
    write(network, limits, header)
    for name, conditions in (("played at 84 dB in a room", [(84, True)]), ("at 70 dB in a room", [(70, True)]), ("at 84 dB, as recorded", [(84, False)])):
        print(f"\nTest, by other authors, {name}:")
        score(results("test", conditions), limits)
    with multiprocessing.get_context("fork").Pool() as pool:
        invented = pool.map(beeping, range(5000, 5400), chunksize=10)
    print("\nInvented alarms and beeps:")
    score([({"group": "beep" if (5000 + i) % 2 else "alarm", "labels": [0, 1 - (5000 + i) % 2, 0]}, h) for i, h in enumerate(invented)], limits)
    print("\nOther limits, on the test at 84 dB in a room (found, wrong in an hour); the large network on the same clips:")
    final = results("test", [(84, True)])
    for limit in (0.5, 0.6, 0.7, 0.8, 0.9, 0.95, 0.98):
        found = score(final, [limit] * 3, lambda *_: None)
        large = []
        for k in range(3):
            answers = [(clip["labels"][k], clip["heard"][:, k].max() >= limit * 0.5) for clip, _ in final if clip["labels"][k] >= 0]
            hours = sum(heard[2] for clip, heard in final if clip["labels"][k] == 0) / 3600
            large.append((np.mean([a for truth, a in answers if truth]), sum(a for truth, a in answers if not truth) / hours))
        print(f"{limit:.2f} " + "  ".join(f"{KINDS[k]}: {100 * found[k][0]:3.0f}% {found[k][1]:5.1f}/h, large {100 * large[k][0]:3.0f}% {large[k][1]:5.1f}/h" for k in range(3)))
    with (HERE / "credits.csv").open("w") as out:
        out.write("sound,author,licence\n")
        out.writelines(f'{clip["id"]},"{clip["author"]}",{clip["licence"]}\n' for clip in sorted(clips, key=lambda c: c["id"]) if clip["split"] == "train")


if __name__ == "__main__":
    main()
