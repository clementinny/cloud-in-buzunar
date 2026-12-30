#!/usr/bin/env python3
"""Checks an update package before it may be written to the Thingy:53.

The board has no debug chip, so a wrong memory map or a touched bootloader could not be repaired
over USB. The package must hold exactly the two application images, signed the way the factory
bootloader expects, and placed where it looks for them.

    check_package.py dfu_application.zip [partitions.yml]
"""

import json
import re
import struct
import sys
import zipfile

MAGIC = 0x96F3B83D
TLV_PROTECTED, TLV_PLAIN = 0x6908, 0x6907
KEY_HASH, SHA256, RSA2048 = 0x01, 0x10, 0x20

# From pm_static_thingy53_nrf5340_cpuapp.yml, the same in SDK 2.4.0 to 3.4.3.
MAP = {
    "mcuboot": (0x0, 0x10000),
    "mcuboot_primary": (0x10000, 0xE0000),
    "app": (0x10200, 0xDFE00),
    "settings_storage": (0xF0000, 0x10000),
}
NETWORK_FLASH = (0x01000000, 0x40000)
# The radio processor's own bootloader compares this address with the one it was built for.
NETWORK_APP = 0x01008800
FIRMWARE_INFO = struct.pack("<II", 0x281EE6DE, 0x8FCEBB4C)


class Problem(Exception):
    pass


def need(condition, text):
    if not condition:
        raise Problem(text)


def image(data, name):
    need(len(data) > 0x200, f"{name}: too short")
    magic, _, header, protected, size, _ = struct.unpack_from("<IIHHII", data)
    version = "{}.{}.{}+{}".format(*struct.unpack_from("<BBHI", data, 20))
    need(magic == MAGIC, f"{name}: not a bootloader image")
    need(header == 0x200, f"{name}: header of {header:#x} bytes, expected 0x200")

    at, found = header + size, {}
    for expected in (TLV_PROTECTED, TLV_PLAIN) if protected else (TLV_PLAIN,):
        need(at + 4 <= len(data), f"{name}: cut short")
        kind, total = struct.unpack_from("<HH", data, at)
        need(kind == expected, f"{name}: damaged signature area")
        entry, end = at + 4, at + total
        while entry + 4 <= end:
            tag, length = struct.unpack_from("<HH", data, entry)
            found[tag] = length
            entry += 4 + length
        at = end
    need(found.get(SHA256) == 32, f"{name}: no checksum")
    need(found.get(RSA2048) == 256 and KEY_HASH in found, f"{name}: not signed with RSA-2048")
    stack, reset = struct.unpack_from("<II", data, header)
    info = data.find(FIRMWARE_INFO, header)
    address = struct.unpack_from("<I", data, info + 24)[0] if info >= 0 else None
    return {"version": version, "address": address, "size": len(data), "stack": stack, "reset": reset}


def package(path):
    with zipfile.ZipFile(path) as archive:
        names = set(archive.namelist())
        need("manifest.json" in names, "no manifest")
        files = json.loads(archive.read("manifest.json"))["files"]
        listed = {entry["file"] for entry in files}
        need(names == listed | {"manifest.json"}, f"unexpected files: {sorted(names - listed)}")
        need(len(files) == 2, f"{len(files)} images, expected 2")
        by_index = {int(entry["image_index"]): entry for entry in files}
        need(set(by_index) == {0, 1}, "the images must be 0 (application) and 1 (radio)")
        boards = [entry.get("board", "") for entry in files]
        need(all("thingy53" in board for board in boards), f"made for another board: {boards}")
        main, radio = (image(archive.read(by_index[i]["file"]), by_index[i]["file"]) for i in (0, 1))

    start, length = MAP["app"]
    need(start <= main["reset"] < start + length, f"the application starts at {main['reset']:#x}")
    # Each processor has its own flash; this also catches images that were swapped.
    start, length = NETWORK_FLASH
    need(start <= radio["reset"] < start + length, f"the radio image starts at {radio['reset']:#x}")
    need(radio["address"] == NETWORK_APP, f"the radio image was built for {radio['address'] or 0:#x}")
    need(main["size"] <= MAP["mcuboot_primary"][1], "the application does not fit")
    need(radio["size"] <= NETWORK_FLASH[1], "the radio image does not fit")
    return main, radio


def memory_map(path):
    text = open(path, encoding="utf-8").read()
    for name, (address, size) in MAP.items():
        block = re.search(rf"^{name}:\n((?:[ -].*\n?)+)", text, re.M)
        need(block, f"{name} is missing from the memory map")
        got = [int(re.search(rf"^  {field}: (\S+)", block[1], re.M)[1], 0) for field in ("address", "size")]
        need(got == [address, size], f"{name} is at {got[0]:#x}+{got[1]:#x}, expected {address:#x}+{size:#x}")


if __name__ == "__main__":
    try:
        main_image, radio_image = package(sys.argv[1])
        if len(sys.argv) > 2:
            memory_map(sys.argv[2])
    except (Problem, KeyError, IndexError, struct.error, zipfile.BadZipFile) as problem:
        sys.exit(f"NOT SAFE TO WRITE: {problem}")
    print(f"application {main_image['version']}, {main_image['size']} bytes, starts at {main_image['reset']:#x}")
    print(f"radio {radio_image['version']}, {radio_image['size']} bytes, starts at {radio_image['reset']:#x}")
    print("OK: two signed application images, no bootloader" + (", factory memory map" if len(sys.argv) > 2 else ""))
