# Case study: rewriting a live server from Python to Rust, on a phone

**Project:** CloudInBuzunar, a self-hosted personal cloud running 24/7 on a rooted
Samsung Galaxy A70 (Android + Termux).
**Scope:** replace a 15,000-line Flask backend with a Rust server (Axum + Tokio) without
downtime, without forcing anyone to log in again and without migrating any data.
**Outcome:** about 9x less background CPU, about 3x less memory and 2–5x faster responses.
Every stage was verified against the original implementation in 659 side-by-side scenarios.

---

## 1. The problem

The server lives on a phone, plugged in, on a shelf. That gives it an unusual budget:

- **CPU is heat.** Sustained load raises the battery temperature, and the phone then
  throttles everything, including the camera recording that the home monitor depends on.
- **Memory is shared with Android.** Android kills background processes under pressure, and
  a 50 MB Python web server is a large target.
- **Wear is real.** A battery-care app holds the charge between two limits, and every extra
  watt shortens the battery's life.

Measurements taken before any change (4.5 minutes, camera recording active) showed where the
time went: about 5 s of CPU per minute in root commands, about 3 s in the watchdog and its
Python checks, and about 1.3 s in the web layer. Most of it was overhead, not useful work:
a new Python interpreter every minute for background jobs, and dozens of `su` invocations to
read sensors.

## 2. Why Rust

- **No garbage collector, no interpreter.** Memory use is predictable and small, with no
  pauses, which matters on a device that Android may decide to trim at any moment.
- **One binary.** A single executable replaces the Python virtualenv, Gunicorn and its
  workers, so there is less to start, monitor and break.
- **Correctness for the dangerous parts.** Password hashing, session signing, file-path
  resolution, archive extraction and backup restore are where bugs hurt the most. Rust's types
  and explicit error handling force every failure path to be written down.
- **A language to grow with.** I wanted to invest in something with a long future. Rust is already
  used in the Linux kernel, Android and Windows for new low-level code, and what I learned here
  carries over.
- **Async I/O fits the workload.** The server mostly waits on files, SQLite and local services
  (aria2, Transmission, llama.cpp), which Tokio handles in one lightweight process.

## 3. Strategy: strangler fig, verified differentially

A big-bang rewrite was not an option: the server holds real users, encrypted messages and
files, and it must stay reachable. The migration followed three rules.

1. **Rust in front, Python behind.** Caddy sends every request to Rust. Rust answers what it
   implements and forwards everything else to Flask, unchanged and *before writing anything*,
   so a forwarded request is never half-processed.
2. **One feature area per stage.** Nine stages, each deployed on its own with a binary backup:
   background jobs, sessions and read routes, authentication, files and sharing, the home
   monitor, media and downloads, messaging, web watchers, AI, backup and migration.
3. **The original is the oracle.** A stage was done when a differential harness found no
   difference between the two implementations, not when the code "looked right".

### The differential harness

`tests/compare_rust_web.py` starts both servers on two identical temporary copies of a test
installation: a database with users in every state (admin, member, inactive, deleted),
files, shares, recordings and messages. Fake aria2, Transmission and llama.cpp servers record
every RPC call. For each scenario it sends the same request to both servers and compares:

- status code, content type, `Vary`, cache and range headers, and the body;
- the session cookie, decoded and compared by content, since timestamps differ;
- the database afterwards, the file tree afterwards and the RPC calls each server made.

Before each scenario both databases and file trees are restored from a snapshot, so every
request starts from the same state. The suite has grown to **659 scenarios**, from expired
cookies to malformed multipart bodies, all identical.

Two more harnesses cover areas where exactness is critical:

- `tests/compare_html_text.py`: 4,025 HTML inputs (hand-written edge cases, 4,000 random
  fragments and real pages up to 1 MB), comparing the extracted visible text;
- `tests/compare_backup.py`: backups and migration archives created by one implementation,
  verified and restored by the other, plus 35 deliberately corrupted archives.

## 4. The hard compatibility problems

**Sessions and passwords.** Users stay logged in through Flask's signed cookies, so Rust
validates and re-signs them exactly as `itsdangerous` does (HMAC-SHA1 with timestamps). Passwords are werkzeug `scrypt` hashes. Built with the default
optimization, a check took about 620 ms on the phone. Compiling just the scrypt crates at
full optimization brought it to about 135 ms, faster than Python's 175 ms.

**Encrypted messages.** Messages are stored as AES-CTR ciphertext with an HMAC tag and keys
derived from a master key. Rust decrypts and writes the same format, tested against vectors
generated by the Python code.

**Change detection depends on a hash.** Web watchers store the SHA-256 of a page's *visible
text*. Any difference in how text is extracted would trigger a false "page changed" alert.
Python 3.14 had just rewritten `html.parser` to follow the HTML5 spec more closely, so I
ported that version and its regular expressions, with their backtracking, to Rust. Its
HTML5 entity table, case-folding rules and Unicode whitespace table are generated from
Python itself instead of copied by hand. All 4,025 cases match.

**Werkzeug's exact semantics.** The long tail of compatibility lived in framework behaviour
most people never read:

- how multipart bodies are split, including LF-only line endings and quoted filenames with `%22`;
- which `Range` headers return 206, 416 or a full 200;
- when a conditional request returns 304;
- how `Path.resolve()` follows symbolic links and `..`.

Each one became a small, tested Rust module.

**Outbound requests.** Page watchers fetch arbitrary URLs, a classic server-side request
forgery risk. Python checked each address with `ipaddress.is_global`. Rust reproduces those
rules for IPv4 and IPv6, validates every redirect hop and pins the TCP connection to the
already-checked addresses, which also closes the DNS-rebinding gap.

## 5. Bugs the migration uncovered

Comparing two implementations line by line surfaces things that neither shows on its own:

- **Lockout for everyone.** Behind Caddy and the Rust proxy, Flask saw every client as
  127.0.0.1. Five wrong passwords therefore locked the admin account for *all* users, and the
  registration rate limit was shared by the whole internet. Both servers now take the real
  address from `X-Forwarded-For`.
- **False "charger unplugged" alerts.** When the battery-care app pauses charging, the kernel
  reports `usb/online=0` even though the charger is connected. The agent now reads
  `usb/present` and the app's thresholds, and only alerts below the resume threshold.
- **A 221 MB log.** The thermal guardian wrote its full JSON snapshot every minute. The Rust
  agent logs only actions, alerts and errors, and rotates any log over 10 MB. The log folder
  went from 175 MB to 39 MB.
- **Six cores instead of eight.** `available_parallelism()` reports the cores the process may
  use, not the cores the phone has. Switching to `sysconf(_SC_NPROCESSORS_ONLN)` matched
  Python's `os.cpu_count()`.
- **Hidden process costs.** In Android's root shell (`mksh`), `printf` and `$(cat …)` each
  spawn a process. Reading 64 thermal zones cost about 1 s of CPU. Rewriting the scripts with
  shell built-ins and one persistent root shell cut root-command CPU from about 5 s to 0.19 s
  per minute.
- **Non-deterministic validation.** One Python validator iterated a `set`, so with two invalid
  fields its error message changed between runs. The comparison exposed it; Rust reports the
  first field in a fixed order.
- **Uploads the tests never sent.** A log of requests still forwarded to Python showed that
  the Android app streams recordings with `Transfer-Encoding: chunked`. Rust gained support
  for it before Python was switched off.

## 6. Results

| Metric (Galaxy A70) | Before (Python) | After (Rust) |
|---|---|---|
| CPU of periodic background work | ~9 s / minute | ~1 s / minute |
| Root-command CPU | ~5 s / minute | 0.19 s / minute |
| Web server resident memory | ~50 MB | ~7 MB at the switch, ~18 MB with everything added since |
| `GET /status` | 23 ms | 4 ms |
| `GET /api/ai/status` | 81 ms | 16 ms |
| Password verification (scrypt) | 175 ms | 135 ms |
| Log folder | 175 MB | 39 MB |

Under load (24 December 2026, on the phone: eight clients without pause, five seconds per run, one
run each, server on the six low-power cores, load generator on the two fast ones; Python as in
production, one Gunicorn worker with four threads):

| Request | Python | Rust, first version | Rust, connections kept |
|---|---|---|---|
| `GET /api/auth/me` | 76 / s | 307 / s | 1,955 / s |
| `GET /api/files` | 41 / s | 327 / s | 1,395 / s |
| `GET /api/system/alerts` | 45 / s | 269 / s | 1,192 / s |
| Median answer | 104–200 ms | 23–28 ms | 3–6 ms |
| CPU per request | 16–36 ms | 5.5–6.6 ms | 0.7–1.6 ms |
| Memory while answering | 68 MB | 10–11 MB | 9–11 MB |

The middle column was the surprise. A faster language had made the code around the database fast,
but every request still opened its own SQLite connection, and parsing the schema cost 3.7 ms
against 0.1 ms for the query itself. Connections are now kept between requests. The delicate part
is a restored backup: a kept connection must not answer from the old data, so it is dropped when
the file was replaced and forgets its cached pages when the file changed while it was idle.

No user was logged out, no data format changed and the companion Android app needed no
update for the backend switch.

**The final switch.** In the last stage, a mode that turns off the Python fallback ran the same
659 scenarios with Rust alone. That surfaced 95 behaviours still answered only by Flask:
authorization errors, werkzeug's multipart and range quirks, `urlsplit` errors, IDNA domains,
the exact messages of Python's `int()`. Once all of them were ported, production was switched
to `PYTHON_API=false`. It now runs zero Python processes, and the whole Rust server uses about
10 MB of RAM. The Python code stays in the repository as the oracle for the tests.

## 7. What I would do the same, and what I would change

**Keep:**

- the oracle-driven approach;
- a fallback that never forwards a half-processed request;
- small, independently deployed stages, each with its own binary backup.

**Change:** I would add the "requests still forwarded" log on day one, not at the end. Real
traffic is the best test case, and it would have revealed the chunked uploads much earlier.
I would also generate more tables from the original implementation, like the route table and
the HTML entities, instead of writing them by hand. Generated code cannot drift from its source.

---

*The detailed engineering log, stage by stage and in Romanian, is in
[`rust-migration.md`](rust-migration.md).*
