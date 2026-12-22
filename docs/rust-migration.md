# Migrarea serverului în Rust

Document de lucru, actualizat după fiecare etapă. Ultima actualizare: 20 decembrie 2026 (etapa 8a).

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
| 1 | Joburi periodice în Rust: temperatură, istoric resurse, alerte (inclusiv IPv6) | gata; verificările web programate rămân în Python (la 5 minute) |
| 2 | Validarea cookie-ului Flask în Rust și rutele doar pentru citire (`/api/auth/me`, stare, resurse, energie, istoric, alerte GET, `/api/monitor/status`, mesaje necitite, starea AI, `/status`, `/messages`) | gata, fără `/api/system/resources` și `/api/system/power` (vezi mai jos) |
| 3 | Autentificare: login, logout, înregistrare, aprobări; hash-urile werkzeug existente | gata |
| 4 | Fișiere, foldere, seifuri, linkuri temporare `/s/<token>`; blocarea căilor `../`, Range, streaming | gata (4a citire, 4b scrieri, 4c încărcări) |
| 5 | Monitor din browser: asociere, control, înregistrări, WebRTC, difuzor, conversie audio FFmpeg; APK 1.0.13 neschimbat | gata pentru control, semnalizare, asociere, redare și ștergere; lista, încărcarea și analiza înregistrărilor rămân în Python |
| 6 | Media cu upload reluabil, aria2, Transmission | gata (6a media, 6b descărcări); adăugarea descărcărilor și pornirea/oprirea Transmission rămân în Python |
| 7 | Mesaje (pyaes + HMAC, compatibilitate cu mesajele existente), verificări web CRUD, orchestrare AI, backup și migrare | gata (7a mesaje, 7b verificări web, 7c AI, 7d backup și migrare, partea de citire) |
| 8 | Migrările de schemă din `app/database.py` în Rust cu versiune; Python oprit, apoi eliminat; documentație | în lucru (8a gata); vezi planul etapei 8 |

Rămân în Python aproximativ 90 de endpointuri HTTP și ~15.000 de linii. Rust are acum `main.rs`, `device.rs` și `agent.rs` (agentul periodic, cu teste).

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

## Rezultatele etapei 1

**Ce face agentul** (`server/src/agent.rs`, pornit de `cloud-server`, câte un ciclu la 60 s):
- citește CPU, GPU, bateria, zonele termice, `dumpsys thermalservice` și adresele IPv6 printr-un singur shell root persistent (`su` cu pipe). `dumpsys connectivity`, pentru DNS-ul IPv6 anunțat de router, se citește la fiecare 5 cicluri;
- scrie istoricul în `system_metrics` (păstrare 168 h), aplică politica termică (suspendare și repornire AI/Transmission/aria2, limita de încărcare) și scrie `runtime/thermal-guardian.json` în același format;
- evaluează alertele cu aceleași praguri, texte și reguli de cooldown și rezolvare ca `sync_system_alert_conditions`, inclusiv alertele IPv6;
- scrie `runtime/rust-agent.heartbeat` și `runtime/cloud-watchdog-last-sample`.

**Rezerva Python:** watchdog-ul rulează `app.thermal_guardian check` doar dacă heartbeat-ul e mai vechi de 150 s (`RUST_AGENT_STALE_SECONDS`), de exemplu fără root sau cu Rust oprit. Agentul se dezactivează cu `RUST_AGENT=false` în `autostart.conf`. Comanda manuală `cloud-services.sh check` rulează în continuare Python.

**Diferențe intenționate față de Python:**
- aria2 și Transmission sunt verificate doar prin port, fără apelul RPC;
- watchdog-ul oprit generează alertă după două cicluri. Verificarea Python rula chiar din watchdog, deci nu putea semnala că el s-a oprit;
- fără root, agentul nu folosește `termux-battery-status`; lasă verificarea în seama Python;
- jurnalul `thermal-guardian.log` nu mai primește JSON-ul complet la fiecare minut (ajunsese la 221 MB). Agentul scrie în `cloud-server.log` doar acțiuni, alerte și erori.

**Corecții găsite pe parcurs** (aplicate și în Python):
- **ACC:** când ACC oprește încărcarea, kernelul raportează `usb/online=0`, deși încărcătorul e conectat (`usb/present=1`). Alerta „încărcător deconectat” era falsă și alterna declanșat/rezolvat. Acum se citesc `present` și pragurile ACC (`capacity=(… reluare pauză …)` din `/data/adb/vr25/acc-data/config.txt`). „Nu se încarcă” apare doar sub pragul de reluare minus 3%.
- **Cost CPU:** în `mksh`, shell-ul root din Android, `printf` și `$(cat …)` pornesc câte un proces. Doar cele 64 de zone termice costau ~1 s CPU pe citire. Scripturile root folosesc acum `read` și `echo`, care sunt comenzi interne.
- `ai_runtime idle-check` pornea Python la fiecare minut. Acum pornește doar dacă rulează `llama-server`.

**Verificare:**
- 8 teste Rust: parsere, praguri termice, condiții de alertă, semantica sincronizării;
- suita Python, 159 de teste;
- `tests/live_compare_rust_agent.py` compară Rust și Python pe senzorii reali. Rezultat: identic (baterie, temperaturi, nivel termic, servicii, IPv6, alerte).

**CPU după etapa 1** (A70, 3 minute, cu înregistrarea camerei activă):

| Componentă | Înainte (etapa 0) | După |
|---|---|---|
| comenzi root | ~5 s/min (+ shell) | 0,19 s/min |
| watchdog + Python | ~3 s/min | 0,36 s/min |
| `cloud-server` (web + agent) | ~1,3 s/min | 0,52 s/min |

Partea periodică a serverului a scăzut de la ~9 s la ~1 s CPU pe minut. Consumul dominant al telefonului rămâne înregistrarea camerei.

**Puncte de revenire:** `backups/manual/*pre-etapa1-20261216-234330` (binar, script, bază de date), plus copiile `*.pre-acc-*`, `*.pre-read-*` și `*.pre-echo-*` ale fișierelor Python modificate.

## Rezultatele etapei 2

**Sesiunea Flask în Rust** (`server/src/web.rs`): Rust verifică același cookie `cloud_in_buzunar_session`. Folosește itsdangerous cu sarea `cookie-session`, cheia derivată HMAC-SHA1 din `flask-secret-key` și limita de 12 ore. Ca Flask, re-semnează sesiunea permanentă la fiecare răspuns (`Set-Cookie` cu `Expires` +12 h, `HttpOnly; Path=/; SameSite=Lax`, plus `Vary: Cookie`). Login-ul existent rămâne valabil. Un test unitar folosește un cookie generat chiar de Flask 3.1.3, ca vector de referință.

**Rute servite de Rust:**
- `/api/auth/me`, `/api/messages/unread` și `/messages`, pentru orice utilizator activ;
- `/api/monitor/status` (sondat la 1 s pe pagina Monitor), `/api/system/history`, `/api/system/alerts` (GET) și `/status`, doar pentru administrator.

`/api/monitor/status` face aceleași ștergeri ale surselor și sesiunilor vechi ca Python, într-o tranzacție.

**Regula de siguranță:** Rust răspunde doar pe calea normală: cookie valid, utilizator activ, rol potrivit, parametri simpli. Orice altceva merge la Python neschimbat: fără sesiune, semnătură greșită sau expirată, utilizator șters sau dezactivat, alt rol, `hours`/`limit` invalide sau codate, cookie dublat, sesiune comprimată, eroare SQLite. Răspunsurile 4xx, redirecționările și ștergerea sesiunii rămân deci exact cele din Flask. Dacă `flask-secret-key` sau un șablon lipsește la pornire, rutele Rust se dezactivează și totul merge la Python.

**Verificare:** `tests/compare_rust_web.py` pornește Flask și Rust pe date de test temporare. Compară 11 rute × 7 tipuri de cookie (administrator, membru, inactiv, expirat, modificat, utilizator inexistent, fără cookie), plus Monitor cu sursă și sesiune active. Verifică codul, tipul, corpul, `Vary`, `Location` și conținutul cookie-ului re-semnat. Rezultat: identic. Apoi oprește Flask: rutele cu sesiune validă răspund în continuare (le servește Rust), restul dau 502. Rust are 13 teste unitare.

