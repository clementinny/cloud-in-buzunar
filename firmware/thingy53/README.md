# Thingy:53 sensor node

Firmware in C (Zephyr, nRF Connect SDK 3.4.3) that turns a Nordic Thingy:53 into a sensor node for
CloudInBuzunar. It measures, and sends the measurements over Bluetooth to one paired phone.

**Stage 1 (this version):** temperature, humidity, pressure and gas resistance (BME688), light
(BH1749), battery and USB power. Motion, the drawer magnet and sound level come later. The
microphone is not used yet, and sound will never be stored or sent.

## Safety of the link

- A phone must pair with a six-digit code (LE Secure Connections, passkey). The code is new every
  time and appears only in the log on the USB cable.
- A new phone is accepted for two minutes after the button on top was held for three seconds.
- Readings are given only over the encrypted, authenticated link. Its packets are numbered and
  signed, so they can be neither forged nor replayed. Anyone else is disconnected after 15 seconds.
- There is no update over Bluetooth: the firmware changes only through the USB cable.

## The reading

Service `7b0c0001-5e7a-4c5b-9d3e-53a1c1b0e7d1`, characteristic `7b0c0002-…` (read, notify every
10 s). 33 bytes, little-endian:

| Offset | Type | Value |
|---|---|---|
| 0 | u8 | version, 1 |
| 1 | u8 | flags: 1 USB power, 2 air valid, 4 gas valid, 8 light valid, 16 battery valid |
| 2 | u32 | number of the reading since the start |
| 6 | u32 | seconds since the start |
| 10 | i16 | temperature, 0.01 °C, as measured (warmer than the room, more so while charging) |
| 12 | u16 | relative humidity, 0.01 % |
| 14 | u32 | pressure, Pa |
| 18 | u32 | gas resistance, ohm: relative to this room, **not** a CO₂ value |
| 22 | 4 × u16 | light: red, green, blue, infrared, raw |
| 30 | u16 | battery, mV |
| 32 | u8 | battery, % (estimated from the voltage) |

## Building

GitHub Actions builds it (`thingy53-firmware.yml`); no SDK is needed on the computer. The package
`dfu_application.zip` is kept as an artifact of the run, after `scripts/check_package.py` has
confirmed that it holds only the two application images, signed for the factory bootloader and
placed according to the factory memory map.

## Writing it, and going back

The Thingy:53 has no debug chip, so the bootloader from the factory is never replaced.

1. Turn the Thingy off, connect USB, hold **SW2** and move the power switch **SW1** to ON.
2. Write the package with Nordic's nRF Util, over USB: `nrfutil mcu-manager serial image-upload`.
3. **Wait 45 seconds, then restart it.** The bootloader of the first boards copies the radio image
   in the background after it has already answered "done". A restart in the first seconds leaves the
   radio processor without a program: the log then says `Endpoint binding failed`. Writing the
   package once more repairs it. `nrfutil device program` restarts at once, so it is not suitable.

To return to the original firmware, repeat the same steps with the *Precompiled application
firmware* from [Nordic's download page](https://www.nordicsemi.com/Products/Development-hardware/Nordic-Thingy-53/Downloads).
SW2 works even when the application does not.
