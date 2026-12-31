# Changelog

All notable changes to CloudInBuzunar are documented here.

## [Unreleased]

### Added

- A Robot page for the small rover: its camera, driving, gestures, state and battery. The robot connects
  to the server by itself and trusts only this server's certificate. It has not run on real hardware yet

## [1.0.25] - 2026-12-30

### Added

- Room sensors: a Thingy:53 with its own firmware measures the air, the light and its battery, and
  the companion app passes the readings on to the server from a process of its own
- A Room page with the values now, charts from six hours to a year, a table and calibration
- Room alerts: the light turned on, the sensor moved, a guarded object or drawer (known by its magnet), air that
  needs changing, and a sensor that is silent or has a low battery
- How loud the room is, with an alert for a loud noise; the sensor erases the sound at once and sends
  only numbers
- The sensor recognises a voice, a smoke alarm and breaking glass with a small network of its own,
  trained only on public sounds
- Earthquakes felt at home: an alert only when the room sensor and the server phone shake at the
  same time, confirmed a few minutes later by the EMSC catalogue, with the recorded waves

## [1.0.20] - 2026-12-28

### Added

- The server has an icon, in the browser tab and on the home screen of a phone, where it opens
  like an app
- One name for the server, at home and through Tailscale, without a port number
- The server notices within minutes that a wanted recording has stopped, restarts the source on
  the phone and sends an alert

### Fixed

- The Android app no longer waits forever for a camera that stopped responding, and it signs in
  again after the server was away instead of disarming itself

## [1.0.19] - 2026-12-25

### Added

- A new look for the Android app, in the style of the web interface: the state of the server on
  an animated dial, panels that fold, an icon of its own, and messages that stay in view
- The Android app speaks English, and Romanian on a phone set to Romanian

### Fixed

- On Android 15 the top of the app no longer lies under the status bar

### Changed

- The server is compiled for Android on GitHub instead of on the phone
- Transcription uses one core, or two when it falls behind, and has enough time for long
  recordings

## [1.0.17] - 2026-12-24

The server is now written in Rust, and Python no longer runs in production.

### Added

- Rust server and background agent, checked against the original with 659 differential
  scenarios
- One-command installation on a new phone, without Python and without root
- Photos by day, albums, a full-screen viewer and expiring album links
- One search over files, photos, messages, AI chats and what was said on the recordings
- A whole day on one bar, with recordings, voices, alerts and photos
- Questions about the server, answered from exact data and told by the local model
- The phone's screen in the browser, with touch and typing
- Network drive for Windows, with one key for each computer
- Human voice detection and transcription on the phone itself
- Encrypted push notifications without the VPN, pictures of whoever touches the phone,
  earthquake alerts and a honeypot
- Encrypted one-file move kit that rebuilds the server on another phone
- Automatic upload of new camera photos from the Android app
- Account management from the terminal (`cloud-server user`)

### Changed

- The web interface is in English, with live numbers and a new design
- Visitors without an account see only a sign-in page

### Notes

- The Android app is still in Romanian.
- The APK is signed with a different key than 1.0.11: uninstall the old app first, then
  pair it again.

## [1.0.11] - 2026-09-14

First public stable milestone of the complete phone-server stack.

### Added

- Multi-user personal file vault, media library and private messaging
- aria2 and Transmission download controls
- Local AI profiles powered by `llama.cpp`
- Native Android companion with server alerts, motion detection and opt-in
  camera/audio monitoring
- Rolling audio/video recordings with likely-speech markers
- Root-aware CPU, GPU, process, battery and temperature monitoring
- Thermal protection, service watchdog and automatic backups
- HTTPS reverse proxy, portable migration archives and expiring file links
- Optional Vaultwarden service
- Automated Python, JavaScript, shell and Android checks

### Language

- The web interface and Android companion currently use Romanian.
- English localization is planned for a future update.

### Notes

- The Android application is distributed as a sideloaded APK and is not
  published through Google Play.
- Root-only telemetry and charging controls depend on the phone kernel and
  require validation on the target device.
- Administrative services should remain behind HTTPS and a trusted LAN or
  private VPN.

[1.0.20]: https://github.com/clementinny/cloud-in-buzunar/releases/tag/v1.0.20
[1.0.19]: https://github.com/clementinny/cloud-in-buzunar/releases/tag/v1.0.19
[1.0.17]: https://github.com/clementinny/cloud-in-buzunar/releases/tag/v1.0.17
[1.0.11]: https://github.com/clementinny/cloud-in-buzunar/releases/tag/v1.0.11