**Pe A70**, cu o sesiune de administrator semnată local, Rust răspunde de 1,5–5 ori mai repede decât Gunicorn (de exemplu `/status` 4 ms față de 23 ms, `/api/monitor/status` 5 ms față de 11 ms). Câștigul principal e că sondarea paginilor deschise nu mai trezește Python.

**Etapa 2b: `/api/system/status` și `/api/ai/status`** (`server/src/status.rs`). Pagina de stare cere `/api/system/status` la 10 s cât e deschisă. Cele 12 verificări sunt portate cu aceleași texte și praguri: web, bază de date, stocare, memorie, baterie, backup, aria2 (RPC `getVersion`), Transmission (RPC `session_get`, cu reluarea la 409), AI, AdGuard Home, Monitor și watchdog.
- **Bateria:** Python pornea `termux-battery-status` la fiecare cerere (~150 ms, plus aplicația Termux:API). Rust folosește ultima citire a agentului din `dumpsys battery`, aceeași sursă Android: procent, temperatură, stare. Atenție: temperatura din kernel (`/sys/.../temp`) poate fi cu ~1,5 °C mai mică decât cea din Android. Citirea poate avea până la 60 s vechime. Peste 150 s, sau cu agentul oprit, răspunde Python.
- **Server web:** în loc să presupună că API-ul Python răspunde, Rust verifică portul 8080 și raportează „warning” dacă nu răspunde.
- **Rezervă:** cererea trece la Python când acesta ar afișa textul unei erori (RPC eșuat, director ilizibil, bază de date inaccesibilă).
- **Verificare:** `compare_rust_web.py` acoperă și aceste două rute. Diferă doar valorile volatile: PID, uptime, latența, temperatura de la o secundă la alta. Pe A70, Rust răspunde în ~70 ms față de ~130 ms la Python, iar `/api/ai/status` în 16 ms față de 81 ms.

**Rămân în Python:** `/api/system/resources` (procesele fiecărui serviciu și ale Android-ului, ~800 de linii) și `/api/system/power`. Ambele se încarcă o singură dată la deschiderea paginii de stare sau după o acțiune, deci câștigul de CPU e mic. Le mut când agentul va expune un instantaneu complet al proceselor.

**Puncte de revenire:** `backups/manual/cloud-server.pre-etapa2-*` și `cloud-server.pre-etapa2b-*`.

## Rezultatele etapei 3

**Autentificarea în Rust** (`server/src/auth.rs`):
- `POST /api/auth/login`, `/api/auth/logout`, `/api/auth/register`;
- pentru administrator: `GET /api/admin/registrations`, `POST /api/admin/registrations/<id>/approve`, `DELETE /api/admin/registrations/<id>`.

**Parolele** rămân cele salvate de werkzeug (`scrypt:32768:8:1$sare$hex`). Nu e nevoie de nicio resetare:
- Rust verifică formatul existent și generează exact același format pentru conturile noi, cu sare de 16 caractere luată din `/dev/urandom`;
- un test unitar folosește un hash generat de werkzeug 3.1.8.

Bibliotecile scrypt sunt compilate cu `opt-level = 3`. Cu optimizarea generală a binarului (`opt-level = 1`), o verificare dura ~620 ms; acum durează ~135 ms, față de 175 ms în Python (hashlib/OpenSSL). Un singur calcul scrypt rulează odată (32 MiB de memorie).

**Aceleași reguli ca în Python:**
- 5 eșecuri de login în 10 minute pentru același nume dau 429;
- 5 cereri de cont în 10 minute dau 429;
- se păstrează validarea numelui (3–32 de caractere `a-zA-Z0-9_.-`) și a parolei (12–128 de caractere);
- se păstrează limita de 100 de cereri în așteptare și mesajele de eroare;
- antetele sunt la fel: cookie nou la login, ștergerea lui la logout, reînnoirea sesiunii existente și `Vary: Cookie`.

**Rămân la Python** (înainte de orice scriere): corp ne-JSON sau mai mare de 64 KiB, câmpuri de alt tip, nume de utilizator cu caractere în afara ASCII, alt algoritm de parolă decât scrypt și acțiuni de administrator fără sesiune de administrator validă.

**Diferență intenționată:** o cerere de cont pentru un nume care are deja o cerere în așteptare dădea în Python 500 (eroare `UNIQUE` netratată). Rust răspunde 409, „Numele de utilizator nu este disponibil.”

**Adresa clientului (corectat pe 19 decembrie 2026):** Flask vedea toate cererile ca venind de la 127.0.0.1, prin Caddy și Rust. Din cauza asta, 5 parole greșite pentru „admin” blocau contul 10 minute pentru oricine, iar limita de cereri de cont era comună pentru tot serverul.

Acum ambele servere iau adresa din `X-Forwarded-For`:
- **Caddy** nu are `trusted_proxies`, deci înlocuiește orice valoare trimisă de client cu adresa reală. Verificat pe A70: un antet falsificat a fost ignorat și s-au înregistrat 127.0.0.1, respectiv adresa LAN.
- **Rust** ascultă doar pe 127.0.0.1 și ia ultima valoare din antet (`client_ip` din `auth.rs`).
- **Flask** (`TrustedLocalProxy` din `app/main.py`) acceptă antetul doar de la 127.0.0.1/::1. Contează pentru că, fără Rust, Gunicorn ascultă pe `0.0.0.0:8080`, unde un client din rețea ar putea falsifica antetul.

Testele noi sunt `tests/test_client_ip.py` și 4 scenarii noi în comparație: eșecuri de la alt IP, antet cu valoare goală, cereri de cont de la alt IP.

**Verificare:** `tests/compare_rust_web.py` rulează 31 de scenarii de autentificare. Fiecare pornește de la aceeași copie a bazei de date, o dată la Flask și o dată la Rust. Se compară:
- codul, corpul, `Vary` și cookie-ul;
- tabelele `users`, `registration_requests`, `login_attempts` și `registration_attempts`;
- faptul că parola salvată de Rust e acceptată de `check_password_hash`.

Rezultat: identic. Testul de integrare cere un cont prin Rust, îl aprobă prin Rust și se conectează prin Flask și prin Rust: 201, 201, 200, 200. Rust are 19 teste unitare.

**Puncte de revenire:** `backups/manual/cloud-server.pre-etapa3-*`, `cloud-server.pre-ip-*` și `main.py.pre-ip-*`.

## Rezultatele etapei 4a: fișiere și linkuri, partea de citire

`server/src/files.rs` servește:
- `GET /api/files?path=` (listare) și `GET /api/files/<cale>` (descărcare);
- pentru administrator: `GET /api/admin/vaults`, `GET /api/admin/vaults/<id>/files?path=` și `GET /api/admin/vaults/<id>/files/<cale>`;
- `GET /api/shares` (lista linkurilor);
- `GET /s/<token>` (linkul public, fără sesiune).

Descărcările se transmit în flux din Rust, deci un fișier mare nu mai ține ocupat unul dintre cele 4 fire Gunicorn.

**Aceleași antete ca `send_from_directory` din werkzeug:**
- `Content-Disposition`, inclusiv `filename*=UTF-8''…` pentru diacritice, cu forma ASCII obținută prin NFKD;
- `Content-Type`, din tabelul `mimetypes` al Python-ului de pe telefon. Tabelul e generat în `server/src/mime_table.rs` și trebuie regenerat dacă apare `$PREFIX/etc/mime.types`;
- `ETag` (`"<mtime>-<mărime>-<adler32(cale)>"`), `Last-Modified`, `Cache-Control: no-cache`, `Accept-Ranges`;
- `Range` cu un singur interval (206, `Content-Range`).

La linkul public se adaugă `Cache-Control: private, no-store` și `X-Robots-Tag`.

