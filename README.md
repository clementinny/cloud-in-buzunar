<div align="center">

<img src="docs/icon.svg" width="112" alt="">

# CloudInBuzunar

### A personal cloud that runs 24/7 on an old Android phone, with its backend rewritten in Rust while it stayed online

[![Tests](https://github.com/clementinny/cloud-in-buzunar/actions/workflows/tests.yml/badge.svg)](https://github.com/clementinny/cloud-in-buzunar/actions/workflows/tests.yml)
[![Differential tests](https://github.com/clementinny/cloud-in-buzunar/actions/workflows/differential.yml/badge.svg)](https://github.com/clementinny/cloud-in-buzunar/actions/workflows/differential.yml)
![Backend](https://img.shields.io/badge/backend-Rust%20%C2%B7%20Axum%20%C2%B7%20Tokio-orange)
![Platform](https://img.shields.io/badge/runs%20on-Android%20%C2%B7%20Termux-3ddc84)
![Rust](https://img.shields.io/badge/Rust-30k%2B%20lines-b7410e)
![Differential tests](https://img.shields.io/badge/Rust%20vs%20Python-659%20scenarios%20identical-brightgreen)
![Python in production](https://img.shields.io/badge/Python%20in%20production-0%20processes-blueviolet)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

![CloudInBuzunar: a home server that fits in your pocket](docs/social-preview.jpg)

**[Try the demo](https://clementinny.github.io/cloud-in-buzunar/demo/)** ·
**[Project page](https://clementinny.github.io/cloud-in-buzunar/)** ·
**[Case study: migrating a live server to Rust](docs/CASE_STUDY.md)** ·
**[Architecture](#architecture)** ·
**[Screenshots](#screenshots)**

</div>

> **In one sentence:** I turned a 2019 mid-range phone into a self-hosted cloud for files,
> media, messaging, downloads, local AI and home-network security. Then I rewrote its
> 15,000-line Python backend in Rust, one feature at a time, without taking it offline and
> with every step checked against the original in 659 side-by-side tests.

> **[Try it in your browser](https://clementinny.github.io/cloud-in-buzunar/demo/):** the real interface with invented
> data. No sign-in, and nothing you do there leaves your browser.

---

## At a glance

| | |
|---|---|
| **What it is** | A multi-user personal cloud (a small, self-hosted mix of Google Drive, Plex, a private messenger and ChatGPT) running on a rooted Samsung Galaxy A70 |
| **Why it matters** | Keeps private data at home instead of on third-party clouds, gives an old device a useful second life and costs nothing to run beyond electricity |
| **What I built** | The whole stack: the Rust server, the web interface, a native Android companion app, Linux service management, HTTPS, VPN access, DNS filtering, backups and monitoring |
| **The hard part** | Replacing the backend *while it was in use*: same logins, same encrypted messages, same files, byte-for-byte compatible responses, no downtime |
| **Results** | ~9x less CPU spent on background work, ~3x less memory and 2–5x faster responses, measured on the phone itself |
| **Skills shown** | Rust, async I/O, systems programming, Linux and Android internals, networking, security, testing strategy, CI/CD, technical writing |

## Key numbers

| | |
|---|---|
| **30,000+** lines of Rust | **659** Rust-vs-Python scenarios, all identical |
| **4,025 / 4,025** HTML parsing cases identical to Python | **~9x** less background CPU (9 s → 1 s per minute) |
| **~18 MB** RAM for the whole server, down from ~50 MB | **160+** commits and 9 migration stages, each shipped on its own |
| **3** clients: web, Android companion, command line | **0** forced logouts or data migrations for users |
| **0** Python processes in production after the switch | **1 minute** to compile the server for the phone, on GitHub |

## What it does

- **Files and sharing:** per-user file vaults, uploads with integrity checks, expiring public download links with download limits
- **Media:** photo, audio and video library with thumbnails, streaming, range requests and browser-friendly audio conversion
- **Ask the server:** "what happened today?" in Romanian or English; exact facts in a moment, found by rules, then told by the local model from those facts only
- **Day timeline:** a whole day on one zoomable bar, with recordings, voices, alerts and photos; click any moment to play it
- **Search:** one box, on every page, over files, photos (also by date), encrypted messages, AI chats and what was said on the recordings; no index and no query log
- **Photos:** a timeline by the day each photo was taken, albums, a full-screen viewer with swipe and zoom, `.zip` downloads and expiring album links that show nothing else of the server
- **Network drive:** the vault and the media library in Windows File Explorer, through a WebDAV server written in Rust, with one revocable key per computer
- **Live status:** sensors, services and alerts pushed to the page over one connection; one shared sampler that stops when nobody is watching
- **Phone screen:** the server phone's live screen in the browser, with touch, keys and typing; H.264 decoded by the browser, input written straight to the Linux input device
- **Camera backup:** the companion app can copy new camera photos to the server by itself; it is off until the user turns it on
- **Downloads:** HTTP and BitTorrent management through aria2 and Transmission
- **Private messaging:** messages between users, encrypted at rest (AES-CTR + HMAC)
- **Local AI:** a chat assistant powered by `llama.cpp` and quantized Qwen2.5 models, loaded on demand and unloaded when idle
- **Home monitoring:** a paired Android phone streams live video over WebRTC and keeps rolling recordings; human voices are detected and transcribed on the phone itself (Silero VAD + Whisper), nothing leaves it
- **Web watchers:** alerts when a web page changes, or when a given text appears or disappears
- **Operations:** CPU, GPU, battery, thermal and process monitoring, automatic thermal protection, alerts on the companion app
- **Resilience:** daily checksum-verified backups, one-click restore, and a daily encrypted *move kit*: one file and one command rebuild
  the whole server on another phone, with the same accounts, keys and certificate
- **Networking and security:** HTTPS through Caddy, remote access over a private Tailscale VPN, network-wide ad blocking with AdGuard Home, login rate limiting
- **Room sensors:** a battery-powered Thingy:53 with firmware of its own ([C, Zephyr](firmware/thingy53)) measures temperature, humidity, pressure, air and light, and sends them over authenticated Bluetooth LE; the history is on a page with charts
- **Earthquake alerts:** the public EMSC feed is checked every minute; magnitude 4 and above in Romania raises an alert
- **Intrusion tripwire:** a honeypot built into the Rust server, with decoy pages, canary credentials and fake SSH/Telnet services

## The Rust rewrite

The server runs around the clock on a phone, so every CPU cycle and megabyte turns into heat,
battery wear and throttling. Python was the bottleneck: a new interpreter process every
minute for background jobs, and a 50 MB web server for one household. Rust offered
predictable memory with no garbage collector, a single small binary and compile-time
guarantees for the code that handles passwords, file paths and backups.

**Measured on the Galaxy A70:**

| Metric | Python / Flask | Rust | Change |
|---|---|---|---|
| CPU used by periodic background work | ~9 s per minute | ~1 s per minute | **~9x less** |
| Resident memory of the web server | ~50 MB | ~18 MB, with everything added since | **~3x less** |
| `GET /status` (authenticated) | 23 ms | 4 ms | **~5x faster** |
| `GET /api/ai/status` | 81 ms | 16 ms | **~5x faster** |
| `GET /api/system/status` | ~130 ms | ~70 ms | ~2x faster |

**How it was done without downtime:** the Rust server went in front of the Python one and
took over one feature area at a time, forwarding anything it did not handle yet. Before each
stage shipped, a differential test harness ran both servers on identical copies of the data
and compared every status code, header, body, cookie, database row and file. The full story,
including the bugs this uncovered, is in the **[case study](docs/CASE_STUDY.md)**.

## Engineering highlights

- **Zero-disruption compatibility.** Rust validates Flask's signed session cookies, verifies
  werkzeug `scrypt` password hashes and decrypts the existing AES-CTR + HMAC messages, so no
  user had to log in again or migrate anything.
- **Differential testing as the definition of done.** `tests/compare_rust_web.py` drives both
  implementations side by side across 659 scenarios, including authentication edge cases,
  HTTP range requests, multipart uploads, WebRTC signalling and backup restores.
- **Exact ports where hashes depend on it.** Web-page change detection hashes visible text,
  so I ported Python 3.14's `html.parser` to Rust and generated the HTML5 entity and Unicode
  tables from Python itself. Across 4,025 cases, including real pages up to 1 MB, the output
  is identical.
- **A security bug found along the way.** The migration exposed a real bug in the original
  server: behind the reverse proxy every request looked local, so five wrong passwords locked
  the admin account for everyone. Both servers now use the real client address.
- **Safe outbound requests.** Page watchers validate every redirect hop against the same
  public-address rules as Python's `ipaddress`, and pin connections to the checked IPs to
  block DNS-rebinding tricks.
- **A honeypot with canary credentials.** Paths that only scanners ask for (`/.env`,
  `/wp-login.php`, `/.git/config`) get slow, worthless answers. The fake `.env` holds a random
  account that exists nowhere else, so if it ever appears on the real sign-in form, the phone
  gets a critical alert. Input, time, concurrency, storage and alerts are all bounded, typed
  passwords are never stored, and events use a separate database.
- **Alerts that reach me anywhere, readable by nobody else.** The server is reachable only over
  a private network, yet alerts arrive without it. The Rust server signs its own Google tokens and
  seals each message with AES-256-GCM, so Firebase relays bytes it cannot read. The message also
  carries the home network's IPv6 prefix, so the app stays silent on the home Wi-Fi without asking
  for the location permission.
- **Evidence without interrupting the recording.** When the phone is moved or its screen is turned
  on, the app copies a single frame out of the running video and attaches it to the alert.
- **Recoverability built in.** Backups and migration archives are cross-compatible between
  the two implementations. Restores take a safety backup first and roll back automatically
  on failure, tested against 35 deliberately corrupted archives.
- **Hardware-aware operations.** A single persistent root shell reads sensors and processes
  instead of spawning dozens of commands a minute. That cut root-command CPU from ~5 s to
  0.19 s per minute and fixed false "charger unplugged" alerts caused by the battery-care app.
- **Observability that drives decisions.** A fallback log recorded every request the Rust
  server could not answer yet. That is how I found that the Android app uploads recordings with
  chunked encoding, before switching Python off.
- **Generated, not hand-written.** The final switch needed Rust to answer exactly like Flask
  on all 110 routes, including 401/403/404/405 and malformed input. The route table is
  generated from Flask's own `url_map`, and the same 659 scenarios pass with Python turned off.

## Architecture

```mermaid
flowchart LR
    Client[Browser / Android companion] -->|HTTPS over LAN or Tailscale VPN| Caddy[Caddy reverse proxy]
    Caddy --> Rust[Rust server: Axum + Tokio]
    Rust --> SQLite[(SQLite)]
    Rust --> Storage[(Phone storage)]
    Rust --> Services[aria2 / Transmission / llama.cpp / FFmpeg]
    Agent[Rust agent: sensors, alerts, thermal guard, web watchers, backups] --> SQLite
    Home[Home network devices] -->|DNS| AdGuard[AdGuard Home]
    Watchdog[Watchdog script] --> Rust
    Watchdog --> Services
```

The original Flask implementation stays in the repository as the reference ("oracle") for
the differential tests, but production no longer runs it: zero Python processes.

Source code lives in Git. Databases, secrets, uploads, models, recordings and backups stay
under `~/cloud-in-buzunar-data` and are never committed.

## Screenshots

![CloudInBuzunar main dashboard](docs/screenshots/01-dashboard.png)

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/03-system-status.png" alt="Live server vitals"></td>
    <td width="50%"><img src="docs/screenshots/05-status-history.png" alt="Thermal and battery history"></td>
  </tr>
  <tr>
    <td align="center"><sub>Live resource monitoring</sub></td>
    <td align="center"><sub>Thermal and battery history</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/02-file-vault.png" alt="Personal file vault"></td>
    <td width="50%"><img src="docs/screenshots/13-local-ai.png" alt="Local AI chat"></td>
  </tr>
  <tr>
    <td align="center"><sub>Personal file vault</sub></td>
    <td align="center"><sub>Local AI chat</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/08-live-monitor.png" alt="Live monitor and recordings"></td>
    <td width="50%"><img src="docs/screenshots/07-backup-migration.png" alt="Backups and migration"></td>
  </tr>
  <tr>
    <td align="center"><sub>Live monitoring and recordings</sub></td>
    <td align="center"><sub>Backups and phone-to-phone migration</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/14-honeypot.png" alt="Honeypot panel"></td>
    <td width="50%"><img src="docs/screenshots/11-downloads.png" alt="Download manager"></td>
  </tr>
  <tr>
    <td align="center"><sub>Honeypot: decoy hits and canary credentials</sub></td>
    <td align="center"><sub>Download manager</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/15-media-library.png" alt="Media library"></td>
    <td width="50%"><img src="docs/screenshots/06-service-health.png" alt="Service health"></td>
  </tr>
  <tr>
    <td align="center"><sub>Media library with server-made thumbnails</sub></td>
    <td align="center"><sub>Health of every service</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/10-android-source.png" alt="Android app: the server is online"></td>
    <td width="50%"><img src="docs/screenshots/12-android-alerts.png" alt="Android app: connection settings and camera source"></td>
  </tr>
  <tr>
    <td align="center"><sub>Android app: state of the server, photo backup</sub></td>
    <td align="center"><sub>Android app: settings and camera source</sub></td>
  </tr>
</table>

> Web screenshots were taken on the phone with a demo account: files, downloads, chat, recordings
> and honeypot visitors are sample data, while the sensor readings and charts are real. The web
> interface is in English; the Android app follows the phone, in English or Romanian, and its
> screens here show sample data too.

## Tech stack

| Layer | Technologies |
|---|---|
| Backend | **Rust** (Axum, Tokio, Hyper, rusqlite, serde, tar/flate2, AES/HMAC/SHA-2, scrypt), SQLite |
| Original backend | Python 3, Flask (retired from production, kept as the test oracle) |
| Frontend | HTML, CSS, vanilla JavaScript, WebRTC |
| Mobile | Native Android app in Java (foreground services, Keystore, WebRTC) |
| Platform | Android + Termux, Magisk root, Termux:Boot, a shell service manager and watchdog |
| Networking | Caddy (HTTPS), Tailscale VPN, AdGuard Home (DNS filtering), IPv6 |
| Services | aria2, Transmission, `llama.cpp` with Qwen2.5, FFmpeg, Vaultwarden |
| Quality | Unit tests, differential Rust-vs-Python harnesses, GitHub Actions for Rust, Python, JavaScript and shell, plus every differential suite on each push |

## Testing and quality

Every push builds the Rust server and runs the Rust, Python, JavaScript and shell checks in
GitHub Actions. Locally:

```bash
cd server && cargo test --release && cd ..
pip install -r requirements.txt    # the original Flask version, only as the reference
python -m unittest discover -s tests -p "test_*.py" -v

# Differential tests: Rust and Python on identical temporary data
python tests/compare_rust_web.py server/target/release/cloud-server     # 659 HTTP scenarios
python tests/compare_backup.py server/target/release/cloud-server       # backup and migration
python tests/compare_html_text.py server/target/release/cloud-server    # 4,025 HTML cases
```

Camera capture, screen-off behaviour, charging limits and root-only telemetry are verified on
the phone itself, since automated tests cannot exercise those hardware paths.

## Security model

This is a personal project, not a hardened public cloud. Administrative pages, Vaultwarden,
AdGuard Home and monitoring stay behind HTTPS and are reachable only from the home network
or the private VPN. Visitors without a session see only a login page, with no hint of what the
server hosts. Root access is limited to a few predefined operations, never a general shell for
web requests. Secrets, databases, uploads, models and certificates are excluded from Git.

## Repository layout

```text
server/              Rust backend: web server, background agent, backup and migration CLI
app/                 Original Flask implementation, HTML templates and static assets
android-monitor/     Native Android companion app (camera source and server alerts)
scripts/             Installation, service manager, watchdog, HTTPS and DNS setup
tests/               Unit tests and Rust-vs-Python differential test harnesses
demo/                In-browser stand-in for the server, used by the public demo
docs/                Case study, migration log, operations guide, project page, screenshots
```

## Quick start

The supported target is an **aarch64 Android phone running Termux**:

```bash
git clone https://github.com/clementinny/cloud-in-buzunar.git
cd cloud-in-buzunar
scripts/install-cloud-in-buzunar.sh --admin YOUR_USERNAME
```

The script installs the Termux packages, compiles the Rust server on the phone (10 to 25
minutes), creates the database and your account, configures HTTPS for the phone's address and
starts everything. It needs no Python and no root, and can be run again.

Local AI is optional because its models are large (`--with-ai`). HTTPS, the Android build,
service commands, backup restore and migration are covered in the
[operations guide](docs/OPERATIONS.md). The companion APK is on the
[Releases](https://github.com/clementinny/cloud-in-buzunar/releases) page.

## What I learned

- **Real constraints make better engineers.** Heat, battery wear, Android background limits
  and flaky networks forced me to measure before optimizing, and to design for recovery.
- **Replacing a running system is a discipline.** Keep the old implementation as an oracle,
  migrate behind a fallback and let differential tests, not intuition, decide when you are done.
- **Frameworks hide a lot.** Matching Flask exactly meant reimplementing session signing,
  password hashing, multipart parsing, HTTP range requests and HTML parsing, down to their
  edge cases. I now understand what those libraries actually do.

## Roadmap

- [x] Rust agent for sensors, alerts and thermal protection
- [x] Rust web server with Flask-compatible sessions and authentication
- [x] Files, media, downloads, messaging, AI, monitoring and web watchers in Rust
- [x] Backup, restore and migration in Rust
- [x] Retire Python from production: Rust answers every request on its own
- [x] English web interface
- [x] Honeypot with canary credentials
- [ ] English localization of the Android app
- [x] One-file encrypted move kit, rehearsed by rebuilding the live server in a separate folder
- [ ] Restore drill on a second phone

## License

Released under the [MIT License](LICENSE).
