#!/usr/bin/env python3
"""Chooses freely licensed sounds, downloads them and keeps them at 16 kHz, with their authors."""
import csv
import io
import json
import random
import re
import sys
import tarfile
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from math import gcd
from pathlib import Path

import numpy as np
import soundfile
from scipy.signal import resample_poly

RATE = 16000
SECONDS = 12
HUB = "https://huggingface.co/datasets"
FSD = f"{HUB}/Fhrozen/FSD50k/resolve/main"
FLEURS = f"{HUB}/google/fleurs/resolve/main/data"

# Listened to by their authors as alarms for fire or smoke; none is in the ordinary "Alarm" group.
SMOKE = {"393524", "82797", "336896", "121908", "369847", "372087", "345497", "388709", "382614", "165542", "55031",
         "210513", "182401", "22457", "53448"}
FIRE = re.compile(r"smoke[ -_]?(alarm|detector)|fire[ -_]?alarm|carbon monoxide")
TALK = {"Speech", "Conversation", "Male_speech_and_man_speaking", "Female_speech_and_woman_speaking", "Child_speech_and_kid_speaking",
        "Speech_synthesizer", "Shout", "Yell"}
# People, but not clearly talking: neither yes nor no for the voice.
PEOPLE = {"Human_voice", "Human_group_actions", "Singing", "Laughter", "Chatter", "Crowd", "Cheering", "Whispering", "Screaming",
          "Crying_and_sobbing", "Respiratory_sounds", "Giggle", "Chuckle_and_chortle"}
LIKE_GLASS = {"Chink_and_clink", "Dishes_and_pots_and_pans", "Cutlery_and_silverware", "Coin_(dropping)", "Keys_jangling", "Glass",
              "Crack", "Crushing", "Slam", "Knock", "Typing", "Computer_keyboard", "Drawer_open_or_close", "Cupboard_open_or_close"}
LIKE_ALARM = {"Alarm", "Siren", "Ringtone", "Telephone", "Doorbell", "Bell", "Bicycle_bell", "Bird", "Microwave_oven", "Chirp_and_tweet",
              "Mechanisms", "Whistling"}
MOST = {"like_glass": 1700, "like_alarm": 1500, "voice": 1300, "other": 2600}


def get(url, tries=8):
    for attempt in range(tries):
        try:
            with urllib.request.urlopen(url, timeout=90) as answer:
                return answer.read()
        except Exception:
            if attempt == tries - 1:
                raise
            time.sleep(min(90, 4 * 2 ** attempt) * (0.7 + random.random() / 2))


def at_16k(data, seconds=SECONDS):
    sound, rate = soundfile.read(io.BytesIO(data), dtype="float32", always_2d=True)
    sound = sound[:int(rate * seconds * 1.2)].mean(axis=1)
    if rate != RATE:
        factor = gcd(rate, RATE)
        sound = resample_poly(sound, RATE // factor, rate // factor)
    sound = sound[:RATE * seconds]
    peak = np.abs(sound).max() if len(sound) else 0
    return None if peak < 1e-4 or len(sound) < RATE // 10 else (sound / peak * 30000).astype(np.int16)


def choose():
    info, rows = {}, []
    for part in ("dev", "eval"):
        info |= json.loads(get(f"{FSD}/metadata/{part}_clips_info_FSD50K.json"))
        rows += [dict(row, part=part) for row in csv.DictReader(io.StringIO(get(f"{FSD}/labels/{part}.csv").decode()))]
    groups = {}
    for row in rows:
        name, labels = row["fname"], set(row["labels"].split(","))
        about, licence = info[name], info[name]["license"]
        free = "zero" in licence or "publicdomain" in licence or "/licenses/by/" in licence
        if not free:
            continue
        split = "test" if row["part"] == "eval" else "check" if row["split"] == "val" else "train"
        words = " ".join([about["title"], about["description"], *about["tags"]]).lower()
        voice = 1 if labels & TALK else -1 if labels & PEOPLE else 0
        glass = 1 if {"Glass", "Shatter"} <= labels else -1 if "Shatter" in labels else 0
        smoke = 1 if name in SMOKE else -1 if FIRE.search(words) else 0
        if smoke == 1:
            group = "smoke"
        elif glass == 1:
            group = "glass"
        elif -1 in (glass, smoke):
            continue
        elif voice == 1:
            group = "voice"
        elif labels & LIKE_GLASS:
            group = "like_glass"
        elif labels & LIKE_ALARM:
            group = "like_alarm"
        else:
            group = "other"
        groups.setdefault((group, split), []).append(
            {"id": name, "group": group, "split": split, "labels": [voice, smoke, glass], "licence": licence, "author": about["uploader"]})
    chosen = []
    random.seed(53)
    share = {"train": 0.7, "check": 0.1, "test": 0.2}
    for (group, split), clips in sorted(groups.items()):
        clips.sort(key=lambda clip: clip["id"])
        random.shuffle(clips)
        chosen += clips[:int(MOST[group] * share[split])] if group in MOST else clips
    return chosen


def fetch(clip):
    part = "eval" if clip["split"] == "test" else "dev"
    try:
        return clip, at_16k(get(f"{FSD}/clips/{part}/{clip['id']}.wav"))
    except Exception as problem:
        print("skipped", clip["id"], problem, file=sys.stderr)
        return clip, None


def fleurs(language, part, count, split):
    """Read sentences, from the beginning of the archive only."""
    found = []
    with urllib.request.urlopen(f"{FLEURS}/{language}/audio/{part}.tar.gz", timeout=120) as stream:
        with tarfile.open(fileobj=stream, mode="r|gz") as archive:
            for member in archive:
                if member.isfile() and member.name.endswith(".wav"):
                    sound = at_16k(archive.extractfile(member).read())
                    if sound is not None:
                        found.append(({"id": f"fleurs/{language}/{Path(member.name).stem}", "group": "read", "split": split, "labels": [1, 0, 0],
                                       "licence": "http://creativecommons.org/licenses/by/4.0/", "author": "FLEURS, Google"}, sound))
                    if len(found) == count:
                        break
    return found


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    chosen = choose()
    print(len(chosen), "clips chosen", flush=True)
    with ThreadPoolExecutor(12) as pool:
        ready = [pair for pair in pool.map(fetch, chosen) if pair[1] is not None]
        parts = [("ro_ro", "dev", 350, "train"), ("en_us", "dev", 250, "train"), ("ro_ro", "train", 60, "check"), ("ro_ro", "test", 150, "test")]
        for more in pool.map(lambda one: fleurs(*one), parts):
            ready += more
    start = 0
    for clip, sound in ready:
        clip["start"], clip["length"] = start, len(sound)
        start += len(sound)
    np.save(folder / "sounds.npy", np.concatenate([sound for _, sound in ready]))
    (folder / "clips.json").write_text(json.dumps([clip for clip, _ in ready]))
    counts = {}
    for clip, sound in ready:
        key = f"{clip['group']}/{clip['split']}"
        counts[key] = (counts.get(key, (0, 0))[0] + 1, counts.get(key, (0, 0))[1] + len(sound) / RATE / 60)
    for key, (count, minutes) in sorted(counts.items()):
        print(f"{key:20} {count:5} clips {minutes:7.1f} min")
    if len(ready) < 0.9 * len(chosen):
        sys.exit("Too many clips are missing")


if __name__ == "__main__":
    main()