**Siguranță:** căile sunt rezolvate cu `canonicalize` (ca `Path.resolve()`) și trebuie să rămână în seiful utilizatorului; legăturile simbolice spre exterior sunt respinse. Linkul public e verificat întâi fără scriere. Apoi e rezervat atomic, cu aceleași condiții ca `claim_file_share_download` (nerevocat, neexpirat, proprietar activ, limită de descărcări), și fiecare descărcare se scrie în `cloud-server.log`.

**Rămân la Python:**
- căi cu segmente `.`, `..` sau goale, căi absolute, fișiere sau dosare lipsă;
- antete `If-*` (304/412), `Range` cu mai multe intervale, nesatisfiabil sau pe fișier gol;
- nume cu `:` (regula `urlparse` din `mimetypes`), nume ne-UTF-8 și litere pentru care `casefold` diferă de `lower` (de exemplu ß);
- seifuri încă necreate și utilizatori inexistenți.

Pentru un link public, cazul neobișnuit trece la Python înainte de a număra descărcarea.

**Verificare:** `compare_rust_web.py` acoperă:
- listări (rădăcină, subdosare, dosar lipsă, fișier în loc de dosar, `..`, cale absolută);
- descărcări (spații, diacritice, `.tar.gz`, fișier gol, legătură în afara seifului, dosar, fișier lipsă, `..` în URL);
- 9 variante de `Range`, `If-None-Match`, rutele de administrator, accesul membrului la seiful altcuiva;
- 13 scenarii de link public: valid, diacritice, `Range`, nesatisfiabil, cu sesiune, expirat, cu limită, epuizat, revocat, fișier lipsă, în afara seifului, token scurt, token necunoscut.

Se compară codul, corpul, antetele de fișier și contorul de descărcări din bază. Rezultat: identic. Cu Flask oprit, descărcarea și linkul public răspund în continuare. Pe A70, cu date reale, listarea, descărcarea, `Range`, seifurile și lista linkurilor sunt identice cu Python. Rust are 23 de teste unitare.

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa4a-*`.

## Rezultatele etapei 4b: scrieri în seifuri și linkuri

Rutele noi din `server/src/files.rs`:
- `POST /api/folders` și `POST /api/admin/vaults/<id>/folders` (dosar nou);
- `PATCH /api/entries/<cale>` și varianta de administrator (redenumire);
- `DELETE /api/files/<cale>`, `DELETE /api/folders/<cale>` și variantele de administrator;
- `POST /api/shares` (link nou, token de 43 de caractere din `/dev/urandom`, ca `secrets.token_urlsafe(32)`);
- `DELETE /api/shares/<id>` (revocare).

Validarea și mesajele sunt cele din Python: `validate_entry_name`, „Invalid parent path”, 409 la nume existent, „Invalid share settings”, 403/404. Răspunsurile sunt la fel, iar datele scrise în bază au același format (`isoformat()` fără fracțiuni când microsecundele sunt 0).

**Regula de siguranță:** orice trecere la Python are loc înainte de prima modificare pe disc sau în bază. După o modificare, Rust răspunde el însuși, inclusiv la erori, ca o operație să nu se execute de două ori. De exemplu, o ștergere de dosar eșuată la jumătate dă 500 „Folder could not be deleted”, ca în Python.

**Rămân la Python:**
- corpuri care nu sunt JSON, căi cu `.`, `..` sau segmente goale, ținte lipsă;
- nume cu caracterele \x1c–\x1f (pe care `str.strip()` le tratează altfel);
- valori numerice în alte forme decât număr întreg sau text din cifre (`24.0`, `true`, `" 24"`), pe care `int()` din Python le tratează în felul lui;
- rutele de administrator folosite de un membru și seifurile încă necreate;

**Verificare:** `compare_rust_web.py` are acum 237 de scenarii. Pentru scrieri, fiecare scenariu pornește de la aceeași copie a bazei și a fișierelor de test, o dată la Flask și o dată la Rust. Se compară răspunsul, tabelele și arborele de fișiere (tip, conținut, legături), iar pentru linkurile noi se verifică și că tokenul din URL corespunde hash-ului salvat. Rezultat: identic.

Cu Flask oprit, Rust face singur: dosar nou, redenumire, ștergere de fișier și de dosar, link nou și revocare. Pe A70, cu datele reale: un dosar de test a fost creat, redenumit și șters prin Rust și nu a rămas nimic pe disc. Erorile pentru link (400) și revocare (404) sunt identice.

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa4b-*`.

## Rezultatele etapei 4c: încărcări

`POST /api/files` și `POST /api/admin/vaults/<id>/files` (multipart, limita de 100 MB din `MAX_CONTENT_LENGTH`) sunt servite de Rust:
- corpul se scrie în flux într-un fișier temporar `runtime/rust-upload-*` (0600), șters la final oricum s-ar termina cererea;
- structura multipart e analizată pe disc, fără să încarce fișierul în memorie (`memchr`);
- fișierul se copiază în seif cu `create_new`, iar SHA-256 se calculează în timpul copierii.

Răspunsul are aceleași câmpuri și erori ca `upload_vault_file`: 201 cu `size_bytes` și `sha256`, 404 „Folder not found”, 400 cu mesajul `validate_entry_name`, 409 „File already exists”.

**Forma acceptată** e cea trimisă de browsere:
- delimitări CRLF și un singur câmp `path`, opțional, fără `Content-Type`, de cel mult 4 KiB, în UTF-8 valid;
- un singur fișier `file`, cu nume nevid;
- valori `name`/`filename` fără `"`, `\` sau `%` (pe care werkzeug le decodează în felul lui);
- doar antetele `Content-Disposition` și `Content-Type`, fără preambul și cu cel mult 8 delimitări.

Orice altă formă se retrimite la Python din fișierul temporar, deci corpul ajunge intact. La fel merg la Python: corpul fără `Content-Length` sau mai mare de 100 MB, cererea fără sesiune, membrul pe ruta de administrator, seiful necreat, dosarul lipsă și destinația care e o legătură ruptă (Python ar scrie prin ea). Dacă clientul întrerupe încărcarea, Rust răspunde 400, fiindcă un corp incomplet nu mai poate fi retrimis.

**Verificare:** 25 de scenarii noi în `compare_rust_web.py` (262 în total, toate identice):
- în rădăcină și în subdosar, cu `path` după fișier;
- un binar de 1 MB care conține secvențe asemănătoare delimitării;
- diacritice, spații în jur, fișier gol;
- nume existent, peste dosar, peste legătură ruptă, `..`, nume gol, `%22`;
- dosar lipsă, cale către fișier, `..` în cale;
- fără fișier, două fișiere, câmp în plus, delimitări doar LF;
- rutele de administrator, fără sesiune, corp text.

Se compară răspunsul, baza și arborele de fișiere. Cu Flask oprit, încărcarea merge prin Rust. Pe A70: un fișier aleator de 3 MB a fost încărcat (SHA-256 corect), descărcat identic, refuzat a doua oară cu 409 și apoi șters. Nu a rămas niciun fișier temporar.

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa4c-*`.

## Rezultatele etapei 5: Monitorul din browser

`server/src/monitor.rs` servește, pentru administrator:
- `POST /api/monitor/control` (armare, live, cameră, doar difuzor);
- `POST /api/monitor/answer` (răspunsul WebRTC al vizitatorului);
- `POST /api/monitor/viewer/heartbeat`;
- `DELETE /api/monitor/session/<id>` cu sesiune de browser (inclusiv `speaker_source_id`);
- `POST /api/monitor/devices/pairing-code`;
- `GET /api/monitor/recordings/<id>` (redare în flux cu `Range` și aceleași antete ca `send_file`, inclusiv `Content-Disposition: inline`);
- `DELETE /api/monitor/recordings/<id>` (șterge și cache-ul `monitor-browser-audio`).

Fără sesiune, Rust servește `POST /api/monitor/devices/pair` (asocierea APK-ului cu codul de 8 caractere).

Rutele dispozitivului (token `Bearer`) erau deja în `device.rs`. APK-ul Monitor nu s-a schimbat.

Logica e cea din `app/database.py`:
- sursele tăcute de peste 30 s sunt șterse;
- condiția de actualizare pentru modul doar difuzor e aceeași, iar armarea șterge sesiunile;
- răspunsul 409 apare când sursa există, dar nu acceptă schimbarea;
- răspunsul WebRTC se salvează în formatul `json.dumps` din Python (`ensure_ascii`, separatori `", "`), validat cu aceleași mesaje.

