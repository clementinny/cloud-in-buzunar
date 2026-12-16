# Migrarea serverului în Rust

Document de lucru, actualizat după fiecare etapă. Ultima actualizare: 16 decembrie 2026 (etapa 0).

## Reguli

- Migrarea se face pe grupuri de rute sau joburi. Python rămâne rezervă până la etapa 8.
- Caddy trimite întâi la Rust (`127.0.0.1:8082`), apoi la Flask (`127.0.0.1:8080`): `lb_policy first`, `fail_duration 5s`, `lb_try_duration 2s`.
- API-urile, rolurile, sesiunile, datele și compatibilitatea cu APK-ul Monitor rămân neschimbate.
- Testele verifică endpointurile prin HTTP, ca să ruleze atât pe Flask, cât și pe Rust. Se folosesc HOME și DB temporare, niciodată baza reală.
- Înainte de fiecare etapă se face un punct de revenire: arhivă în `~/cloud-in-buzunar-data/backups/manual/`.

## Etape

| # | Conținut | Stare |
|---|---|---|
| 0 | Pregătire: punct de revenire, sincronizare PC/telefon, măsurători, test de rezervă Caddy, build | gata |
| 1 | Joburi periodice în Rust: temperatură, istoric resurse, alerte (inclusiv IPv6), verificări web programate | urmează |
| 2 | Validarea cookie-ului Flask în Rust și rutele doar pentru citire (`/api/auth/me`, stare, resurse, energie, istoric, alerte GET, `/api/monitor/status`, mesaje necitite, starea AI, `/status`, `/messages`) | |
| 3 | Autentificare: login, logout, înregistrare, aprobări; hash-urile werkzeug existente | |
| 4 | Fișiere, foldere, seifuri, linkuri temporare `/s/<token>`; blocarea căilor `../`, Range, streaming | |
| 5 | Monitor din browser: asociere, control, înregistrări, WebRTC, difuzor, conversie audio FFmpeg; APK 1.0.13 neschimbat | |
| 6 | Media cu upload reluabil, aria2, Transmission | |
| 7 | Mesaje (pyaes + HMAC, compatibilitate cu mesajele existente), verificări web CRUD, orchestrare AI, backup și migrare | |
| 8 | Migrările de schemă din `app/database.py` în Rust cu versiune; Python oprit, apoi eliminat; documentație | |

Rămân în Python aproximativ 90 de endpointuri HTTP și ~15.000 de linii. Rust are acum ~570 de linii: `main.rs` și `device.rs`.

## Rezultatele etapei 0

**Punct de revenire:** `backups/manual/project-pre-rust-etapa0-20261216-230806.tar.gz` (fără `.venv` și `target`) și binarul `cloud-server.20261216-230806`.

**Sincronizare PC ↔ A70:**
- `app/`, `server/` și `scripts/` erau identice; diferențele erau doar CRLF pe Windows.
- PC-ul avea versiuni mai noi pentru sursele Android și `tests/test_monitor_device_pairing.py`. Acestea au fost copiate pe A70, iar testul trece.
- Pe A70 nu există încă niciun commit pentru `server/` și restul modificărilor.

**CPU de pornire (A70, 4,5 minute, cu înregistrarea camerei activă):**
- Sistemul era ocupat ~24% din cele 8 nuclee.
- Consumul dominant e înregistrarea camerei: provider cameră ~1 nucleu, cameraserver, aplicația Monitor ~0,2 nuclee, serviciile audio.
- Partea CloudInBuzunar:
  - comenzi root prin `su`: ~5 s CPU/min;
  - watchdog bash plus verificările Python: ~3 s CPU/min;
  - Rust: ~1,3 s CPU/min;
  - Gunicorn în repaus: neglijabil.
- O rulare `app.thermal_guardian check` durează ~7 s pe ceas, din care ~1,2 s CPU Python. Lentoarea vine din `su`: `collect_power_snapshot` ~4,5 s, `collect_background_snapshot` ~5,7 s.
- RAM: Rust ~7 MB, Gunicorn ~50 MB.
- **Concluzie:** trecerea la Rust reduce consumul serverului, dar nu temperatura, care vine în principal de la cameră. Pentru etapa 1, cel mai mare câștig este un proces permanent care citește senzorii fără să pornească un `su` nou la fiecare minut.

**Rezerva Caddy, test izolat:** Caddy de test pe `127.0.0.1:18090`, cu servere false în locul lui Rust și Flask.

| Situația Rust | GET | POST |
|---|---|---|
| oprit (conexiune refuzată) | trece la Python, o singură cerere | trece la Python, o singură cerere |
| închide conexiunea după ce primește cererea | se repetă pe Python | 502, **nu se repetă**, deci fără efecte duble |
| răspunde 5xx | 5xx trece la client, fără rezervă | la fel |

Prin urmare, o eroare 5xx din Rust nu trece automat la Python. Rutele mutate trebuie testate înainte de comutare.

**Build:** pe PC nu există Rust sau Android NDK. Compilarea rămâne pe A70 (Termux rustc/cargo 1.100.1, `CARGO_BUILD_JOBS=2`, `nice`, bibliotecile din `~/.local/termux-rust-libs`, folosite doar în subshell). Compilarea pe PC devine utilă dacă build-urile pe telefon ajung prea lente sau prea calde. Ar necesita rustup, NDK și cargo-ndk (descărcare de câțiva GB).
