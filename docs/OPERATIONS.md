# CloudInBuzunar operations guide

Detailed installation, administration and recovery notes for the project.
For the overview and screenshots, return to the [main README](../README.md).

[![Tests](https://github.com/clementinny/cloud-in-buzunar/actions/workflows/tests.yml/badge.svg)](https://github.com/clementinny/cloud-in-buzunar/actions/workflows/tests.yml)

A self-hosted personal cloud platform running on Android through Termux.
It combines secure file storage, encrypted private messaging, media
management, background downloads, local AI and administrative tools in one
responsive web dashboard.

> Personal engineering project built to explore Linux administration,
> backend development, authentication, storage, networking and local AI
> on resource-constrained hardware.

## Highlights

- Runs on an Android phone as a small home server
- Multi-user authentication with administrator and user roles
- Isolated file vault for every user
- Expiring public file links with optional download limits
- Full administrative management of all user vaults
- Personal media library with resumable large-file uploads
- HTTP, HTTPS, magnet and `.torrent` download management
- Private local AI using `llama.cpp` and Qwen2.5 models
- Persistent, per-user AI conversation history
- Encrypted private messaging between active users
- Opt-in camera and microphone streaming through WebRTC
- Automatic rotating backups
- Administrator-only system status dashboard
- Live CPU, RAM, storage, network, GPU and process monitor
- Optional root-aware CPU/GPU view with Android-wide process usage
- Thermal guardian with automatic heavy-service suspension and recovery
- Seven-day CPU, GPU and temperature history
- Root-aware battery health and supported charge-limit controls
- Safe dashboard controls for AI, aria2 and Transmission
- Termux:Boot autostart, watchdog and daily backup supervision
- Caddy HTTPS reverse proxy for LAN, VPN or a public domain
- Portable, checksum-verified migration archives for another phone
- Automated Python, JavaScript and shell checks on every GitHub change
- Responsive interface built without a frontend framework

## Features

### Authentication and access control

- SQLite user database
- Password hashing with Werkzeug
- Session-based authentication
- Administrator and regular-user roles
- User activation and deactivation
- Public account requests with administrator approval or rejection
- Password and role management commands
- Login throttling and login-attempt auditing
- Generic authentication errors to avoid exposing account information

### Per-user File Vault

- Separate storage directory for every user
- Nested folders and breadcrumb navigation
- Upload, download, rename and delete operations
- Recursive folder deletion with confirmation
- Safe path resolution to prevent directory traversal
- Administrator access to manage every user vault
- Temporary links that can expire, be download-limited and revoked

Public share tokens are generated from 256 bits of randomness and only their
SHA-256 hashes are stored in SQLite. Share them only through HTTPS or an
already trusted private VPN; anyone who has an active link can download its
file until the link expires, reaches its limit or is revoked.

### Private messaging

- Direct conversations between active server accounts
- Message history and unread counters stored in SQLite
- Automatic updates without reloading the page
- Authenticated encryption at rest using a private server key
- Message text is rendered safely as text, never as HTML

The server decrypts messages for authenticated participants, so this protects
the SQLite contents at rest but is not end-to-end encryption. The encryption
key is stored outside Git and included in local backup archives so restored
messages remain readable. Backups must therefore be protected like the live
server data.

### Media Library

- Personal media storage for every user
- Image, audio and video categorization
- Resumable chunked uploads for large files
- Upload continuation after interrupted connections
- Administrative management of all media libraries
- Media data excluded from automatic backups to avoid duplication of
  very large files

### Download Manager

Two local download engines are integrated:

- `aria2` for HTTP, HTTPS and magnet downloads
- Transmission for BitTorrent and private-tracker compatibility

Available operations include:

- Add links, magnets and `.torrent` files
- Choose the owner and destination
- Monitor progress and transfer speed
- Pause and resume downloads
- Start or stop seeding separately for every completed torrent
- Stop Transmission completely without the watchdog restarting it
- Remove download jobs
- Keep completed torrents available for seeding

### Local AI

- Runs entirely on the device through `llama.cpp`
- Qwen2.5 1.5B rapid mode
- Qwen2.5 3B quality mode
- Runtime model switching from the dashboard
- Automatic startup when a chat message arrives
- Automatic model unload after 15 idle minutes to release RAM
- Persistent SQLite conversation history
- Separate conversation history for every user
- No external AI API required
- Models and conversations remain on the local server

### Backup and recovery

- Manual or scheduled local backups
- Configurable backup retention
- SQLite database, user vaults and message-encryption key included
- Administrator-only backup list in the system-status dashboard
- SHA-256, archive-path and SQLite integrity checks before restoration
- Automatic safety backup before current data is replaced
- Rollback to the previous state if restoration fails
- Exact backup-name confirmation before a dashboard restoration
- Controlled Gunicorn reload after a successful dashboard restoration
- Large media storage excluded by design
- Runtime data is stored outside the Git repository

Backups can also be inspected and restored from Termux:

```bash
server/target/release/cloud-server backup list
server/target/release/cloud-server backup verify BACKUP_NAME.tar.gz
server/target/release/cloud-server backup restore BACKUP_NAME.tar.gz
```

The restore command asks for an exact confirmation and creates a new safety
backup first. The `--yes` option is intended only for an already controlled,
non-interactive recovery procedure.

### Live monitor

- Direct WebRTC video and audio between the phone and an administrator
- Native Android companion app in `android-monitor/`
- Foreground service remains armed when the screen is off
- Camera and microphone stay off until an administrator starts capture
- An administrator can start and stop capture from the PC dashboard
- Pairing uses a single-use code instead of storing an administrator password
- Device tokens are encrypted with Android Keystore
- Arming requires a local button press and Android permissions
- Persistent Android notification shows the armed/live state
- Administrators can stop the source remotely
- Rolling audio or 480p video recordings with 24/48-hour retention
- Human voices are marked with their time and transcribed locally; each one is a link into the recording
- Signaling data is kept locally in SQLite
- No external streaming service or cloud relay is required on the LAN

The browser source remains available as a foreground-only fallback. Android
does not allow a camera/microphone foreground service to be cold-started from
the background, so the companion app must be opened and armed again after a
phone restart or Force stop.

## Architecture

```mermaid
flowchart TD
    Browser[Responsive web dashboard]
    Flask[Flask application]
    Auth[Sessions and role-based access]
    SQLite[(SQLite database)]
    Vault[Per-user file vaults]
    Media[Media storage]
    Aria2[aria2 RPC]
    Transmission[Transmission RPC]
    Llama[llama.cpp server]
    Monitor[WebRTC live monitor]
    Messages[Encrypted private messages]
    Backup[Rotating backups]

    Browser --> Flask
    Flask --> Auth
    Auth --> SQLite
    Flask --> Vault
    Flask --> Media
    Flask --> Aria2
    Flask --> Transmission
    Flask --> Llama
    Flask --> Monitor
    Flask --> Messages
    Messages --> SQLite
    Backup --> SQLite
    Backup --> Vault
```

## Technology stack

- Python
- Flask
- Gunicorn
- SQLite
- Vanilla JavaScript
- HTML and CSS
- aria2 JSON-RPC
- Transmission RPC
- llama.cpp
- Qwen2.5 GGUF models
- Android and Termux
- Git

## Project structure

```text
app/
├── main.py             Main Flask application and File Vault API
├── database.py         SQLite schema and data-access functions
├── manage_users.py     User administration CLI
├── backup.py           Rotating backup utility
├── backup_admin.py     Administrator backup and restore API
├── media.py            Media library backend
├── downloads.py        aria2 and Transmission integration
├── ai.py               Local AI API and conversation history
├── ai_runtime.py       AI model process manager
├── messaging.py        Private user messaging API
├── message_crypto.py   Message encryption and key management
├── monitor.py          Local WebRTC signaling API
├── system_status.py    Read-only service health checks
├── resource_monitor.py CPU, memory, network and process metrics
├── static/             JavaScript and CSS
└── templates/          HTML templates
scripts/
├── cloud-services.sh              Service manager and watchdog
├── install-termux-autostart.sh    Termux:Boot installer
├── install-cloud-in-buzunar.sh    Complete Termux installer
├── cloud-migrate.py               Portable export, verify and import
├── configure-https.sh             Safe Caddy configuration generator
└── cloud-https.sh                 HTTPS proxy process manager
```

The native companion lives separately:

```text
android-monitor/
└── app/                 Android camera/microphone foreground service
```

### Build the Android companion

The GitHub Actions workflow **Build Android monitor APK** builds a debug APK
whenever `android-monitor/` changes. The newest development build is published
as a rolling GitHub Release and can be downloaded without signing in:

[Download CloudInBuzunar Monitor for Android](https://github.com/clementinny/cloud-in-buzunar/releases/latest)

The rolling build named *CloudInBuzunar Monitor Android* is made by GitHub Actions and
signed with another key, so Android does not install one over the other. Choose one and
stay with it.

After installation:

1. Open `/monitor` on the PC while logged in as administrator.
2. Generate a pairing code.
3. Open the Android app and enter the code.
4. Grant camera, microphone and notification permissions, then tap **Arm**.
5. The phone screen may now be turned off; start and stop capture from the PC.

## Quick start

A 64-bit ARM Android phone with [Termux](https://f-droid.org/packages/com.termux/), about
4 GB of free space and a Wi-Fi connection. Root is not needed; without it, AdGuard Home,
the phone screen in the browser, the charging limit and some sensors do not work.

```bash
pkg install git
git clone https://github.com/clementinny/cloud-in-buzunar.git
cd cloud-in-buzunar
scripts/install-cloud-in-buzunar.sh --admin YOUR_USERNAME
```

The installer:

1. installs the Termux packages (`--skip-packages` leaves this out);
2. compiles the Rust server on the phone, in 10 to 25 minutes the first time;
3. creates `~/cloud-in-buzunar-data`, the database and the secrets;
4. creates the administrator, asking for a password that is not shown;
5. configures HTTPS for the addresses of the phone (`--host` chooses them);
6. starts the server and makes it start after a reboot, through Termux:Boot;
7. copies the root certificate to the Download folder, if Termux may write there
   (`termux-setup-storage`).

It can be run again after an error: nothing that exists is replaced. `--dry-run` only
shows the steps. `--with-ai` adds llama.cpp; the models are downloaded separately.

Then open `https://PHONE_ADDRESS:8443` from another device. The certificate is made by the
phone itself, so install the root certificate once on each device that you trust.

Accounts can also be managed from the terminal of the phone:

```bash
server/target/release/cloud-server user list
server/target/release/cloud-server user create NAME --role user
server/target/release/cloud-server user set-password NAME
```

The last active administrator cannot be removed this way.

### The Python version

`app/` still holds the original Flask application. It is not installed and does not run:
it is the reference that the differential tests compare the Rust server with. To run them,
see [Testing and quality](../README.md#testing-and-quality).

## Optional local services

The following integrations are optional and run only on localhost:

| Service | Default address | Purpose |
|---|---|---|
| aria2 RPC | `127.0.0.1:6800` | HTTP, HTTPS and magnet downloads |
| Transmission RPC | `127.0.0.1:9091` | BitTorrent downloads and seeding |
| llama.cpp server | `127.0.0.1:8081` | Local Qwen inference |

Model files, RPC secrets, databases, uploaded files and logs are intentionally
not included in the repository.

### Voices in the recordings

Voice detection and transcription run on the phone with
[whisper.cpp](https://github.com/ggml-org/whisper.cpp), the Silero voice
detector and the quantized Whisper `small` model (about 190 MB):

```bash
pkg install ffmpeg clang curl git
bash scripts/install-speech.sh
```

The script pins the versions, verifies the downloads and builds the two
programs in about two minutes. The server picks them up without a restart.

- After each recording is saved, the detector finds the human voices; clicks,
  bangs and tones under a second in total are ignored. A voice shorter than half
  a second, such as a single "yes", can be missed.
- The text is written afterwards, at low priority, newest recording first, for
  at most four minutes of speech per recording. It uses only the small CPU cores,
  which on the A70 stay near 65 °C instead of 85 °C, and waits while the
  processor is at 72 °C or more, the battery at 37 °C or more, or the chat model
  is running. A recording full of talk can take 20 minutes or more.
- Text needs a clear voice near the phone. Speech from across the room or under a
  television is still detected, but usually cannot be written down. The loudest
  lines are tried first; if none of the first six can be understood, the rest of
  that recording is skipped.
- The text can contain mistakes. Parts the model is unsure about are shown as
  "could not be understood" instead of a guess.
- A new voice sends one coded alert (`⟁ GRID PULSE // 14:32`), at most one an
  hour, after the 10-minute segment is saved. The time is when the voice began,
  `ECHO` counts the lines and `Δ` is their total length.
- The text is stored next to the recording, only administrators can read it, and
  it is deleted together with the recording.

A television or a radio is also a human voice. Recording or transcribing other
people without their knowledge may be illegal; use it in your own home and tell
the people who live there.

Without whisper.cpp the server falls back to marking louder sounds with FFmpeg.
Recordings still work when FFmpeg is absent.

## HTTPS reverse proxy

Caddy terminates HTTPS and forwards normal HTTP and WebSocket traffic to
Gunicorn on `127.0.0.1:8080`. It is available directly from the Termux package
repository:

```bash
pkg install caddy
chmod +x scripts/configure-https.sh scripts/cloud-https.sh
scripts/configure-https.sh \
  --host PHONE_VPN_NAME_OR_IP \
  --mode internal \
  --start
```

The default address is `https://PHONE_VPN_NAME_OR_IP:8443`, avoiding a root
process merely to bind port 443. In `internal` mode, install Caddy's generated
root certificate once on each trusted client; its exact path is printed by the
configurator. The HTTPS service is then supervised by the existing watchdog
and starts with Termux:Boot.

For a public domain, use `--mode automatic`. DNS must point to the home public
address and the router must forward external TCP 443 to the chosen local HTTPS
port. Do not expose Gunicorn's port 8080 to the internet. A supplied PEM
certificate and key can instead be selected with `--mode certificate --cert
FILE --key FILE`.

### A name instead of an address

With AdGuard Home on the phone, the server can have a name that works both at home and
through Tailscale. AdGuard answers with the home address to devices in the house, and with
the Tailscale address to those that come through it:

```bash
scripts/cloud-adguardhome.sh name cloud.home PHONE_LAN_IP PHONE_TAILSCALE_IP
scripts/configure-https.sh --host PHONE_LAN_IP --additional-host PHONE_TAILSCALE_IP \
  --additional-host cloud.home --rust-only --short-port --start
```

`--short-port` asks root to send port 443 to Caddy, so `https://cloud.home` works without
`:8443`; the address with the port keeps working. A device must ask this AdGuard: at home it
does if the router gives only the phone as DNS server. Through Tailscale, add the phone's
Tailscale address under DNS, Nameservers, Custom, restricted to the domain `home`.

Inspect or stop the proxy with:

```bash
scripts/cloud-https.sh status
scripts/cloud-https.sh stop
```

## Move the server to another phone

The whole server fits in one encrypted file, the *move kit*. It holds the
database, vaults, encryption keys, HTTPS certificate authority, Vaultwarden,
AdGuard Home, service settings, SSH host keys, the project, the compiled Rust
server and the CloudInBuzunar app. Recordings, AI models and downloads stay out
because of their size.

Choose the passphrase once, in a terminal on the server. Only a key derived
from it is stored; without the passphrase nobody can open a kit:

```bash
scripts/cloud-services.sh kit-setup
```

From then on the watchdog makes a new kit every day in
`~/cloud-in-buzunar-data/backups/kit`, reads it back completely and keeps the
last two. A failed kit raises an alert. Copy the kits off the phone: a kit that
exists only on a broken phone helps nobody.

On the new phone (64-bit Android):

1. Install Termux, Termux:API and Termux:Boot from the same source, and
   Tailscale. Open each one once.
2. Copy the newest `cloud-kit-*.run` to the phone's Download folder.
3. In Termux, run `termux-setup-storage`, allow access, then:

   ```bash
   bash ~/storage/downloads/cloud-kit-TIMESTAMP.run
   ```

4. Type the passphrase. The script installs the Termux packages, restores
   everything, adds the new phone's addresses to the certificate, starts the
   server and lists what is left to do by hand (battery settings, Tailscale and
   router addresses, pairing the app).

It refuses to run where CloudInBuzunar already exists, and it can be run again
if it is interrupted. AdGuard Home and the charging limit need root. Add
`--rehearsal` with a different `HOME` to rebuild a copy without installing
packages or starting anything.

Useful checks, from the project folder:

```bash
server/target/release/cloud-server kit create
server/target/release/cloud-server kit verify /path/to/cloud-kit-TIMESTAMP.run
```

Format: AES-256-CTR with HMAC-SHA256 over 1 MiB blocks, keys derived with scrypt
(N=2^17). Reordered, shortened or modified blocks are rejected before use.

### Data-only migration

The older format moves only the application data between two installations that
already work. Create a compact migration containing the database, user vaults, encryption
keys and service configuration:

```bash
server/target/release/cloud-server migrate export
```

Models, media and monitor recordings are intentionally excluded by default.
Include any of them explicitly when enough transfer space is available:

```bash
server/target/release/cloud-server migrate export \
  --include-models \
  --include-media \
  --include-recordings
```

Copy the resulting `.tar.gz` file to the new phone, clone this repository and
run the complete installer with `--import`:

```bash
scripts/install-cloud-in-buzunar.sh \
  --without-ai \
  --import /absolute/path/to/cloud-in-buzunar-migration-TIMESTAMP.tar.gz
```

The same operation is available without a terminal from the administrator
**Service status** page. Upload the `.tar.gz`, optionally paste its `.sha256`
line, wait for verification and confirm the exact archive name. The dashboard
then restores the data and restarts the web service and watchdog automatically.

Every archived file is checked against the SHA-256 manifest before extraction.
The importer rejects traversal paths, links, duplicate entries and unexpected
files, asks for exact confirmation and creates safety backups before replacing
the current state.

## Automated checks

`.github/workflows/tests.yml` runs on every push and pull request. Python tests
and compilation run in parallel with JavaScript syntax validation; shell
scripts are checked with `bash -n`. The Android APK keeps its separate build
workflow so normal backend changes do not rebuild the companion unnecessarily.

## Automatic startup and recovery

Install the
[Termux:Boot](https://github.com/termux/termux-boot) add-on from the same
source as the main Termux application and open it once. Then run:

```bash
cd "$HOME/projects/cloud-in-buzunar"
chmod +x scripts/*.sh
scripts/install-termux-autostart.sh --without-ai
```

The generated boot script acquires a Termux wake lock and starts SSH,
Gunicorn, aria2 and Transmission. A lightweight watchdog checks them every
60 seconds, restarts an unavailable configured service after three failed
checks, and creates a daily backup while retaining the newest three copies.

The same watchdog records CPU, GPU, battery and thermal measurements once
per minute. The thermal guardian is enabled by default: at 40 °C battery
temperature it suspends configured heavy services, at 43 °C it can also stop
aria2, and it waits for 37.5 °C before recovery. Android thermal severity and
SoC/GPU/skin sensors can trigger protection earlier when available. The web
server and SSH are never stopped by this guardian.

On rooted devices, the status dashboard also reports battery voltage,
current, estimated health, cycle count and kernel thermal sensors. A charge
limit can be selected only when the kernel exposes a recognized control; no
limit is applied automatically. Supported choices are deliberately restricted
to 80%, 85% and 100%, and the selected value is re-applied by the watchdog
after a reboot.

AI is intentionally disabled at boot to reduce heat and battery use. Enable
it later with:

```bash
scripts/install-termux-autostart.sh --with-ai
```

With the recommended `--without-ai` mode, the selected model starts
automatically when a user sends a chat message and unloads after 15 minutes
without activity. Change `AI_IDLE_TIMEOUT_MINUTES` in
`~/cloud-in-buzunar-data/autostart.conf`; use `0` to disable automatic unload.
The `--with-ai` mode keeps the model continuously supervised instead.

Inspect the current state and logs with:

```bash
scripts/cloud-services.sh status
tail -n 50 "$HOME/cloud-in-buzunar-data/logs/cloud-services.log"
tail -n 50 "$HOME/cloud-in-buzunar-data/logs/cloud-watchdog.log"
tail -n 50 "$HOME/cloud-in-buzunar-data/logs/thermal-guardian.log"
```

If the dashboard reports that the watchdog is offline after an update, start
it explicitly and save one immediate CPU/temperature sample with:

```bash
scripts/cloud-services.sh watchdog-restart
scripts/cloud-services.sh watchdog-sample
scripts/cloud-services.sh status
```

## Push notifications without the private network

New alerts can reach the Android app through Firebase Cloud Messaging while Tailscale is off.
The feature stays disabled until two files from your own Firebase project exist on the phone:

```text
~/cloud-in-buzunar-data/push/google-services.json    Android app ro.cloudinbuzunar.monitor
~/cloud-in-buzunar-data/push/service-account.json    Service accounts > Generate new private key
```

Keep the folder at mode `700` and the files at `600`, then restart the Rust server. The service
account key is a secret: it never belongs in Git or in the APK. The app receives the public
Firebase identifiers and its own decryption key from the server, over the private network, the
first time it checks the server after pairing.

- Every message is sealed with AES-256-GCM. Google can see that a message was sent, not its text.
- Only new problems are sent: no reminders, no "resolved" messages, no page watcher changes.
- On the home Wi-Fi the app shows nothing. It recognises the network by its IPv6 prefix, so this
  needs working IPv6 at home; without it, alerts are shown there too.
- `push/state.json` holds the key that the phones' keys are derived from, the registered phones
  and the last alert sent.

## Pictures when the phone is touched

While the monitor is armed, the app reports when the screen is turned on or the phone is moved.
The alert is sent first and a picture follows. During a video recording the picture is one frame
of that recording, from the camera that is filming; otherwise the front camera takes it. Pictures
are stored in `~/cloud-in-buzunar-data/screen-photos`, visible only to administrators in the
notification centre, for at most 30 days or 200 pictures.

## Automatic photo upload

The Android app can copy new photos into the Media library of the account that
paired the phone. It is off by default. To use it, open the app on a paired
phone, tap **Pornește urcarea pozelor** and allow access to all photos.

- Only photos taken with the camera after that moment are sent. Older photos,
  screenshots, pictures received in messages and videos are not.
- Android starts the upload shortly after a photo appears, and again every 15
  minutes for photos that had to wait. By default it runs only on Wi-Fi.
- At home it works without the VPN: the server tells the app its local address,
  and the app uses it only over HTTPS with the installed certificate.
- An interrupted upload is repeated and never creates a duplicate. A different
  photo with the same name gets a number.
- Nothing is deleted from the phone. Android removes the GPS position from the
  copies, because the app does not ask for the location permission.

Accepted formats are JPEG, PNG, WebP, GIF, AVIF, HEIC and HEIF, up to 200 MB;
RAW files are skipped. Desktop browsers may not display HEIC. The copies are not
part of the daily backups.

## Robot

**Dashboard > Robot** (`/robot`, administrators only) shows and drives the rover at home. It was tested
with a simulated robot; the real one is not built yet.

To connect it: **Robot > Connect the robot > Make a code**, then paste the code into the robot's own page,
at the address on its screen. The code holds the server's address in the home network, a new random key
and Caddy's root certificate, so it needs HTTPS in `internal` mode. The server keeps only a hash of the
key. A new code replaces the old one; **Forget the robot** removes it.

- The robot opens the connection (`/api/robot/link`, a WebSocket through Caddy) and tries again by itself.
  Nothing on the server connects to the robot.
- One page drives at a time; the newest wins. It closes after 10 minutes without a command.
- Pictures are asked for one by one, so the camera is on only while somebody watches. They are not stored.
- A driving command carries the robot's clock. The robot ignores it when it is older than one second, and
  stops 0.3 s after the last one. Whoever drives next to the robot goes first.
- The microphone, driving without the rule for unseen ground, the calibration and clearing a fault work
  only from the robot's own page. The edge sensors and the other safety rules stay on in every case.
- The battery is kept every five minutes, for 30 days.

## Room sensors

**Dashboard > Room** (`/room`, administrators only) shows what a Nordic Thingy:53 measures in the
room: temperature, humidity, pressure, air, light and its battery, now and over up to a year. The
firmware, its packets and how to write it are described in
[`firmware/thingy53`](../firmware/thingy53/README.md).

The readings travel over Bluetooth to the companion app on the server phone, which passes them to
the server. The app listens in a process of its own (`:node`), so nothing that happens to Bluetooth
can stop the camera or the recording. What the server did not confirm is kept, up to about eight
hours of readings, and sent again.

To pair the phone with the sensor:

1. Connect the sensor to a computer over USB and open its serial port: the code appears there.
2. Hold the large button for three seconds, until the blue light blinks.
3. On the phone, open **Settings > Bluetooth**, choose **Cloud node** and type the code.
4. Restart the app's monitor, or the phone. The app finds the paired sensor by itself. It does not
   scan, so it needs no location permission.

Only one phone is paired at a time: a new one takes the place of the old. The app accepts packets
only over a link encrypted with the key agreed at pairing, so a stranger who copies the name and
address of the sensor is refused.

### Room alerts

The sensor also reports what it feels within a second: a jump of the light, a movement, a change of
the magnetic field. The server decides what is an alert:

| Alert | When | At most |
|---|---|---|
| The light was turned on | the level jumps and stays; clouds and sunrise are too slow | once in 10 minutes |
| The room sensor was moved | lifted, turned or carried; music and knocks are too short | once in 10 minutes |
| *Name*: no longer in place | an object with a magnet, after it was learned on the Room page | once in 10 minutes |
| Time to air the room | the air is worse than usual, or over 70% humidity for half an hour | once in 3 hours |
| A loud noise in the quiet room | at least 75 dB where it was below 40 dB before | once in 30 minutes |
| It sounds like a smoke alarm | beeps near 3 kHz in six of the last twelve seconds; also on the home Wi-Fi | once in 10 minutes |
| It sounds like breaking glass | recognised by the network, in a room that was quiet for ten minutes | once in 10 minutes |
| The room sensor is silent | nothing heard for 10 minutes; ends when it is back | once |
| Possible earthquake | both devices feel a lasting vibration | once in 10 minutes |
| The room sensor needs charging | below 20% on battery; ends above 25% or on USB power | once |

They reach the owner's phone like every other alert: only while it is away from the home Wi-Fi.
Each one can be turned off in **Room > Alerts**. Everything stays in the list of events, for about a
year. The sensor keeps its last 32 events until the server has confirmed them, so a short break of
the link loses none; one that arrives more than ten minutes late is listed, without an alert.

**Room > Guard an object** is off until it is taught. It works for anything with a magnet that stays
a few centimetres from the sensor: headphones, a phone, a tablet with a magnetic cover, or a small
magnet stuck on a drawer. Give it a name, press **It is in place now** with the object there and
**It is away now** without it, ten seconds after each change. The two must differ by at least 40 µT, because things
moved on the desk change the field too; 100 µT is better. When the sensor itself is moved, the
guard is paused until the field is again as it was learned.

After five minutes of silence, the server restarts the reception on the phone by itself.

### How loud the room is

The microphone of the sensor gives one number for each eighth of a second, in decibels as a person
hears them, and the sound is erased at once. Only the average, the loudest value of every ten
seconds and the time, level and length of a loud noise leave the sensor. There is no way to listen
through it. The level is approximate: it comes from the data sheets, not from a calibration, and the
case and the desk change it by a few decibels. Below about 35 dB the microphone hears only its own
noise. The list of events keeps what reaches 80 dB; the alert is only for a room that was quiet.

### Sounds it knows

A small neural network in the sensor listens to the last second, twice a second, for a voice, a smoke
alarm and breaking glass. A voice is only listed, at most once for each conversation; the other two are
alerts. The sound never leaves the sensor: it is turned into a coarse picture of its pitches, which is
overwritten after a second.

The network is trained by `thingy53-model.yml` from public sounds under free licences (FSD50K and
FLEURS), never from this room. `firmware/thingy53/model/report.txt` says how often it finds each
sound and how often it is wrong, on sounds by other authors. **It does not replace a smoke detector.**
A film, a game or a dropped spoon can fool it.

### Earthquakes felt at home

The sensor in the room and the server phone, in another room, each watch their own accelerometer for
a vibration that lasts: strong for more than a second out of two. Knocks, steps and a closing door
are too short, and a machine that vibrates for a minute becomes the usual noise. What only one
of them feels goes to the list on the Room page and raises nothing.

When both feel it at the same time, the alert **Possible earthquake** is sent. It and its
confirmation are the only room alerts shown also on the home Wi-Fi (with version 1.0.23 of the app
on the owner's phone). The EMSC catalogue is read every minute as before: an earthquake that began
up to four minutes before it was felt confirms it, with its magnitude and region. After half an hour
without one, the page says that the catalogue does not have it. **This is not an early warning:** by
the time of the alert the shaking is already here.

Both devices record the wave, from five seconds before to forty after, 50 times a second. The room
sensor switches on its better accelerometer (BMI270) for that. The strength is given as a part of
gravity, with the words of the USGS scale; a desk or a shelf shakes more than the ground.

### History

One row is kept for each minute, and after 30 days one for each quarter of an hour. The sensor
warms itself, so the page can calibrate it against a thermometer, separately for USB power and
battery; the humidity is corrected with the temperature. The air value is compared only with the
usual one of the same room. It is not a CO₂ measurement and not a safety alarm.

## Earthquake alerts

The server checks the public [EMSC](https://www.seismicportal.eu/) catalogue
every minute. It asks for the whole region, so no location is sent. An alert is
raised once for each earthquake of magnitude 4.0 or more in Romania, or 5.5 or
more in the surrounding region, if it happened in the last hour. The Status page
lists the last seven days, from magnitude 3.

This is not an early warning. The catalogue publishes an earthquake minutes
after the shaking, and the first magnitude can change. For real warnings, keep
RO-ALERT enabled on the phone.

Like every other alert, it is silent on the home Wi-Fi. Set
`CLOUD_EARTHQUAKES=false` to turn the feature off.

## Live numbers

The Status page and the strip on the dashboard receive their numbers over one
Server-Sent Events connection, `GET /api/system/live`, for administrators only:
sensors every two seconds, the service checks every ten, and a notice the moment
an alert is stored. All open pages share one sampler. It starts with the first
page, stops about ten seconds after the last one closes, and reads the sensors
that need root through a single root shell, without starting a process per
reading. A page left in a background tab disconnects by itself.

If the connection is not available, the Status page asks for the service checks
every ten seconds instead. Processes, power, security and backups are read only
when their tab is opened.

## Media thumbnails

`GET /api/media-thumbnails/<file>` returns a picture of at most 640 pixels for a
photo or a video. ffmpeg makes it on first use, one at a time, on the slow cores.
The results are kept in `~/cloud-in-buzunar-data/cache/thumbnails` (at most 3,000)
and can be deleted at any time; they are left out of the move kit. Deleting a file
also deletes its thumbnail. This needs ffmpeg 6 or newer; without it the page
shows the original photos.

## Asking about the server

On the **Local AI** page, administrators can tick **Ask about my server** and ask in
Romanian or English: what happened today, last night or on a date, whether everything is
well, what was said, whether anyone touched the phone.

The answer comes in two parts:

1. **From the server**, at once and without the model: rules read the day and the subject
   from the question and pick the exact lines. Each links to its moment on the Day page.
   A question without a day (`Când ajunge pachetul?`) looks for its words in everything
   that was said on the recordings.
2. **Qwen, in words**: the local model tells the same lines in a few sentences, shown as
   they are written. It receives nothing but those lines. On the A70 this takes one to two
   minutes, more if the model has to start. It can be stopped or switched off.

The first part is exact. The model can be wrong, the 1.5B one often in Romanian. Private
messages are never used. Neither the questions nor the answers are stored.

## Day timeline

**Dashboard > Day timeline** (`/day`, administrators only) shows one day on a bar:
recordings, human voices, the phone being touched, moved or unplugged, alerts and your
own photos.

- Click anywhere to play the recording from that moment. Recordings follow one another
  by themselves. **6 h** and **1 h** enlarge the bar.
- The list below has the same moments, with what was said and the pictures taken when
  the phone was touched. The hour of a row plays the recording from a few seconds before.
- `/day#2026-12-24T14:05` opens a day at a minute.

Recordings are kept as long as the Monitor page says, alerts for 30 days. Photos that
say only the day they were taken, not the hour, are left out.

## Search

The magnifier on every page, **Ctrl+K** or **/** searches everything the signed-in user
has: files and folders, photos, albums, music, private messages, conversations with the
local AI and, for administrators, what was said on the monitor recordings. A result
opens at the right place: the folder, the photo, the message, the second of the film.

- All words have to be found. Capitals and accents do not matter.
- Photos are also found by date, in English or Romanian: `24 decembrie`, `july 2026`.
- Only names of files are searched, not their contents.
- Nothing is indexed or logged. The query travels in the body of the request, and
  messages are decrypted in memory for the duration of the search. Searching does not
  mark a message as read.

## Photos and albums

**Dashboard > Photos** (`/photos`) shows the photos and films of the Media library by
the day they were taken. The date comes from the photo itself (Exif), then from names
such as `20261224_170249.jpg`, then from the file. Deleting a photo here deletes it
from the library.

An album only points at files of the library; deleting an album keeps its photos. It
remembers the size and date of each file, so a different file that later takes the
same name does not appear in it. Renaming a file from the network drive therefore
takes it out of its albums.

Ways to give photos to someone else:

- **Send** passes the files to another app on the phone, such as WhatsApp. Android
  and iOS browsers only, and the certificate of the server must be trusted.
- **Download .zip**, up to 4 GB.
- **Share link** opens the album without an account, for 1 day up to 1 year. It works
  only where the server can be reached: the home network or Tailscale. The server
  keeps only the SHA-256 of the link, so it is shown once, and each album has one
  link at a time. Without the download permission, visitors get resized copies with
  no metadata; films are always sent as they are. With it they get the originals,
  including the place stored inside them.

The large previews are kept in `~/cloud-in-buzunar-data/cache/previews` (at most 500)
and, like the thumbnails, can be deleted at any time.

## Network drive

Every user can open their files from the file manager of a computer, over WebDAV
at `https://PHONE:8443/dav`. The drive has two folders: `Files`, the vault, and
`Media`, a single level without subfolders.

1. On the dashboard, open **My files > Network drive** and create a key for the
   computer. It is shown once; the server keeps only its SHA-256. The drive never
   accepts the account password, and removing a key disconnects one computer.
2. In File Explorer: **This PC > Map network drive**, paste the address and choose
   **Connect using different credentials**. The certificate authority of Caddy
   must already be trusted on that computer.

On Windows the same can be done from PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\connect-windows-drive.ps1 -Address https://PHONE:8443/dav -User NAME
```

Windows refuses to read files over 50 MB from such a drive. `-AllowLargeFiles`
raises this to 4 GB, the most Windows allows, and asks for administrator rights.
`-Disconnect` removes the drive.

`Files` takes files of at most 500 MB, because it is copied whole into every daily
backup; `Media` is not, and takes up to 50 GB. Deleting from the drive is
permanent. A folder is never replaced by a move or a copy.

## Phone screen in the browser

**Dashboard > Phone screen** (`/mirror`) shows the live screen of the server phone
and passes on taps, swipes, keys and text. It is for administrators only and asks
for the account password every time; wrong passwords count as failed sign-ins.

- It needs root and a browser with WebCodecs (current Chrome, Edge or Safari) on the
  `https` address. The picture is Android's own `screenrecord` as H.264, so nothing
  has to be installed on the phone and a still screen sends almost nothing.
- One session at a time: opening a new one ends the previous one. It closes after 10
  minutes without a touch, and pauses 20 seconds after its tab is hidden.
- A sleeping phone is woken, past the swipe screen (a PIN still has to be entered), and
  put back to sleep at the end. If it falls asleep in between, it is woken again, unless
  you turned it off with **Power**. Meanwhile the "screen was turned on" alert is not
  sent. The camera recording uses another encoder and is not interrupted.
- Android types only plain letters this way, so accents are dropped. Apps that forbid
  screenshots appear black.

The root process (`cloud-server mirror-root`) lives only as long as the picture is
open. The server passes it a fixed set of commands, never text for a shell.

## Vaultwarden password vault

Vaultwarden runs from the official ARM64 image inside an unprivileged Termux
`proot` environment. Its backend listens only on `127.0.0.1`; Caddy publishes
it over a dedicated HTTPS port. Vault data, configuration and rotating backups
remain under `~/cloud-in-buzunar-data`, outside Git.

Install the optional runtime once, then use a stable private address (preferably
the phone's Tailscale IP) as the canonical host:

```bash
pkg install proot-distro
proot-distro install debian

scripts/install-vaultwarden.sh \
  --host PHONE_TAILSCALE_IP \
  --additional-host PHONE_LAN_IP \
  --https-port 9443 \
  --start
```

New registrations are closed by default. Open them only long enough to create
the first account, then close them immediately:

```bash
scripts/cloud-vaultwarden.sh signup-open
# Create the account at https://PHONE_TAILSCALE_IP:9443
scripts/cloud-vaultwarden.sh signup-close
```

Useful maintenance commands:

```bash
scripts/cloud-vaultwarden.sh status
scripts/cloud-vaultwarden.sh backup
scripts/cloud-vaultwarden.sh restart
```

The watchdog starts and checks Vaultwarden automatically. Daily application
backups also create a separate, checksum-protected Vaultwarden archive and keep
the newest seven copies. Keep at least one encrypted copy off the server phone.

## AdGuard Home DNS for the home network

The AdGuard Home integration uses the official stable ARM64 release and checks
its SHA-256 digest before installation. The DNS process itself runs as the
normal Termux user on port `1053`. AdGuard Home requires administrator rights
while its first-run wizard creates the configuration, so the manager uses root
temporarily for that step. Afterwards root is kept only for four narrowly scoped
`iptables`/`ip6tables` rules (UDP and TCP for IPv4 and IPv6) that redirect
incoming DNS traffic on the Android Wi-Fi interface from port `53` to `1053`.

Install and start it on the rooted server phone:

```bash
cd "$HOME/projects/cloud-in-buzunar"
chmod +x scripts/cloud-adguardhome.sh scripts/install-adguardhome.sh
scripts/install-adguardhome.sh --interface wlan0 --start
```

Approve the one Magisk root request. Then open the initial setup page from a
device on the same LAN:

```text
http://PHONE_LAN_IP:3000
```

In the setup wizard use these exact values:

- Admin web interface: `All interfaces`, port `3000`
- DNS server: `All interfaces`, port `1053`
- Create a unique administrator username and a strong password

After the wizard confirms the setup, return to Termux and drop the temporary
root process permanently:

```bash
scripts/cloud-adguardhome.sh finalize
```

This returns the generated files to the Termux user and restarts AdGuard Home
without root privileges. The manager disables only automatic ARP-table client
discovery because the official Linux binary uses a syscall blocked by Android's
application sandbox. DNS filtering, query statistics and clients identified by
IP continue to work; friendly client names can be added manually in AdGuard.
The launcher also exports Termux's CA certificate bundle to the official Linux
binary so HTTPS upstreams, filter downloads and update checks validate TLS
correctly.

Do not select port `53` in the wizard. Port `53` belongs to the root firewall
redirect; keeping AdGuard Home on `1053` avoids running the complete DNS service
with root privileges.

Before changing the router, test one computer manually with the phone's LAN IP
as its DNS server. Verify both name resolution and blocking, then inspect the
AdGuard Home query log. Once that works, open the router's LAN/DHCP DNS settings
and enter the phone's reserved address, for example `192.168.1.137`, as DNS 1.
For the first day DNS 2 may be `1.1.1.1` as an emergency fallback; this improves
availability but can allow some queries to bypass filtering. Remove the public
fallback after autostart and recovery have been proven stable.

If the router advertises an ISP IPv6 DNS server, clients may bypass the IPv4
filter. Configure its IPv6 DNS/RDNSS address to the phone's stable link-local
address; the manager's matching `ip6tables` redirect sends those queries to
AdGuard Home without disabling IPv6 connectivity.

Useful checks and recovery commands:

```bash
scripts/cloud-adguardhome.sh status
scripts/cloud-adguardhome.sh firewall-status
scripts/cloud-adguardhome.sh restart
scripts/cloud-adguardhome.sh stop
tail -n 50 "$HOME/cloud-in-buzunar-data/logs/adguardhome.log"
```

Stopping the service also removes the DNS redirect. The CloudInBuzunar watchdog
checks the service every minute and restarts it after three consecutive failed
checks. AdGuard Home's own configuration, filters, query history and statistics
remain outside Git under `~/cloud-in-buzunar-data/adguardhome`.

The history charts begin to fill after the first successful sample. Use
`watchdog-stop`, `watchdog-start` or `watchdog-restart` for maintenance. The
configured interval is constrained to 15–3600 seconds; an invalid value falls
back to 60 seconds so a bad configuration cannot create a CPU-intensive loop.

The watchdog also evaluates reliability alerts every two minutes. An
administrator can enable or disable alerts for the server, charger, battery,
temperature, storage and managed services from the status dashboard, adjust
their thresholds and cooldown, inspect their history, or create a test alert.
Repeated checks update one active incident instead of creating notification
spam.

The Android companion can monitor this server independently and
notify on consecutive connection failures, recovery and backend alert events.
Install it on a second phone for true server-down detection, pair it with an
administrator-generated code, enter the complete server URL, and exempt it
from aggressive battery optimization. When using Caddy's internal CA, install
that CA on the companion phone as a trusted user certificate.

Settings are stored in `~/cloud-in-buzunar-data/autostart.conf`. Disable
battery optimization for both Termux and Termux:Boot. Android may still
require the Monitor companion to be opened and armed after a reboot; the
autostart scripts never activate the camera or microphone.

## Runtime data

Private runtime data is stored separately:

```text
~/cloud-in-buzunar-data/
```

This includes:

- SQLite database
- Flask secret key
- RPC credentials
- Uploaded files
- Media files
- Downloads
- AI models
- Logs
- Backups

## Security notes

- Passwords are stored as hashes, not plaintext
- Application and RPC secrets are stored outside the repository
- User files are isolated by account
- Administrative endpoints require the administrator role
- File paths are validated before filesystem operations
- Backup contents and checksums are validated before restoration
- The application is intended for a trusted private network

The included Caddy configuration provides supervised HTTPS for trusted LAN or
VPN use. Public internet exposure still requires a public domain, carefully
scoped firewall/router rules and an additional security review.

## Roadmap

- Additional recovery drills and alert delivery tests on physical phones
- Optional password-vault and offline-knowledge services after resource review

## Development status

This project is under active development and is currently used as a personal
homelab and learning platform.