**Rămân în Python:**
- lista înregistrărilor, care programează analiza vorbirii în firul Python;
- încărcarea înregistrărilor de către APK, reanaliza și setările de înregistrare (`recordings/control`, cu ștergerea celor expirate);
- redarea cu `browser=1`, care face conversia FFmpeg;
- valori de tip listă sau obiect acolo unde Python dă `TypeError`;
- nume de dispozitiv cu \x1c–\x1f.

**Verificare:** 49 de scenarii noi în comparație (311 în total, toate identice). Sunt acoperite:
- control: live, cameră, armare cu sesiune, difuzor suportat sau nu, fără sursă, sursă veche, conflict, valori greșite;
- răspuns WebRTC: valid cu diacritice și emoji, sesiune inexistentă, ID, tip, SDP gol sau prea mare;
- puls vizitator și oprire (cu și fără difuzor);
- cod de asociere și asociere (valid, cod greșit, nume gol, număr, nume lung);
- redare (video, audio, `Range`, fișier lipsă, inexistentă, membru) și ștergere.

Se compară și tabelele Monitorului și fișierele înregistrărilor. Cu Flask oprit, redarea, codul de asociere și pulsul vizitatorului merg prin Rust.

Pe A70, verificarea s-a făcut doar cu cereri care nu pornesc camera:
- puls fals, răspuns la sesiune inexistentă, control invalid, înregistrare inexistentă: aceleași răspunsuri;
- redarea unei înregistrări reale, întreagă și cu `Range`: identică cu Python;
- starea Monitorului a rămas neschimbată (sursa armată, nicio sesiune).

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa5-*`.

## Rezultatele etapei 6a: biblioteca media

**Corecturi în Python (`app/media.py`):**
- `POST /api/media/uploads` folosea `user` înainte să-l definească (`cleanup_stale_uploads(user)` înainte de `user = ...`). Ruta răspundea mereu cu 500, deci încărcarea reluabilă a fișierelor mari nu funcționa deloc (jurnalul Gunicorn nu avea nicio cerere reușită).
- Interfața (`media.js`) trimite `owner_id` la toate rutele când administratorul lucrează în biblioteca altcuiva, dar doar `PUT .../uploads/<id>` îl citea. Acum toate rutele media folosesc `get_requested_media_user()`. Pentru un utilizator obișnuit comportamentul e același; un membru care trimite `owner_id` primește 403.

**În Rust (`server/src/media.rs`):**
- `GET /api/media`, adică lista (doar imagini, audio și video, sortate după data modificării, descrescător);
- `GET /api/media/<cale>`, adică redarea în flux, cu `Range`, `Content-Disposition: inline` sau `attachment` cu `?download=1`, cu aceleași antete ca `send_from_directory`;
- `DELETE /api/media/<cale>`;
- `POST /api/media` (încărcare simplă multipart, până la 100 MB, cu analiza din etapa 4c);
- încărcarea reluabilă:
  - `POST /api/media/uploads`: pornire sau reluare după nume, mărime și amprentă, cu verificarea spațiului liber (`statvfs`, rezervă de 512 MB) și curățarea încărcărilor vechi de 7 zile;
  - `PUT /api/media/uploads/<id>`: bucăți de cel mult 20 MB, cu `X-Upload-Offset`;
  - `POST /api/media/uploads/<id>/complete`.

Metadatele încărcării se scriu în formatul `json.dumps(..., ensure_ascii=False)` din Python, cu permisiuni 0600. Python și Rust pot continua fiecare încărcarea pornită de celălalt.

**Rămân la Python:**
- fișierele cu codificare (`.gz` și altele) redate fără descărcare, unde werkzeug adaugă `Content-Encoding`;
- nume cu `:` sau cu \x1c–\x1f;
- valori `owner_id` sau `X-Upload-Offset` în alte forme decât cifre;
- bucăți mai mari de 20 MB și fișiere JSON de încărcare care nu sunt obiecte.

**Verificare:** 51 de scenarii noi (362 în total, toate identice):
- listă (proprie, alt proprietar, membru cu `owner_id`, proprietar inexistent sau text);
- redare (descărcare, `Range`, diacritice, majuscule, nesuportat, lipsă, `.gz`, legătură, alt proprietar);
- ștergeri;
- 12 variante de pornire (nouă, reluată, alt proprietar, mărimi greșite, prea mare, fără amprentă, nume invalid, nesuportat, existent);
- 8 variante de bucăți și 3 de finalizare;
- încărcări simple.

Se compară și arborele `media/`, inclusiv conținutul fișierelor JSON și permisiunile, cu ID-urile aleatoare înlocuite cu `<id>`. Suita Python trece (162 de teste).

Pe A70: lista, redarea și `Range` sunt identice cu Python. Ciclul complet (pornire, reluare cu același ID, bucată, finalizare, ștergere) a mers prin Rust și n-a lăsat fișiere în urmă.

**Puncte de revenire:** `backups/manual/cloud-server.pre-etapa6a-*` și `media.py.pre-etapa6a-*`.

## Rezultatele etapei 6b: descărcări

`server/src/downloads.rs` servește, pentru administrator:
- `GET /api/downloads`: lista aria2 (`tellActive`, `tellWaiting`, `tellStopped`) și Transmission (`torrent_get`), cerută de pagina Descărcări la 2,5 s;
- `POST /api/downloads/<gid>/pause|resume` și `DELETE /api/downloads/<gid>` pentru aria2 (`tellStatus`, apoi `forceRemove` sau `removeDownloadResult`);
- `POST /api/downloads/transmission/<hash>/pause|resume` și `DELETE /api/downloads/transmission/<hash>`.

Clientul RPC urmează `urlopen`:
- orice cod HTTP în afara 2xx înseamnă „Download service is unavailable”. aria2 răspunde 400 la erori, deci și Python afișa acest mesaj;
- Transmission primește negocierea 409 cu `X-Transmission-Session-Id` (o reîncercare);
- mesajele de eroare sunt luate din `error.message` sau `error.data.error_string`;
- se acceptă răspunsuri `chunked`, iar timpul de așteptare e de 15 s.

Serializarea e cea din Python: numele descărcării, stările Transmission (inclusiv `seed-paused` și `error`) și `round(x, 1)` pentru progres. `START_TRANSMISSION` se citește din `autostart.conf`, fără să conteze literele mari sau mici, cu valoarea implicită `true`.

**Rămân în Python:**
- adăugarea unei descărcări din URL sau magnet (`POST /api/downloads`) și din fișier `.torrent`;
- pornirea și oprirea Transmission (`/api/downloads/transmission/service`, care rulează scriptul de servicii);
- răspunsuri RPC neașteptate la listă, de exemplu un rezultat care nu e listă sau valori pe care `int()` din Python le tratează altfel.

**Verificare:** testul de comparație pornește acum un aria2 și un Transmission false (`FakeRpc`), iar Python și Rust sunt îndreptate spre ele. Testul nu mai atinge serviciile reale, nici măcar pentru versiunile din pagina de stare. Pentru fiecare scenariu se compară răspunsul și lista apelurilor RPC (metodă și parametri).

Sunt 24 de scenarii noi (386 în total, toate identice):
- lista: normală, membru, aria2 oprit, Transmission oprit sau dezactivat, setare cu litere mici, fără secret aria2;
- aria2: pauză, reluare, ștergere activă sau terminată, ID necunoscut, eroare RPC, ID invalid sau cu majuscule, ruta `transmission/pause`;
- Transmission: pauză, reluare, ștergere, hash cu majuscule, hash invalid, eroare, serviciu oprit.

Memoria disponibilă a intrat între valorile variabile ale paginii de stare, fiindcă se poate schimba între cele două citiri.

Pe A70, lista reală (aria2 și Transmission conectate) e identică cu Python. Am mai verificat ID invalid, hash invalid și ștergere cu ID necunoscut, iar nicio descărcare reală nu a fost atinsă.

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa6b-*`.

