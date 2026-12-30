# Thingy:53 sensor node

Firmware in C (Zephyr, nRF Connect SDK 3.4.3) that turns a Nordic Thingy:53 into a sensor node for
CloudInBuzunar. It measures, and sends the measurements over Bluetooth to one paired phone.

It measures temperature, humidity, pressure and gas resistance (BME688), light (BH1749), battery and
USB power, movement and lasting vibrations (ADXL362, then BMI270 for the recording) and the magnetic
field (BMM150), and how loud the room is (VM3011). Sound is never stored or sent: each eighth of a
second becomes one number and is erased, and no function gives the samples to the rest of the
program.

## Safety of the link

- A phone must pair with a six-digit code (LE Secure Connections, passkey). The code is new every
  time and appears only in the log on the USB cable.
- A new phone is accepted for two minutes after the button on top was held for three seconds.
- Readings are given only over the encrypted, authenticated link. Its packets are numbered and
  signed, so they can be neither forged nor replayed. Anyone else is disconnected after 15 seconds.
- There is no update over Bluetooth: the firmware changes only through the USB cable.

## The reading

Service `7b0c0001-5e7a-4c5b-9d3e-53a1c1b0e7d1`, characteristic `7b0c0002-…` (read, notify every
10 s). 49 bytes, little-endian:

| Offset | Type | Value |
|---|---|---|
| 0 | u8 | version, 3 |
| 1 | u8 | flags: 1 USB power; valid: 2 air, 4 gas, 8 light, 16 battery, 32 field, 64 position, 128 noise |
| 2 | u32 | number of the reading since the start |
| 6 | u32 | seconds since the start |
| 10 | i16 | temperature, 0.01 °C, as measured (warmer than the room, more so while charging) |
| 12 | u16 | relative humidity, 0.01 % |
| 14 | u32 | pressure, Pa |
| 18 | u32 | gas resistance, ohm: relative to this room, **not** a CO₂ value |
| 22 | 4 × u16 | light: red, green, blue, infrared, raw |
| 30 | u16 | battery, mV |
| 32 | u8 | battery, % (estimated from the voltage) |
| 33 | 3 × i16 | magnetic field, 0.1 µT |
| 39 | 3 × i16 | acceleration, mg: at rest, how the node lies |
| 45 | u16 | noise since the last reading, average, 0.1 dB(A), 10.7 dB too much: the server corrects it |
| 47 | u16 | the loudest eighth of a second, the same |

## Events

Characteristic `7b0c0003-…` (notify) sends what happened at once. 24 bytes, little-endian:

| Offset | Type | Value |
|---|---|---|
| 0 | u8 | version, 1 |
| 1 | u8 | kind: 1 moved, 2 light, 3 magnetic field, 4 a vibration began, 5 it was recorded, 6 a loud noise, 7 a sound was recognised |
| 2 | u16 | random number of this start |
| 4 | u32 | number of the event since the start |
| 8 | u32 | age of the event, tenths of a second |
| 12 | 12 bytes | light: level before and after (u16); field: before and after (3 × i16 each); 4: level (u16, 0.1 mg); 5: strongest horizontal and vertical (u16, 0.1 mg), duration (u16, 0.1 s), number of event 4 (u32), samples (u16); 6: strongest and usual level (u16, 0.1 dB(A)), duration (u16, 0.1 s); 7: which (u8: 1 voice, 2 smoke alarm, 3 breaking glass), how likely (u8, %), loudest level (u16) |

The last 32 events are kept and sent again every 30 s until they are confirmed on
`7b0c0004-…` (write): u16 number of the start, u32 number of the last event the server has.

The wave of a vibration follows on `7b0c0005-…` (notify) in parts: u16 number of the start, u32
number of event 5, u16 part, u16 parts, then up to 7 samples of 3 × i16, 0.1 mg, 50 a second.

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
