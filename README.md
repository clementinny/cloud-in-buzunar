# CloudInBuzunar

[![Tests](https://github.com/clementinny/cloud-in-buzunar/actions/workflows/tests.yml/badge.svg)](https://github.com/clementinny/cloud-in-buzunar/actions/workflows/tests.yml)
![Rust](https://img.shields.io/badge/backend-Rust%20%7C%20Axum%20%7C%20Tokio-orange)
![Platform](https://img.shields.io/badge/runs%20on-Android%20%2F%20Termux-3ddc84)

![CloudInBuzunar - a home server that fits in your pocket](docs/social-preview.jpg)

CloudInBuzunar is my personal home-server project built around a rooted Samsung
Galaxy A70 and Termux. It started as a practical experiment: how much useful
infrastructure can an older phone run reliably, without depending on a public
cloud provider?

The result is a responsive web application for personal files, media,
downloads, private messaging, local AI and system administration. A companion
Android application adds live camera/audio monitoring and independent server
alerts.

The backend started in Python (Flask + Gunicorn) and has since been **rewritten
in Rust (Axum + Tokio)**. The rewrite was done incrementally on a live server,
with every step checked against the Python implementation before it shipped
(see [Rust rewrite](#rust-rewrite)).

> **Language:** the current web interface and Android companion are in Romanian.
> English localization is planned for a future update.

![CloudInBuzunar main dashboard](docs/screenshots/01-dashboard.png)

## What currently works

- Multi-user accounts, roles and administrator approval for new registrations
- Isolated file vaults and expiring public download links
- Media library with resumable uploads
- aria2 and Transmission download management
- Encrypted-at-rest private messages between users
- Local Qwen2.5 inference through `llama.cpp`, with selectable model profiles
- Automatic backups and checksum-verified migration archives
- CPU, RAM, storage, network, GPU, battery and process monitoring
- Root-aware Android process reporting and thermal protection
- HTTPS through Caddy, plus optional access over a private VPN
- Native Android companion for alerts, motion detection and opt-in WebRTC monitoring
- Vaultwarden as a separately managed password-vault service
- Network-wide DNS filtering through AdGuard Home

## Rust rewrite

The server runs 24/7 on a phone, so CPU time, memory and heat translate directly
into battery wear and throttling. That made the Python backend the obvious
bottleneck. I moved it to Rust for three concrete reasons:

- **Predictable resource use.** Rust has no garbage collector and no interpreter,
  so memory stays flat and there are no GC pauses. The Rust process uses about
  **7 MB of RAM**, while the Gunicorn workers it replaces used about **50 MB**.
- **Less wasted work.** The periodic background jobs (sensors, alerts, thermal
  protection) run in one async Tokio loop with a single persistent root shell,
  instead of spawning a new Python process every minute.
- **Correctness by construction.** Strong types, `Result`-based error handling
  and the borrow checker catch whole classes of bugs at compile time. That
  matters for code that handles authentication, file paths and backups.

### Measured on the Galaxy A70

| Metric | Python / Flask | Rust | Change |
|---|---|---|---|
| CPU used by periodic background work | ~9 s per minute | ~1 s per minute | ~9x less |
| Resident memory of the web server | ~50 MB | ~7 MB | ~7x less |
| `GET /status` (authenticated) | 23 ms | 4 ms | ~5x faster |
| `GET /api/system/status` | ~130 ms | ~70 ms | ~2x faster |
| `GET /api/ai/status` | 81 ms | 16 ms | ~5x faster |

### How it was migrated without downtime

Rewriting the backend in one go would have risked users, sessions, encrypted
messages and backups, so I used a *strangler-fig* migration instead:

1. **Rust in front, Python behind.** Caddy sends every request to the Rust
   server. Rust answers what it already implements and transparently forwards
   anything else to Flask, before writing anything.
2. **One feature area per stage.** I migrated in 9 stages (background jobs,
   sessions, authentication, files, media, downloads, messaging, web watchers,
   AI, Monitor, backup and migration), and each stage was deployed on its own.
3. **Byte-for-byte compatibility.** Rust validates Flask's signed session
   cookies, verifies werkzeug `scrypt` password hashes and decrypts the existing
   AES-CTR + HMAC messages. Nobody had to log in again or migrate any data.
4. **Differential testing.** A harness (`tests/compare_rust_web.py`) starts both
   servers on identical temporary data, sends the same requests to each and
   compares status codes, headers, bodies, cookies, the resulting SQLite rows
   and the file tree. It currently checks **659 scenarios**, all identical.
5. **Ports where exactness matters.** Web-page change detection hashes the
   visible text, so I ported Python 3.14's `html.parser` to Rust and generated
   the HTML5 entity and Unicode tables from Python itself. Across **4,025 cases**
   (hand-written edge cases, random HTML fuzzing and real pages up to 1 MB), the
   Rust output is identical to Python's.
6. **Cross-compatible backups.** Backups and migration archives created by
   either implementation can be verified and restored by the other. A dedicated
   suite (`tests/compare_backup.py`) also checks 35 deliberately corrupted
   archives.

The Rust server is about **20,000 lines** across 29 modules
([`server/src`](server/src)). It now implements every route of the old API.
Python stays only as a safety fallback while the last stage retires it, and a
fallback log records any request that still reaches it. The full engineering log,
in Romanian, is in [`docs/rust-migration.md`](docs/rust-migration.md).

## Interface

The status page is the operational centre of the project. It shows service
health, resource use and the processes running both inside Termux and across
Android.

![CloudInBuzunar resource dashboard](docs/screenshots/03-system-status.png)

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/06-service-health.png" alt="Service health checks"></td>
    <td width="50%"><img src="docs/screenshots/07-backup-migration.png" alt="Backup and migration controls"></td>
  </tr>
  <tr>
    <td align="center"><sub>Service health and dependencies</sub></td>
    <td align="center"><sub>Backups and phone-to-phone migration</sub></td>
  </tr>
</table>

Root access is optional. When available, it adds system-wide process data and
hardware telemetry that normal Termux permissions cannot expose.

![Android process usage](docs/screenshots/04-status-processes.png)

The thermal guardian records recent CPU, GPU and battery-temperature history.
It can suspend heavy managed services when the phone becomes too warm and
restore them after it cools down.

![Thermal and battery history](docs/screenshots/05-status-history.png)

The monitor page controls an explicitly paired and armed Android source. Camera
and microphone access remains visible through Android's foreground-service
notification and privacy indicators.

![Live monitor and recordings](docs/screenshots/08-live-monitor.png)

### Android companion

The source phone can be armed locally, switched between cameras and set to keep
short rolling audio or video recordings. Pairing tokens are stored in Android
Keystore. A second phone can independently check the server and display outage
alerts.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/10-android-source.png" alt="CloudInBuzunar Android companion source controls"></td>
    <td width="50%"><img src="docs/screenshots/12-android-alerts.png" alt="CloudInBuzunar Android server alerts"></td>
  </tr>
  <tr>
    <td align="center"><sub>Source controls and recording options</sub></td>
    <td align="center"><sub>Independent server alerts</sub></td>
  </tr>
</table>

### Files, downloads and local AI

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/02-file-vault.png" alt="Personal file vault"></td>
    <td width="50%"><img src="docs/screenshots/11-downloads.png" alt="Download manager"></td>
  </tr>
  <tr>
    <td align="center"><sub>Personal file vault</sub></td>
    <td align="center"><sub>Download manager</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/13-local-ai.png" alt="Local AI chat"></td>
    <td width="50%"><img src="docs/screenshots/09-live-monitor-help.png" alt="Live monitor instructions"></td>
  </tr>
  <tr>
    <td align="center"><sub>Local AI chat</sub></td>
    <td align="center"><sub>Monitor setup guide</sub></td>
  </tr>
</table>

## Architecture

```mermaid
flowchart LR
    Client[Browser / Android companion] -->|HTTPS| Caddy[Caddy reverse proxy]
    Caddy --> Rust[Rust server: Axum + Tokio]
    Rust --> SQLite[(SQLite)]
    Rust --> Storage[(Phone storage)]
    Rust --> Services[aria2 / Transmission / llama.cpp / FFmpeg]
    Agent[Rust agent: sensors, alerts, thermal guard, web watchers, backups] --> SQLite
    Rust -.->|fallback being retired| Flask[Legacy Flask API]
    Home[Home LAN devices] -->|DNS port 53| AdGuard[AdGuard Home]
    Watchdog[Watchdog script] --> Rust
    Watchdog --> Services
    Watchdog --> AdGuard
```

The application and its data are deliberately separated. Source code lives in
the Git repository, while databases, secrets, uploads, models, recordings and
backups stay under `~/cloud-in-buzunar-data` and are never committed.

## Design decisions

- **Migrate incrementally, verify differentially.** No big-bang rewrite: each
  stage ran side by side with the previous implementation and shipped only
  after the comparison harness came back identical.
- **Resource limits matter.** Local AI is not started by default and can unload
  after inactivity. Download services can be stopped individually from the
  dashboard.
- **Recovery is part of the system.** Backups rotate automatically, while
  migration archives include checksums and can be validated before import.
- **A watchdog should not share every failure mode with the server.** The
  Android companion can check availability independently and raise a local
  notification if several checks fail.
- **Root access is isolated.** Normal web requests do not receive a general root
  shell. The status and control modules use small, predefined operations.
- **Monitoring is opt-in.** The source device must be paired and locally armed;
  Android continues to display the required foreground notification and privacy
  indicators.

## Technology

- **Rust** (Axum, Tokio, rusqlite, serde, hyper, flate2/tar, sha2/HMAC/AES, scrypt)
- SQLite
- Python 3 and Flask (original implementation, being retired)
- HTML, CSS and vanilla JavaScript
- Caddy for the HTTPS reverse proxy
- `llama.cpp` with quantized Qwen2.5 models
- aria2 and Transmission
- Java Android companion application with WebRTC
- Termux, Termux:API and Termux:Boot
- AdGuard Home for LAN-wide DNS filtering
- GitHub Actions for Rust, Python, JavaScript and shell checks

## Repository layout

```text
server/              Rust backend: web server, background agent, CLI tools
app/                 Original Flask implementation, templates and static files
android-monitor/     Native Android companion application
scripts/             Installation, service, HTTPS and migration utilities
tests/               Unit tests and Rust-vs-Python differential test harnesses
docs/                Operations guide and interface screenshots
```

## Quick start

The supported target is an **aarch64 Android phone running Termux**. Clone the
repository inside Termux, then run the local installer:

```bash
git clone https://github.com/clementinny/cloud-in-buzunar.git
cd cloud-in-buzunar
chmod +x scripts/install-cloud-in-buzunar.sh
scripts/install-cloud-in-buzunar.sh --admin YOUR_USERNAME
```

The installer creates the Python environment, installs the required Termux
packages, initializes the database and prepares the service files. Local AI is
optional because its model files are large:

```bash
scripts/install-cloud-in-buzunar.sh --with-ai --admin YOUR_USERNAME
```

The Rust server is built inside Termux (`pkg install rust`):

```bash
cd server && cargo build --release
```

For HTTPS, Android builds, service commands, backup restore and migration, see
the [operations guide](docs/OPERATIONS.md).

The latest companion APK is available from the repository's
[Releases](https://github.com/clementinny/cloud-in-buzunar/releases) page.

## Verification

Every push builds the Rust server, runs its unit tests and runs the Python
suite through GitHub Actions. Locally, the main checks are:

```bash
cd server && cargo test --release && cd ..
python -m unittest discover -s tests -p "test_*.py" -v

# Differential tests: Rust and Python on identical temporary data
python tests/compare_rust_web.py server/target/release/cloud-server
python tests/compare_backup.py server/target/release/cloud-server
python tests/compare_html_text.py server/target/release/cloud-server
```

Physical camera capture, screen-off behaviour, charging limits and root-only
telemetry still need validation on the target Android device; automated backend
tests cannot prove those hardware paths.

## Security boundaries

This is a personal engineering project, not a hardened public-cloud product.
Administrative pages, Vaultwarden, AdGuard Home and monitoring endpoints should
stay behind HTTPS and preferably a trusted LAN or private VPN. Secrets,
databases, uploaded files, AI models and generated certificates are excluded
from Git.

## What I learned

The most useful part of this project was combining software with real device
constraints: Android background limits, Linux services, authentication,
networking, storage, heat, battery wear and recoverability. It also gave me a
repeatable way to diagnose problems across the browser, Flask, Termux and the
Android companion instead of treating them as separate systems.

The Rust rewrite taught me how to replace a running system safely: keep the old
implementation as an oracle, migrate behind a fallback, and let differential
tests decide when a piece is done. It also gave me a much better understanding
of what a framework does for you. To match Flask exactly, I had to reimplement
session signing, password hashing, multipart parsing, HTTP range requests and
HTML parsing, down to their edge cases.

## Next steps

- Finish retiring the Python fallback (stop Gunicorn, remove the virtualenv)
- Run and document a full restore drill on a second phone
- Improve signed Android release automation
- Continue reducing idle CPU use and battery temperature