## Rezultatele etapei 7a: mesaje private

`server/src/messages.rs` servește:
- `GET /api/messages/contacts` și `GET /api/messages/conversations/<id>` (cu `after_id`), pe care pagina Mesaje le cere la fiecare 3 s;
- `POST /api/messages/conversations/<id>` (trimitere).

`/api/messages/unread` și pagina `/messages` erau deja în Rust din etapa 2.

**Criptarea** e cea din `app/message_crypto.py`, iar mesajele existente se citesc fără conversie:
- `aes256ctr-hmacsha256:v1:` + base64url(0x01 ‖ nonce[16] ‖ AES-256-CTR ‖ HMAC-SHA256[32]);
- cheile de criptare și de autentificare sunt HMAC-SHA256 din `message-encryption-key`, cu etichetele v1;
- contorul CTR e nonce-ul văzut ca întreg big-endian pe 128 de biți, ca `pyaes.Counter` (crate-urile `aes` și `ctr`, `Ctr128BE`);
- semnătura se verifică în timp constant, iar mesajele vechi necriptate trec neschimbate.

Testul unitar `python_vector` decriptează un mesaj criptat chiar de Python (`server/tests/python-message.txt`).

**Aceleași reguli:**
- ultimul mesaj din contacte e tăiat la 157 de caractere plus „...” peste 160;
- conversația marchează ca citite mesajele primite și întoarce ultimele 100;
- trimiterea respinge mesajele goale, cele de peste 2000 de caractere și pe cele care nu sunt text, ca și trimiterea către sine sau către un utilizator inactiv, cu aceleași mesaje de eroare.

Un mesaj care nu poate fi decriptat anulează tranzacția și trimite cererea la Python, care răspunde la fel ca înainte (500). La fel ajung la Python cheia lipsă (Python ar crea-o), `after_id` în altă formă decât cifre și textele cu \x1c–\x1f.

**Verificare:**
- 25 de scenarii noi în comparație (411 în total, toate identice). Conținutul mesajelor din bază e comparat după decriptarea cu Python, deci mesajele scrise de Rust sunt citite corect de Python. Sunt acoperite:
  - contacte (cu mesaj vechi necriptat, cu mesaj lung, cu mesaj corupt);
  - conversație (după ID, ID text, cu sine, inactiv, inexistentă, mesaj vechi, mesaj corupt);
  - trimitere (diacritice și emoji, goală, 2000 sau 2001 de caractere, număr, fără conținut, către sine, inactiv, inexistent, corp text).
- `tests/verify_messages_copy.py` rulează Rust pe o copie a datelor reale și compară decriptarea cu Python, afișând doar numere: toate cele 3 mesaje reale (5 verificări din ambele direcții) sunt identice.
- Pe A70, contactele celor 3 utilizatori sunt identice cu Python. Conversațiile reale n-au fost deschise, ca să nu fie marcate ca citite.

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa7a-*`.

## Rezultatele etapei 7b: verificări web

**În Rust (`server/src/watchers.rs`):** `GET /api/watchers`, `PATCH /api/watchers/<id>/enabled` și `DELETE /api/watchers/<id>`, cu aceleași răspunsuri ca Python.

**Rămân în Python:**
- crearea și editarea (`validate_public_url` verifică adresa prin DNS și blochează adresele locale);
- verificarea unei pagini (`fetch_page` + `normalize_page_content`). Textul vizibil e extras cu `html.parser` din Python, iar hash-ul lui decide „pagină modificată”. O reproducere în Rust care diferă chiar și cu un spațiu ar declanșa alerte false la trecere, deci verificarea rămâne în Python până când va exista un test de echivalență pe pagini reale.

**Pornirea verificărilor:** până acum watchdog-ul pornea `python -m app.web_watchers check-due` la fiecare 5 minute, chiar dacă nu exista nicio urmărire. Acum agentul Rust numără o dată la 5 minute urmăririle scadente, cu aceeași condiție ca `list_due_web_watchers`. Python pornește doar dacă există cel puțin una, cu același zăvor `runtime/web-watchers.lock`, eliberat automat dacă e mai vechi de 30 de minute. Scriptul de servicii păstrează pornirea veche doar ca rezervă, când agentul nu raportează (`rust_agent_is_fresh`). Pe A70 nu există nicio urmărire, deci această pornire periodică a lui Python a dispărut complet.

**Verificare:**
- 9 scenarii noi (420 în total, toate identice): listă goală, listă cu ordine după dată și ID, membru, activare, dezactivare, stare text, activare inexistentă, ștergere, ștergere inexistentă;
- suita Python trece (162 de teste);
- pe A70, lista e identică cu Python, iar ștergerea unei urmăriri inexistente dă 404.

**Puncte de revenire:** `backups/manual/cloud-server.pre-etapa7b-*` și `cloud-services.sh.pre-etapa7b-*`.

## Rezultatele etapei 7c: AI

`server/src/ai.rs` servește:
- `GET /api/ai/history` (ultimele 100 de mesaje) și `DELETE /api/ai/history`;
- `POST /api/ai/chat`, doar când llama-server rulează deja și `/health` răspunde `ok`.

Altfel, cererea merge la Python înainte de orice scriere, iar Python pornește modelul (`start_selected_model`). Pornirea, schimbarea (`POST /api/ai/model`) și oprirea la inactivitate rămân în Python. `/api/ai/status` era deja în Rust din etapa 2b.

**Chatul** urmează `ai_chat`:
- validează mesajul (text, gol, peste 2000 de caractere);
- scrie `ai/last-activity` atomic, cu permisiuni 0600, și salvează mesajul utilizatorului;
- trimite modelului instrucțiunea de sistem (`server/src/ai_system_message.txt`, extrasă exact din `app/ai.py`) și ultimele 10 mesaje, cu aceiași parametri (`temperature` 0.2, `top_p` 0.8, `top_k` 20, `repeat_penalty` 1.05, `max_tokens` 256);
- salvează răspunsul și întoarce `usage`.

Erorile au aceleași mesaje: „AI service returned HTTP N”, „AI service is unavailable”, `'choices'`, „list index out of range”.

Rust așteaptă modelul până la 300 s fără să țină ocupat unul dintre cele 4 fire Gunicorn. Înainte, două sau trei conversații lungi puteau bloca restul serverului Python.

Portul llama (`CLOUD_RUST_LLAMA_PORT`, implicit 8081) poate fi schimbat doar pentru teste. Detectarea procesului (`llama_pids`) și verificarea `/health` folosesc același port.

**Diferență cunoscută:** dacă modelul întoarce un răspuns gol, Python dă o eroare 500 cu pagină HTML, iar Rust dă 500 cu JSON. În ambele cazuri mesajul utilizatorului rămâne salvat.

**Verificare:** testul de comparație pornește un llama-server fals (un proces cu numele potrivit în linia de comandă, plus `/health` și `/v1/chat/completions` în `FakeRpc`). Python e îndreptat spre el prin `ai_runtime.get_server_pids` și URL-uri. Pentru fiecare scenariu se compară răspunsul, tabela `ai_messages`, fișierul `last-activity` și cererea trimisă modelului (model, mesaje, parametri).

Sunt 15 scenarii noi (435 în total, toate identice):
- istoric gol, istoric și istoricul membrului, ștergere;
- chat cu diacritice și emoji, chat cu istoric lung (doar ultimele 10 mesaje trimise);
- mesaj gol, prea lung, număr;
- eroare HTTP, fără `choices`, listă goală;
- membru, fără sesiune, stare.

Cu Flask oprit, istoricul și chatul răspund prin Rust.

Pe A70, istoricul celor 3 utilizatori și starea AI sunt identice cu Python. Chatul nu a fost încercat live: modelul era oprit, iar cererea l-ar fi pornit.

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa7c-*`.

## Rezultatele etapei 7d: backup și migrare (citire)

