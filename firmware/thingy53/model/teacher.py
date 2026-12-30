#!/usr/bin/env python3
"""Asks a large network, YAMNet (Google, Apache 2.0), in which half second of each clip the sound is. The clips are labelled only as a whole."""
import csv
import json
import sys
from pathlib import Path

import numpy as np
import tensorflow as tf
import tensorflow_hub as hub

KINDS = [("Speech", "Child speech, kid speaking", "Conversation", "Narration, monologue"), ("Smoke detector, smoke alarm", "Fire alarm"), ("Shatter", "Glass", "Smash, crash", "Breaking")]


def main():
    folder = Path(sys.argv[1])
    network = hub.load("https://tfhub.dev/google/yamnet/1")
    names = [row["display_name"] for row in csv.DictReader(tf.io.gfile.GFile(network.class_map_path().numpy()))]
    columns = [[names.index(name) for name in kind] for kind in KINDS]
    sounds, clips = np.load(folder / "sounds.npy", mmap_mode="r"), json.loads((folder / "clips.json").read_text())
    out = []
    for n, clip in enumerate(clips):
        sound = np.asarray(sounds[clip["start"]:clip["start"] + clip["length"]], np.float32) / 32768
        scores = network(np.pad(sound, (0, max(0, 15600 - len(sound)))))[0].numpy()
        out.append(np.stack([scores[:, c].max(1) for c in columns], 1).astype(np.float16))
        if n % 1000 == 0:
            print(n, flush=True)
    np.savez(folder / "teacher.npz", scores=np.concatenate(out), counts=np.array([len(o) for o in out]))


if __name__ == "__main__":
    main()