`server/src/admin_archives.rs` servește, pentru administrator:
- `GET /api/admin/backups`: lista backup-urilor din `backups/`, cu `manifest.json` citit din fiecare arhivă `.tar.gz` (`flate2` + `tar`). Ca `tarfile.getmember`, contează ultimul membru cu acest nume;
- `GET /api/admin/migrations`: lista arhivelor din `~/cloud-in-buzunar-migrations`, cu checksumul din `.sha256`;
- `GET /api/admin/migrations/<nume>/download` și `/checksum`: descărcare în flux, cu `Range` și aceleași antete ca `send_file`, plus `Cache-Control: no-store`. O arhivă de până la 8 GB nu mai ține ocupat un fir Gunicorn.

**Rămân în Python:** verificarea și restaurarea backup-urilor, exportul, importul și restaurarea migrărilor. Acestea rulează `scripts/cloud-migrate.py`, înlocuiesc baza de date, opresc watchdog-ul și repornesc Gunicorn.

**Eroare veche în Python, păstrată ca atare:** dacă în `backups/` există o arhivă gzip coruptă, `get_backup_records` ridică `EOFError`, pe care codul nu o prinde, și toată lista dă 500. Rust trimite la Python orice arhivă care nu poate fi citită, ca rezultatul să fie identic. Arhivele valide, inclusiv cele cu manifest lipsă, director sau JSON invalid (marcate `manifest_invalid`), sunt servite de Rust. Corectarea erorii (`manifest_invalid` și pentru arhive corupte) poate fi făcută la etapa 8.

**Verificare:** 14 scenarii noi (449 în total, toate identice):
- backup: listă (manifest valid, manifest dublat, JSON invalid, manifest lipsă, manifest-director, checksum), membru, arhivă coruptă;
- migrări: listă (checksum valid, checksum pentru alt nume, legătură simbolică, nume invalid), descărcare, `Range`, checksum, checksum lipsă, legătură, nume invalid, arhivă lipsă, membru.

Cu Flask oprit, lista backup-urilor și descărcarea migrării răspund prin Rust.

Pe A70, cu arhivele reale (3 backup-uri de ~24 MB și o migrare), listele, descărcarea și checksumul sunt identice cu Python.

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa7d-*`.

## Planul etapei 8: Python scos complet

Decizie din 20 decembrie 2026: Python se scoate complet, nu rămâne nici ca rezervă. Sub-etapele, în ordinea riscului:

| # | Conținut |
|---|---|
| 8a | Crearea și actualizarea bazei de date și cheile (`flask-secret-key`, `message-encryption-key`) în Rust |
| 8b | Pagina de stare: resurse pe procese, centrul de energie (limita de încărcare, politica), controlul serviciilor, alertele (verificare, setări, test) |
| 8c | Adăugarea descărcărilor (URL, magnet, .torrent), pornirea și oprirea Transmission, gestionarea modelului AI (pornire, schimbare, oprire la inactivitate) |
| 8d | Înregistrările Monitor: lista, trimiterea de către APK, analiza vorbirii, setările de înregistrare, conversia FFmpeg pentru browser |
| 8e | Verificarea paginilor web: descărcare sigură (DNS public, redirecționări), textul vizibil din HTML, crearea și editarea urmăririlor |
| 8f | Backup și migrare: crearea backup-ului zilnic, verificarea și restaurarea; exportul, importul și restaurarea migrărilor (`cloud-migrate.py`) |
| 8g | Fără rezervă: Rust tratează singur cazurile trimise acum la Python, paginile și fișierele statice; Gunicorn și `.venv` dispar din scripturi; codul Python e șters; documentația și unirea în `main` |

Fiecare sub-etapă păstrează regula de până acum: comparație cu Python pe date de test, punct de revenire, instalare și verificare pe A70. Până la 8g, Python rămâne pornit pentru ce nu a fost încă mutat.

## Rezultatele etapei 8a: baza de date

**`server/src/db_init.rs`** face, la fiecare pornire a serverului Rust (și cu `cloud-server init-database`), ce face `initialize_database()`:
- creează tabelele și indexurile;
- actualizează bazele vechi: tabela `private_messages` cu limita veche de 2000 de caractere, criptarea mesajelor necriptate, coloanele lipsă din `monitor_sources`, `monitor_recording_settings` și `monitor_recordings`, retenția veche `(24, 48)`;
- adaugă rândurile implicite din `monitor_recording_settings` și `system_alert_settings`;
- resetează analizele de vorbire rămase în `processing`.

Totul rulează într-o singură tranzacție, deci o actualizare întreruptă nu lasă baza la jumătate.

Textul SQL vine din `server/src/schema_sql.rs`, generat din constantele și instrucțiunile `ALTER TABLE` din `app/database.py`, deci `sqlite_master` e identic cu cel creat de Python.

Cheile: `flask-secret-key` (64 de caractere hexazecimale, 0600) e creată dacă lipsește, ca în `app/main.py`. `message-encryption-key` e creată exclusiv, doar când trebuie criptate mesaje vechi, ca în `load_master_key`.

**Verificare (`tests/compare_schema.py`):** 8 verificări, toate identice:
- bază nouă creată de Python față de una creată de Rust: schemă, date inițiale, cheia sesiunii;
- a doua rulare nu schimbă nimic;
- bază în format vechi (mesaje necriptate cu limita veche, coloane lipsă, retenție veche) actualizată de fiecare: schemă și date, cu mesajele decriptate, plus cheia mesajelor;
- copia bazei reale rămâne neschimbată.

Comparația completă (449 de scenarii) rămâne identică. Pe A70, amprenta `sqlite_master` e aceeași înainte și după pornirea noului server.

**Puncte de revenire:** `backups/manual/cloud-server.pre-etapa8a-*` și `cloud-in-buzunar.pre-etapa8a-*.sqlite3`.

## Pagini doar pentru utilizatorii autentificați (20 decembrie 2026)

La cererea proprietarului, cine nu e logat nu mai vede ce poate serverul:
- paginile `/`, `/ai`, `/downloads`, `/media`, `/monitor`, `/monitor/source`, `/watchers`, `/status` și `/messages` arată, fără sesiune validă, doar formularul neutru `app/templates/login.html` (titlu „Autentificare”, fără numele serviciului sau al funcțiilor). Răspunsul are `Cache-Control: private, no-store` și `Vary: Cookie`; după login, pagina se reîncarcă și apare cea reală;
- `/static/*` (JavaScript și CSS, care descriu funcțiile) răspunde 404 fără sesiune;
- `/api/health` și `/api/live` spun din afară (prin Caddy, cu `X-Forwarded-For`) doar `{"status": "online"}`. Scripturile locale (`127.0.0.1:8082`) primesc în continuare `service` și `runtime`.

Rămân publice linkurile `/s/<token>`, autentificarea și cererile de cont. Comparația are 27 de verificări noi pentru pagini, fișiere statice și `/api/live` (476 în total, toate identice). Pe A70, verificat prin Caddy: `/`, `/status` și `/monitor` arată doar „Autentificare”, `/static/js/app.js` dă 404, iar `/api/health` dă `{"status":"online"}`.

**Aplicația Android 1.0.14 (cod scris, încă neconstruit):** când serverul are o adresă Tailscale (100.64.0.0/10, `*.ts.net`) și Tailscale e oprit, sau o adresă din rețeaua de acasă și telefonul nu e pe Wi-Fi sau VPN, verificările se pun pe pauză. Nu se mai numără eșecuri și nu mai apar alerte „server indisponibil” (`ServerReachability.java`, cu test). APK-ul se construiește când modificarea ajunge în `main`, prin GitHub Actions, sau local.

## Rezultatele etapei 8b-1: scrierile din pagina de stare

`server/src/status_admin.rs` servește, pentru administrator:
- `POST /api/system/alerts/settings`, cu aceeași validare și aceleași mesaje ca `validate_alert_settings`. Python parcurge câmpurile booleene ca mulțime, în ordine aleatorie: cu mai multe câmpuri booleene greșite deodată, mesajul diferă de la o rulare la alta, deci cazul rămâne la Python;
- `POST /api/system/alerts/test`;
- `POST /api/system/resources/services/<ai|aria2|transmission>` și `POST /api/downloads/transmission/service`, ca `set_managed_service_enabled` și `set_transmission_enabled`: scriu `autostart.conf` atomic, cu permisiuni 0600, rulează `scripts/cloud-services.sh <serviciu>-start|stop` cu aceleași limite de timp și revin la setarea veche dacă pornirea eșuează;
- `POST /api/system/power/policy`, ca `save_thermal_policy`, cu `thermal-policy.json` scris cu cheile în ordinea din `DEFAULT_POLICY`.

Testul de comparație înlocuiește scriptul de servicii cu unul fals (`CLOUD_RUST_SERVICE_MANAGER` pentru Rust, `service_control.SERVICE_MANAGER` pentru Python), care notează comenzile și poate simula eșecul. Serviciile reale nu sunt atinse. Sunt 29 de scenarii noi (504 în total, toate identice). Se compară răspunsul, `autostart.conf`, `thermal-policy.json` (text și permisiuni), comenzile rulate și tabelele alertelor.

**Rămân pentru 8b-2:** `GET /api/system/resources`, `GET /api/system/power`, `POST /api/system/power/charge-limit` și `POST /api/system/alerts/check`, care au nevoie de citirile complete ale senzorilor și proceselor.

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa8b1-*`.

## Rezultatele etapei 8b-2: resurse, energie, limita de încărcare, verificarea alertelor

`server/src/sensors.rs` citește senzorii cu aceeași comandă root ca `build_root_monitor_command`, generată din Python: CPU, GPU Adreno, `dumpsys cpuinfo`, baterie (`sensors_battery.sh`, extrasă din `device_power.py`), zone termice, `dumpsys thermalservice`. Câmpurile și rotunjirile sunt aceleași ca în `collect_resource_usage`, `collect_battery_health`, `collect_thermal_status` și `collect_power_snapshot`. Numărul de nuclee vine din `sysconf(_SC_NPROCESSORS_ONLN)`, ca `os.cpu_count()` (8 pe A70), nu din `available_parallelism`, care vede doar cele 6 permise procesului.

Rute noi în `status_admin.rs`, pentru administrator:
- `GET /api/system/resources` (procese, memorie, stocare, rețea, GPU, procesele Android, servicii);
- `GET /api/system/power` (baterie, temperaturi, `policy`, `guardian`);
- `POST /api/system/power/charge-limit`, ca `apply_charge_limit` și `save_thermal_policy`. Pe A70 kernelul nu expune o limită (ACC face asta), deci ruta răspunde 409, ca Python;
- `POST /api/system/alerts/check`: evaluare imediată cu agentul Rust (`agent::check_now`, aceleași condiții ca `build_alert_conditions`) și evenimentele complete (`id`, `event_type`, câmpurile condiției).

**Verificare:**
- `tests/compare_sensors.py` pornește un server Rust separat pe datele reale (doar citiri) și îl compară cu Python. Compară structura completă a răspunsurilor și câmpurile stabile: nuclee, memorie și stocare totale, GPU, servicii, procesele cunoscute, baterie (tehnologie, sănătate, capacități, limită, ACC), senzori, protecție, guardian. Rezultat: identic în două rulări consecutive;
- comparația completă rămâne identică (504);
- pe A70: limita de încărcare dă 409 la ambele servere, iar verificarea alertelor are aceleași chei și aceleași alerte active.

**Punct de revenire:** `backups/manual/cloud-server.pre-etapa8b2-*`.

## Rezultatele etapei 8c: adăugarea descărcărilor și modelul AI

**Mutat în Rust:**
- `POST /api/downloads`: link HTTP/HTTPS spre aria2 (`aria2.addUri`, cu aceleași opțiuni) și link magnet spre Transmission (`torrent_add`), cu aceeași validare a linkului, a destinației și a proprietarului ca Python.
- `POST /api/downloads/torrent`: încărcarea unui fișier `.torrent` (corp multipart citit pe disc, maxim 10 MB, trimis la Transmission ca `metainfo`).
- `POST /api/ai/model`: schimbarea modelului rapid/calitate, cu oprirea modelului vechi și revenirea la el dacă cel nou nu pornește.
- Chatul AI pornește acum singur modelul oprit, ca Python (înainte trecea la Python în cazul ăsta).
- `cloud-server ai start|stop|status|idle-check|switch MOD` înlocuiește `python -m app.ai_runtime`. Scriptul de servicii îl folosește prin funcția `ai_runtime`, iar Python rămâne rezervă doar dacă binarul Rust lipsește.

**Pornirea și oprirea Transmission** erau deja în Rust din 8b-1.

**Rămâne la Python (rezervă):** cererile cu formă neobișnuită (multipart ciudat, URL cu caractere non-ASCII sau paranteze, câmpuri de tip listă sau obiect) și schimbarea modelului când lipsește dosarul `ai/`.

**Verificare:**
- comparația iese identică, 534 de scenarii (30 noi). Serverele aria2, Transmission și llama sunt false în test, iar apelurile RPC trimise de cele două servere sunt comparate între ele;
- testele Rust (35) și Python (162) trec;
- pe A70, cererile fără login primesc 401, iar `cloud-server ai status` dă aceeași stare ca Python. N-a fost pornită nicio descărcare reală și niciun model.

## Rezultatele etapei 8d: înregistrările Monitor

**Mutat în Rust (`server/src/recordings.rs`):**
- `GET /api/monitor/recordings`: lista, cu ștergerea înregistrărilor mai vechi decât perioada de păstrare;
- `POST /api/monitor/recordings`: încărcarea de pe telefon, cu sesiune de administrator sau cu tokenul `Bearer` al dispozitivului. Corpul se scrie pe disc, la fel ca la fișiere, și sunt acceptate și părțile multipart cu `Content-Length` (OkHttp pe Android);
- `POST /api/monitor/recordings/control`: setările de înregistrare (mod, păstrare, cameră), cu armarea sursei;
- `POST /api/monitor/recordings/<id>/speech/reanalyze`;
- analiza vorbirii în fundal: aceeași comandă FFmpeg `silencedetect` și aceleași reguli ca `speech_activity.py`, câte o analiză odată;
- redarea `?browser=1`: conversia audio în WebM/Opus cu FFmpeg, păstrată în `monitor-browser-audio/`.

**Rămâne la Python (rezervă):** utilizator fără drept de administrator, sesiune a unui utilizator șters sau dezactivat, cereri multipart neobișnuite, marcaje de timp care nu sunt cifre simple.

**Verificare:**
- comparația iese identică, 587 de scenarii (53 noi), inclusiv o conversie audio reală cu FFmpeg, verificată separat pentru fiecare server;
- testele Rust (36) și Python (162) trec;
- pe A70, încărcarea fără token și cea cu token greșit primesc 401. Cele 461 de înregistrări existente au rămas neatinse.

## Rezultatele etapei 8e: verificarea paginilor web

**Mutat în Rust:**
- `POST /api/watchers` și `PUT /api/watchers/<id>`: crearea și editarea, cu aceeași validare a adresei ca `validate_public_url` (schemă, autentificare, localhost, port, DNS și regulile `ipaddress.is_global` din Python 3.14);
- `POST /api/watchers/<id>/check` și verificările programate făcute de agent (`watchers::run_due`): aceleași stări, alerte și calcule de hash ca `check_web_watcher`;
- `html_text.rs`: port al `html.parser` din Python 3.14 (tag-uri, comentarii, `script`/`style` ca text brut, `title`/`textarea` cu entități, `plaintext`), plus `html.unescape` și `\s+`. Tabelele (entități HTML5, casefold, spații Unicode) sunt generate din Python de `tests/generate_html_tables.py`;
- `watch_fetch.rs`: descărcarea cu `curl`, fără redirecționări automate. Fiecare redirecționare e validată ca în `SafeRedirectHandler` (aceleași mesaje, limita de 10 redirecționări, fiecare adresă de maximum 4 ori), iar conexiunea merge doar la adresele publice deja verificate (`--resolve`).

**Rămâne la Python (rezervă):** adresele cu caractere non-ASCII, IPv6 între paranteze, zonă `%` sau etichete DNS goale. Pentru ele agentul pornește `python -m app.web_watchers check-due`.

**Verificare:**
- `tests/compare_html_text.py`: textul vizibil e identic cu Python în 4025 de cazuri din 4025 (cazuri scrise de mână, 4000 de fragmente aleatoare și 5 pagini reale, inclusiv o pagină Wikipedia de aproape 1 MB);
- comparația iese identică, 630 de scenarii (43 noi), inclusiv verificări reale ale example.com (conținut prezent și absent) și o redirecționare reală http://python.org → https://www.python.org;
- testele Rust (38) și Python (162) trec;
- pe A70 nu există nicio urmărire salvată, deci trecerea la Rust nu poate produce alerte false.

## Rezultatele etapei 8f: backup și migrare

**Mutat în Rust:**
- `backup.rs`, ca app/backup.py:
  - crearea: instantaneu SQLite prin API-ul de backup, manifest, cheia mesajelor, fișierele încărcate și păstrarea ultimelor N backup-uri;
  - verificarea: SHA-256, căile din arhivă, `PRAGMA integrity_check`, tabela de utilizatori, cheia de 32 de octeți;
  - restaurarea: backup de siguranță înainte, același zăvor `runtime/backup-restore.lock` ca Python și refacerea stării anterioare dacă restaurarea eșuează.
- `migrate.rs`, ca scripts/cloud-migrate.py: exportul portabil (backup, configurație și, la cerere, modele, media și înregistrări), verificarea după manifest și importul, cu arhivă de siguranță înainte.
- Rutele `POST /api/admin/backups/<nume>/verify|restore`, `POST /api/admin/migrations`, `POST /api/admin/migrations/imports` (arhive de până la 8 GB) și `POST /api/admin/migrations/<nume>/restore`.
- Comenzile `cloud-server backup create|list|verify|restore` și `cloud-server migrate export|verify|import`. Scriptul de servicii folosește `cloud-server backup create` pentru backup-ul zilnic, cu Python ca rezervă dacă binarul lipsește.
- `migration-restart` repornește acum și serverul Rust, ca să recitească cheia sesiunilor venită din migrare.

**Rămâne la Python (rezervă):** arhivele corupte după primul membru (în Python ajung la 500), manifestele cu NaN/Infinity și numele non-ASCII.

**Verificare:**
- `tests/compare_backup.py`, în directoare HOME temporare:
  - crearea (structura arhivei, manifestul, baza, permisiunile, păstrarea);
  - verificarea încrucișată (backup Python verificat de Rust și invers), plus 20 de arhive stricate;
  - restaurarea încrucișată, cu starea finală comparată (baza, fișierele, cheia, configurația);
  - exportul cu și fără conținut opțional, verificarea și 15 arhive de migrare stricate;
  - importul încrucișat.
  
  Totul iese identic cu Python.
- Comparația web iese identică, 659 de scenarii (29 noi), inclusiv o restaurare reală și un import real în mediul de test.
- Testele Rust (40) și Python (162) trec.
- Pe A70, cel mai recent backup real și arhiva de migrare reală dau același rezultat la verificare în Rust și în Python. Nu s-a restaurat nimic pe datele reale.

## Rezultatele etapei 8g: serverul rulează fără Python

**Cum s-a ajuns aici:**
- **Jurnal de rezervă** (`logs/python-fallback.log`): ce mai ajungea la Python în producție. Doar metoda, primele segmente din cale și codul. A arătat că aplicația Android trimite înregistrările „chunked”, fără `Content-Length`. Rust le acceptă acum.
- **Modul fără Python** (`CLOUD_RUST_STANDALONE=true`): cererile pe care niciun modul nu le tratează primesc răspunsul din `fallback.rs`:
  - autorizarea: 401, 403 și golirea sesiunii, după decoratorul fiecărei rute;
  - 404 și 405 ca werkzeug;
  - mesajele pentru corpuri care nu sunt JSON;
  - 500 unde Python ridica o excepție.

  Tabelul rutelor (`flask_routes.rs`) e generat din `app.url_map` de `tests/generate_flask_routes.py`.
- **Comparația în modul fără Python** (`COMPARE_RUST_STANDALONE=1`) a găsit 95 de cazuri tratate încă doar de Python. Toate au fost portate:
  - `multipart.rs`: parserul werkzeug (LF, `%22`, `filename*`, formular gol la corp malformat);
  - `urlsplit.rs`: `urllib.parse.urlsplit` cu erorile IPv6/NFKC, plus IDNA/Punycode pentru domenii non-ASCII;
  - căile din seif: `os.path.realpath` (legături, `..`, componente inexistente);
  - descărcările: `Range`, 416 cu `Content-Range`, 304/412 condiționale, fișier gol;
  - mesajele exacte ale lui `int()` și `float()` din Python;
  - liniile linkurilor publice: descărcarea se numără înainte de verificarea fișierului;
  - restul cazurilor 500.
- **Scripturile** au comutatorul `PYTHON_API=false` (în `autostart.conf`):
  - Gunicorn nu mai pornește;
  - Rust pornește în modul fără Python;
  - baza se inițializează cu `cloud-server init-database`;
  - gardianul urmărește doar Rust.

  `configure-https.sh --rust-only` scrie Caddy doar spre Rust.
- **Jurnalul cazurilor neacoperite:** în modul fără Python, orice cerere care ar primi „Cererea nu poate fi procesată.” e notată în același jurnal.

**Verificare:**
- comparația iese identică în ambele moduri, 659 de scenarii din 659: cu Python în spate și cu Rust singur;
- testele Rust (44) și Python (162) trec.

**Pe A70 (20 decembrie 2026):**
- `PYTHON_API=false` e activ: zero procese Python, Gunicorn oprit, portul 8080 închis, Caddy doar spre `127.0.0.1:8082`;
- serverul Rust folosește ~10 MB de RAM;
- prin Caddy răspund corect pagina de login, verificarea de sănătate, 401 pe `/api/auth/me` și 404 pe căile inexistente.

**Revenire:** `PYTHON_API=true` în `autostart.conf`, apoi `cloud-services.sh rust-start` și `web-restart`. Backup-urile `*.pre-etapa8g-*` conțin binarul, scripturile, Caddyfile și `autostart.conf`.

**Codul Python rămâne în repo** ca implementare de referință pentru testele diferențiale. Producția nu îl mai folosește.

## După migrare: interfața în engleză și honeypot-ul (decembrie 2026)

**Interfața în engleză.** Paginile, scripturile și mesajele serverului sunt în engleză. Rust și Python au fost traduse din același dicționar, deci testele diferențiale rămân valabile. Alertele și mesajele salvate înainte rămân în română, la fel ca aplicația Android, scripturile shell și instrucțiunile modelului AI (care răspunde în română).

**Honeypot** (`server/src/honeypot.rs`):
- **Pagini-momeală:** `/.env`, `/.git/…`, `/wp-login.php`, `/phpmyadmin`, `/cgi-bin/…` și altele. Un test verifică automat că nicio rută reală nu se potrivește.
- **Cont-momeală:** `/.env` conține utilizatorul `svc_backup` și o parolă aleatorie (`honeypot-canary` din directorul de date). Contul nu există. Folosirea lui la autentificare dă o alertă critică.
- **Porturi-momeală:** SSH fals pe 2222 și Telnet fals pe 2323, doar IPv4.
- **Limite:** 16 vizitatori simultan, 120 de evenimente pe minut, 5000 păstrate, o alertă la 6 ore pentru fiecare adresă și cel mult 6 pe oră. Parolele tastate nu se salvează. Nimeni nu e blocat automat.
- **Date:** `honeypot.sqlite3`, separat de baza principală. Panoul e pe pagina Status, iar API-ul este `GET /api/system/honeypot` (doar administrator).
- **Oprire:** `HONEYPOT=false` în `autostart.conf`; `HONEYPOT_PORTS=` (gol) oprește doar porturile. Apoi `cloud-services.sh rust-start` după oprirea serverului Rust.

**Reparate cu această ocazie, în modul fără Python:**
- un cont nou, fără dosar propriu, primea 400 la `/api/files`; dosarul se creează acum la prima folosire;
- pagina de stare răspundea 400 dacă lipsea o singură citire (de exemplu bateria, imediat după pornire); acum doar cardul respectiv arată problema.
