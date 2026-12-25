//! Vocea umană din înregistrări (doar Rust): detectorul Silero și transcrierea Whisper, ambele
//! rulate pe telefon prin whisper.cpp (`scripts/install-speech.sh`). Fără ele rămâne detecția
//! veche după volum, ca în Python.
//!
//! La fiecare înregistrare nouă: detectorul găsește momentele cu voce (secunde de calcul), apoi
//! se trimite cel mult o alertă codată pe oră. Textul se scrie separat, în fundal, cu prioritate
//! mică, bucată cu bucată și numai cât telefonul e rece.

use crate::backup::TempDir;
use crate::files::{blocking, isoformat, open};
use chrono::{DateTime, Duration as Span, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

const RATE: f64 = 16_000.0;
/// O voce reală ține mai mult; sub o secundă în total rămân de obicei clicuri și tonuri.
const MIN_VOICE_SECONDS: f64 = 1.0;
const MIN_SEGMENT_SECONDS: f64 = 0.5;
const NEAR_VOICE: f64 = 2.0;
const MAX_SEGMENTS: usize = 300;
const ALERT_PAUSE_MINUTES: i64 = 60;
const ALERT_FRESH_MINUTES: i64 = 30;
const ALERT_KEY: &str = "monitor:voice";
/// Pauzele scurte rămân în aceeași replică: o bucată de o secundă costă cât una de nouă.
const JOIN_GAP: f64 = 3.0;
const CLIP_SECONDS: f64 = 14.0;
const MARGIN: f64 = 0.3;
const TAIL: f64 = 0.5;
const MAX_TEXT_SECONDS: f64 = 240.0;
const BATCH: usize = 3;
/// După atâtea replici fără niciuna înțeleasă se renunță la restul înregistrării.
const HOPELESS: usize = 6;
const WARM: f64 = 37.0;
/// Agentul oprește descărcările la 80 °C pe procesor; textul așteaptă mult mai devreme.
const HOT_CPU: f64 = 72.0;
const CONFIDENT: f64 = 0.5;
/// Cu mai multe înregistrări la rând se folosesc două nuclee, altfel unul: telefonul rămâne rece,
/// iar textul tot ajunge din urmă după o seară cu multă vorbă.
const BEHIND: i64 = 3;
/// Pe un singur nucleu mic, o replică de 14 secunde ia un minut și jumătate; loc și pentru mai rău.
const SECONDS_PER_CLIP: u64 = 300;

const TABLE: &str = "CREATE TABLE IF NOT EXISTS monitor_transcripts (
    recording_id INTEGER PRIMARY KEY REFERENCES monitor_recordings(id) ON DELETE CASCADE,
    status TEXT NOT NULL CHECK (status IN ('pending', 'processing', 'complete', 'failed')),
    voices_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
)";

/// Texte pe care Whisper le inventează din zgomot; vin din subtitrările cu care a fost antrenat.
const INVENTED: [&str; 8] =
    ["vizionare", "subtitr", "abonați", "abonaţi", "nu uitați să", "thanks for watching", "amara.org", "like și"];

pub(crate) fn folder(data: &Path) -> PathBuf {
    data.join("models").join("speech")
}

pub(crate) fn installed(data: &Path) -> bool {
    let folder = folder(data);
    folder.join("whisper-vad").is_file() && folder.join("vad.bin").is_file()
}

fn can_write(data: &Path) -> bool {
    let folder = folder(data);
    folder.join("whisper-cli").is_file() && folder.join("small.bin").is_file()
}

// ------------------------------------------------------------------ detecția

/// `Speech segment 0: start = 2035.00, end = 2086.00`, în sutimi de secundă.
fn parse_segments(output: &str, duration: f64) -> Vec<(f64, f64)> {
    let mut found = Vec::new();
    for line in output.lines().filter(|l| l.starts_with("Speech segment")) {
        let number = |name: &str| -> Option<f64> {
            let rest = &line[line.find(name)? + name.len()..];
            rest.split(',').next()?.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v / 100.0)
        };
        let (Some(start), Some(end)) = (number("start = "), number("end = ")) else { continue };
        let (start, end) = (start.max(0.0), if duration > 0.0 { end.min(duration) } else { end });
        if end > start {
            found.push((start, end));
        }
    }
    // Un sunet scurt contează doar lângă o voce: „Bună ziua” de dinaintea unei fraze, nu un clic.
    let long = |(a, b): &(f64, f64)| b - a >= MIN_SEGMENT_SECONDS;
    let voices: Vec<(f64, f64)> = found.iter().copied().filter(long).collect();
    found.retain(|s| long(s) || voices.iter().any(|v| s.0 - v.1 <= NEAR_VOICE && v.0 - s.1 <= NEAR_VOICE));
    if found.iter().map(|(a, b)| b - a).sum::<f64>() < MIN_VOICE_SECONDS {
        return Vec::new();
    }
    found.truncate(MAX_SEGMENTS);
    found
}

/// Nucleele mici (cu frecvența maximă cea mai mică), dacă procesorul are două feluri. Pe ele
/// calculul lung ține procesorul la ~65 °C; pe cele mari, măsurat pe A70, la 85 °C.
fn small_cores(speeds: &[(usize, u64)]) -> Vec<usize> {
    let slowest = speeds.iter().map(|(_, speed)| *speed).min().unwrap_or(0);
    let small: Vec<usize> = speeds.iter().filter(|(_, speed)| *speed == slowest).map(|(core, _)| *core).collect();
    if small.len() < speeds.len() && small.len() >= 2 { small } else { Vec::new() }
}

fn core_speeds() -> Vec<(usize, u64)> {
    (0..64)
        .filter_map(|core| {
            let path = format!("/sys/devices/system/cpu/cpu{core}/cpufreq/cpuinfo_max_freq");
            Some((core, std::fs::read_to_string(path).ok()?.trim().parse().ok()?))
        })
        .collect()
}

/// Cel mai cald nucleu, citit direct; `None` unde sistemul nu îl arată.
fn cpu_temperature() -> Option<f64> {
    let mut highest: Option<f64> = None;
    for zone in std::fs::read_dir("/sys/class/thermal").ok()?.flatten() {
        let read = |name: &str| std::fs::read_to_string(zone.path().join(name)).ok();
        if !read("type").is_some_and(|kind| kind.starts_with("cpu") && kind.trim_end().ends_with("usr")) {
            continue;
        }
        if let Some(degrees) = read("temp").and_then(|t| t.trim().parse::<f64>().ok()).map(|t| t / 1000.0) {
            highest = Some(highest.map_or(degrees, |h| h.max(degrees)));
        }
    }
    highest
}

/// Programele de calcul rulează cu prioritate mică: serverul și înregistrarea au întâietate.
pub(crate) fn quiet(program: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("nice");
    command.args(["-n", "15"]).arg(program).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    static SMALL: std::sync::LazyLock<Vec<usize>> = std::sync::LazyLock::new(|| small_cores(&core_speeds()));
    if !SMALL.is_empty() {
        // SAFETY: `cpu_set_t` este un simplu șir de biți; după fork se face un singur apel de sistem.
        unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            SMALL.iter().for_each(|core| libc::CPU_SET(*core, &mut set));
            command.pre_exec(move || {
                libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set);
                Ok(())
            });
        }
    }
    command
}

async fn sound(recording: &Path, to: &Path) -> Option<()> {
    let run = quiet(&crate::recordings::ffmpeg()?)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-threads", "1", "-y", "-i"])
        .arg(recording)
        .args(["-map", "0:a:0", "-vn", "-af", "asetpts=PTS-STARTPTS,aresample=16000:async=1:first_pts=0"])
        .args(["-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le", "-f", "wav"])
        .arg(to)
        .stdout(Stdio::null())
        .status();
    tokio::time::timeout(Duration::from_secs(180), run).await.ok()?.ok()?.success().then_some(())
}

/// Momentele cu voce umană; `None` dacă nu s-a putut analiza.
pub(crate) async fn detect(data: &Path, recording: &Path, duration: f64) -> Option<Vec<(f64, f64)>> {
    let work = TempDir::new(&data.join("runtime"), "speech-").ok()?;
    let wav = work.0.join("sound.wav");
    sound(recording, &wav).await?;
    let tools = folder(data);
    let run = quiet(&tools.join("whisper-vad"))
        .args(["-np", "-t", "2", "-vt", "0.6", "-vspd", "400", "-vsd", "600", "-vmsd", "20", "-vm"])
        .arg(tools.join("vad.bin"))
        .arg("-f")
        .arg(&wav)
        .stdout(Stdio::piped())
        .output();
    let output = tokio::time::timeout(Duration::from_secs(600), run).await.ok()?.ok()?;
    output.status.success().then(|| parse_segments(&String::from_utf8_lossy(&output.stdout), duration))
}

fn voices_json(voices: &[(f64, f64)]) -> Value {
    let tenth = |v: f64| (v * 10.0).round() / 10.0;
    json!(voices.iter().map(|(a, b)| json!({"start": tenth(*a), "end": tenth(*b)})).collect::<Vec<_>>())
}

/// Salvează momentele și, pentru o înregistrare proaspătă, trimite alerta codată.
pub(crate) fn save(db: &Path, recording: i64, voices: &[(f64, f64)]) -> rusqlite::Result<()> {
    let mut db = open(db, true)?;
    // From the start: a transaction that begins by reading gives up at once if someone else writes.
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(TABLE, [])?;
    let status = if voices.is_empty() { "complete" } else { "pending" };
    let changed = tx.execute(
        "INSERT INTO monitor_transcripts (recording_id, status, voices_json, updated_at)
         SELECT id, ?2, ?3, ?4 FROM monitor_recordings WHERE id = ?1
         ON CONFLICT(recording_id) DO UPDATE SET status = ?2, voices_json = ?3, updated_at = ?4",
        params![recording, status, voices_json(voices).to_string(), isoformat(Utc::now())],
    )?;
    if changed > 0 && !voices.is_empty() {
        alert(&tx, recording, voices)?;
    }
    tx.commit()
}

/// Codată la cererea proprietarului: cine vede ecranul telefonului nu află că s-a auzit o voce.
/// Pulsurile sunt replicile, iar Δ este durata lor totală.
fn coded(at: DateTime<chrono::FixedOffset>, voices: &[(f64, f64)]) -> (String, String) {
    let seconds = voices.iter().map(|(a, b)| b - a).sum::<f64>().round() as i64;
    (
        format!("\u{27c1} GRID PULSE // {}", at.format("%H:%M")),
        format!("NODE A70 \u{00b7} {}\u{00d7} ECHO \u{00b7} \u{0394}{seconds}s", clips(voices).len()),
    )
}

fn alert(db: &Connection, recording: i64, voices: &[(f64, f64)]) -> rusqlite::Result<()> {
    let now = Utc::now();
    let enabled: bool = db.query_row("SELECT enabled FROM system_alert_settings WHERE id = 1", [], |r| r.get(0)).optional()?.unwrap_or(false);
    let (started, ended): (String, String) =
        db.query_row("SELECT started_at, ended_at FROM monitor_recordings WHERE id = ?1", [recording], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let (Ok(started), Ok(ended)) = (DateTime::parse_from_rfc3339(&started), DateTime::parse_from_rfc3339(&ended)) else {
        return Ok(());
    };
    let recent: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM system_alert_events WHERE alert_key = ?1 AND created_at > ?2)",
        params![ALERT_KEY, isoformat(now - Span::minutes(ALERT_PAUSE_MINUTES))],
        |r| r.get(0),
    )?;
    if !enabled || recent || now.signed_duration_since(ended) > Span::minutes(ALERT_FRESH_MINUTES) {
        return Ok(());
    }
    let first = started + Span::milliseconds((voices[0].0 * 1000.0) as i64);
    let (title, message) = coded(first.with_timezone(&chrono::Local).fixed_offset(), voices);
    db.execute(
        "INSERT INTO system_alert_events (alert_key, category, severity, title, message, event_type, created_at)
         VALUES (?1, 'voice', 'info', ?2, ?3, 'triggered', ?4)",
        params![ALERT_KEY, title, message, isoformat(now)],
    )?;
    Ok(())
}

/// Reanaliza cerută din pagină pornește de la zero.
pub(crate) fn forget(db: &Connection, recording: i64) {
    let _ = db.execute("DELETE FROM monitor_transcripts WHERE recording_id = ?1", [recording]);
}

/// Pentru lista din pagina Monitor: `id -> (stare, momente)`.
pub(crate) fn all(db: &Connection) -> HashMap<i64, (String, Value)> {
    let read = || -> rusqlite::Result<HashMap<i64, (String, Value)>> {
        db.prepare("SELECT recording_id, status, voices_json FROM monitor_transcripts")?
            .query_map([], |r| {
                let voices: String = r.get(2)?;
                Ok((r.get(0)?, (r.get(1)?, serde_json::from_str(&voices).unwrap_or(json!([])))))
            })?
            .collect()
    };
    read().unwrap_or_default()
}

// ------------------------------------------------------------------ textul

/// Replicile: segmente apropiate, unite până la `CLIP_SECONDS`.
fn clips(voices: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut joined: Vec<(f64, f64)> = Vec::new();
    for &(start, end) in voices {
        match joined.last_mut() {
            Some(last) if start - last.1 <= JOIN_GAP && end - last.0 <= CLIP_SECONDS => last.1 = end,
            _ => joined.push((start, end)),
        }
    }
    joined
}

/// Cât din fereastra de 30 s a modelului se calculează (50 de pași pe secundă).
fn context(seconds: f64) -> u32 {
    match seconds {
        s if s <= 9.6 => 512,
        s if s <= 19.6 => 1024,
        _ => 1500,
    }
}

/// Eșantioanele din WAV-ul scris de FFmpeg (PCM 16 biți, mono): blocul `data`.
fn samples(wav: &[u8]) -> Option<Vec<i16>> {
    let mut at = 12;
    while at + 8 <= wav.len() {
        let size = u32::from_le_bytes(wav[at + 4..at + 8].try_into().ok()?) as usize;
        let body = at + 8;
        if &wav[at..at + 4] == b"data" {
            let end = body.saturating_add(size).min(wav.len());
            return Some(wav[body..end].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect());
        }
        at = body.checked_add(size)?.checked_add(size % 2)?;
    }
    None
}

/// Cât de tare se aude o replică (media pătratică).
fn loudness(all: &[i16], start: f64, end: f64) -> f64 {
    let from = ((start * RATE) as usize).min(all.len());
    let part = &all[from..((end * RATE) as usize).clamp(from, all.len())];
    (part.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / part.len().max(1) as f64).sqrt()
}

/// O replică, adusă la volum normal (cineva departe de telefon se aude încet), cu puțină liniște.
fn clip_wav(all: &[i16], start: f64, end: f64) -> Vec<u8> {
    let from = (((start - MARGIN).max(0.0) * RATE) as usize).min(all.len());
    let to = (((end + MARGIN) * RATE) as usize).clamp(from, all.len());
    let part = &all[from..to];
    let peak = part.iter().map(|s| f64::from(*s).abs()).fold(1.0, f64::max);
    let gain = (26_000.0 / peak).min(12.0);
    let tail = (TAIL * RATE) as usize;
    let size = ((part.len() + tail) * 2) as u32;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&16_000u32.to_le_bytes());
    out.extend_from_slice(&32_000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    for sample in part {
        out.extend_from_slice(&((f64::from(*sample) * gain) as i16).to_le_bytes());
    }
    out.resize(44 + size as usize, 0);
    out
}

/// Textul și încrederea medie din JSON-ul lui whisper-cli.
fn parse_text(json_text: &str) -> Option<(String, f64)> {
    let parsed: Value = serde_json::from_str(json_text).ok()?;
    let (mut text, mut sum, mut count) = (String::new(), 0.0, 0.0);
    for segment in parsed["transcription"].as_array()? {
        text.push_str(segment["text"].as_str().unwrap_or_default());
        for token in segment["tokens"].as_array().into_iter().flatten() {
            if token["text"].as_str().is_some_and(|t| !t.starts_with("[_")) {
                sum += token["p"].as_f64().unwrap_or(0.0);
                count += 1.0;
            }
        }
    }
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(1000).collect();
    let lower = text.to_lowercase();
    let invented = text.chars().count() < 90 && INVENTED.iter().any(|p| lower.contains(p));
    let nothing = !text.chars().any(char::is_alphanumeric);
    let confidence: f64 = if count > 0.0 { sum / count } else { 0.0 };
    Some((text, if invented || nothing || text_is_foreign(&lower) { 0.0 } else { confidence }))
}

/// Litere din alte alfabete într-o casă unde se vorbește română sau engleză: model derutat.
fn text_is_foreign(text: &str) -> bool {
    text.chars().any(|c| c.is_alphabetic() && u32::from(c) > 0x24f)
}

async fn write_text(data: &Path, clips: &[PathBuf], context: u32, language: &str, threads: &str) -> Option<Vec<Option<(String, f64)>>> {
    let tools = folder(data);
    let mut command = quiet(&tools.join("whisper-cli"));
    command.arg("-m").arg(tools.join("small.bin"));
    command.args(["-t", threads, "-np", "-nf", "-bs", "2", "-bo", "1", "-sns", "-ojf", "-l", language, "-ac", &context.to_string()]);
    for clip in clips {
        let _ = std::fs::remove_file(format!("{}.json", clip.display()));
        command.arg("-f").arg(clip);
    }
    let limit = Duration::from_secs(120 + SECONDS_PER_CLIP * clips.len() as u64);
    let status = tokio::time::timeout(limit, command.stdout(Stdio::null()).status()).await.ok()?.ok()?;
    if !status.success() {
        return None;
    }
    // Un cuvânt tăiat la mijlocul unei litere poate lăsa octeți invalizi în JSON.
    let read = |clip: &PathBuf| std::fs::read(format!("{}.json", clip.display())).ok();
    Some(clips.iter().map(|c| parse_text(&String::from_utf8_lossy(&read(c)?))).collect())
}

fn warm() -> bool {
    let latest = crate::agent::LATEST_BATTERY.lock().ok();
    let reading = latest.as_ref().and_then(|l| l.as_ref());
    reading.is_some_and(|(at, r)| at.elapsed() < Duration::from_secs(600) && r.temperature_c.is_some_and(|t| t >= WARM))
}

/// Modelul de chat ocupă și el memoria și procesorul: transcrierea așteaptă.
async fn busy() -> bool {
    // Doar pentru teste: ele însele încălzesc procesorul.
    if std::env::var_os("CLOUD_TEST_IGNORE_HEAT").is_some() {
        return false;
    }
    warm()
        || cpu_temperature().is_some_and(|t| t >= HOT_CPU)
        || matches!(
            tokio::time::timeout(Duration::from_secs(1), tokio::net::TcpStream::connect(("127.0.0.1", crate::ai::llama_port()))).await,
            Ok(Ok(_))
        )
}

async fn wait_until_free() {
    while busy().await {
        tokio::time::sleep(Duration::from_secs(20)).await;
    }
}

async fn transcribe(data: &Path, recording: &Path, voices: &[(f64, f64)], threads: &str) -> Option<Vec<Value>> {
    let work = TempDir::new(&data.join("runtime"), "speech-").ok()?;
    let wav = work.0.join("sound.wav");
    sound(recording, &wav).await?;
    let all = samples(&std::fs::read(&wav).ok()?)?;
    let _ = std::fs::remove_file(&wav);
    let clips = clips(voices);
    let path = |i: usize| work.0.join(format!("{i}.wav"));
    let mut order: Vec<(usize, f64)> = Vec::new();
    let mut total = 0.0;
    for (i, (start, end)) in clips.iter().enumerate() {
        total += end - start;
        if total > MAX_TEXT_SECONDS {
            break;
        }
        std::fs::write(path(i), clip_wav(&all, *start, *end)).ok()?;
        order.push((i, loudness(&all, *start, *end)));
    }
    drop(all);
    // Întâi vocile cele mai puternice: dacă nici ele nu se înțeleg, restul nu are șanse.
    order.sort_by(|a, b| b.1.total_cmp(&a.1));
    let order: Vec<usize> = order.into_iter().map(|(i, _)| i).collect();
    let mut texts: HashMap<usize, (String, f64)> = HashMap::new();
    for (done, batch) in order.chunks(BATCH).enumerate() {
        if done * BATCH >= HOPELESS && !texts.values().any(|(_, sure)| *sure >= CONFIDENT) {
            texts.extend(order[done * BATCH..].iter().map(|i| (*i, (String::new(), 0.0))));
            break;
        }
        let longest = batch.iter().map(|i| clips[*i].1 - clips[*i].0).fold(0.0, f64::max);
        let context = context(longest + 2.0 * MARGIN);
        wait_until_free().await;
        let files: Vec<PathBuf> = batch.iter().map(|i| path(*i)).collect();
        for (i, text) in batch.iter().zip(write_text(data, &files, context, "ro", threads).await?) {
            texts.extend(text.map(|t| (*i, t)));
        }
        // Ce nu are sens în română mai este încercat o dată în engleză.
        let doubtful: Vec<usize> =
            batch.iter().copied().filter(|i| texts.get(i).is_none_or(|(_, sure)| *sure < CONFIDENT)).collect();
        if !doubtful.is_empty() {
            wait_until_free().await;
            let files: Vec<PathBuf> = doubtful.iter().map(|i| path(*i)).collect();
            for (i, text) in doubtful.iter().zip(write_text(data, &files, context, "en", threads).await?) {
                if let Some(text) = text.filter(|(_, sure)| *sure >= CONFIDENT) {
                    texts.insert(*i, text);
                }
            }
        }
    }
    let tenth = |v: f64| (v * 10.0).round() / 10.0;
    Some(
        clips
            .iter()
            .enumerate()
            .map(|(i, (start, end))| {
                let mut voice = json!({"start": tenth(*start), "end": tenth(*end)});
                match texts.get(&i) {
                    Some((text, sure)) if *sure >= CONFIDENT => voice["text"] = json!(text),
                    Some(_) => voice["unclear"] = json!(true),
                    None => {}
                }
                voice
            })
            .collect(),
    )
}

type Claimed = (i64, String, Vec<(f64, f64)>);

/// Cea mai nouă înregistrare fără text. Textele înregistrărilor șterse dispar și ele.
fn claim(db: &Path) -> Option<Claimed> {
    let mut db = open(db, true).ok()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).ok()?;
    tx.execute("DELETE FROM monitor_transcripts WHERE recording_id NOT IN (SELECT id FROM monitor_recordings)", []).ok()?;
    let found: Option<(i64, String, String)> = tx
        .query_row(
            "SELECT r.id, r.file_name, t.voices_json FROM monitor_transcripts t
             JOIN monitor_recordings r ON r.id = t.recording_id
             WHERE t.status = 'pending' ORDER BY r.id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .ok()?;
    if let Some((recording, _, _)) = &found {
        tx.execute("UPDATE monitor_transcripts SET status = 'processing' WHERE recording_id = ?1", [recording]).ok()?;
    }
    tx.commit().ok()?;
    let (recording, file_name, voices) = found?;
    let voices: Value = serde_json::from_str(&voices).ok()?;
    let voices = voices.as_array()?.iter().filter_map(|v| Some((v["start"].as_f64()?, v["end"].as_f64()?))).collect();
    Some((recording, file_name, voices))
}

fn finish(db: &Path, recording: i64, texts: Option<Vec<Value>>) -> Option<()> {
    let db = open(db, true).ok()?;
    let now = isoformat(Utc::now());
    // Doar dacă între timp nu a fost cerută o nouă analiză.
    match texts {
        Some(texts) => db.execute(
            "UPDATE monitor_transcripts SET status = 'complete', voices_json = ?2, updated_at = ?3
             WHERE recording_id = ?1 AND status = 'processing'",
            params![recording, Value::Array(texts).to_string(), now],
        ),
        None => db.execute(
            "UPDATE monitor_transcripts SET status = 'failed', updated_at = ?2 WHERE recording_id = ?1 AND status = 'processing'",
            params![recording, now],
        ),
    }
    .ok()
    .map(|_| ())
}

fn clean_up(data: &Path, db: &Path) {
    for entry in std::fs::read_dir(data.join("runtime")).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with("speech-") {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    if let Ok(db) = open(db, true) {
        let _ = db.execute("UPDATE monitor_transcripts SET status = 'pending' WHERE status = 'processing'", []);
    }
}

fn waiting(db: &Path) -> Option<i64> {
    open(db, false).ok()?.query_row("SELECT count(*) FROM monitor_transcripts WHERE status = 'pending'", [], |r| r.get(0)).ok()
}

fn threads(waiting: i64) -> &'static str {
    if waiting >= BEHIND { "2" } else { "1" }
}

/// Pornește scrierea textului; fără whisper.cpp instalat verifică doar din când în când.
pub(crate) fn start(data: &Path) {
    let (data, db) = (data.to_owned(), data.join("cloud-in-buzunar.sqlite3"));
    clean_up(&data, &db);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if !can_write(&data) || busy().await {
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
            let path = db.clone();
            let Some((recording, file_name, voices)) = blocking(move || claim(&path)).await else {
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            };
            let path = db.clone();
            let waiting = blocking(move || waiting(&path)).await.unwrap_or(0);
            let texts = transcribe(&data, &data.join("monitor-recordings").join(&file_name), &voices, threads(waiting)).await;
            if texts.is_none() {
                eprintln!("{} speech: recording {recording} could not be transcribed", Utc::now());
            }
            let path = db.clone();
            blocking(move || finish(&path, recording, texts)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_waits_for_another_writer() {
        let data = std::env::temp_dir().join(format!("cloud-speech-{}", std::process::id()));
        crate::db_init::initialize(&data).unwrap();
        let path = data.join("cloud-in-buzunar.sqlite3");
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE; UPDATE system_alert_settings SET enabled = enabled;").unwrap();
        let worker = {
            let path = path.clone();
            std::thread::spawn(move || save(&path, 1, &[(1.0, 2.0)]))
        };
        std::thread::sleep(Duration::from_millis(400));
        other.execute_batch("COMMIT").unwrap();
        worker.join().unwrap().unwrap();
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn short_sounds_are_not_a_voice() {
        let line = |n: u8, a: f64, b: f64| format!("Speech segment {n}: start = {a:.2}, end = {b:.2}\n");
        let output = format!("\nDetected 3 speech segments:\n{}{}{}", line(0, 100.0, 140.0), line(1, 2035.0, 2307.0), line(2, 5990.0, 6400.0));
        assert_eq!(parse_segments(&output, 60.5), vec![(20.35, 23.07), (59.9, 60.5)]);
        let greeting = format!("{}{}", line(0, 2035.0, 2070.0), line(1, 2140.0, 2540.0));
        assert_eq!(parse_segments(&greeting, 200.0), vec![(20.35, 20.7), (21.4, 25.4)], "a word right before a sentence");
        assert!(parse_segments(&line(0, 8003.0, 8051.0), 200.0).is_empty(), "a single short tone");
        assert!(parse_segments("Speech segment 0: start = x, end = 9\nnoise", 10.0).is_empty());
    }

    #[test]
    fn long_work_stays_on_the_small_cores() {
        assert_eq!(small_cores(&[(0, 1_708_800), (1, 1_708_800), (6, 2_016_000), (7, 2_016_000)]), vec![0, 1]);
        assert!(small_cores(&[(0, 3_000_000), (1, 3_000_000)]).is_empty(), "all the same: no limit");
        assert!(small_cores(&[(0, 1), (1, 2), (2, 2)]).is_empty(), "one small core is not enough");
        assert!(small_cores(&[]).is_empty());
    }

    #[test]
    fn one_core_unless_it_falls_behind() {
        assert_eq!([0, BEHIND - 1, BEHIND, 25].map(threads), ["1", "1", "2", "2"]);
    }

    #[test]
    fn close_segments_become_one_line() {
        let voices = [(1.0, 2.0), (2.5, 4.0), (6.0, 7.0), (7.2, 20.5)];
        assert_eq!(clips(&[(1.0, 2.0), (5.5, 6.0)]).len(), 2, "a longer pause");
        assert_eq!(clips(&voices), vec![(1.0, 7.0), (7.2, 20.5)]);
        assert_eq!((context(3.0), context(15.0), context(21.0)), (512, 1024, 1500));
    }

    #[test]
    fn clips_are_made_louder_and_readable() {
        let all: Vec<i16> = (0..32_000).map(|i| if i % 2 == 0 { 1000 } else { -1000 }).collect();
        let wav = clip_wav(&all, 0.5, 1.0);
        let back = samples(&wav).unwrap();
        assert_eq!(back.len(), ((1.0 + MARGIN) * RATE) as usize - ((0.5 - MARGIN) * RATE) as usize + (TAIL * RATE) as usize);
        assert_eq!(back[0].unsigned_abs(), 12_000, "at most 12 times louder");
        assert_eq!(*back.last().unwrap(), 0);
        assert!((loudness(&all, 0.5, 1.0) - 1000.0).abs() < 1.0 && loudness(&all, 50.0, 51.0) == 0.0);
        assert!(samples(b"RIFF").is_none());
        assert_eq!(samples(&clip_wav(&all, 50.0, 51.0)).unwrap().len(), (TAIL * RATE) as usize, "after the end");
    }

    #[test]
    fn doubtful_text_is_not_shown_as_certain() {
        let reply = |text: &str, p: f64| {
            json!({"transcription": [{"text": text, "tokens": [{"text": "[_BEG_]", "p": 1.0}, {"text": "x", "p": p}]}]}).to_string()
        };
        assert_eq!(parse_text(&reply("  Bună   ziua! ", 0.8)).unwrap(), ("Bună ziua!".into(), 0.8));
        for invented in ["Vă mulțumim pentru vizionare!", " ... ", "Mă duc \u{8017}"] {
            assert_eq!(parse_text(&reply(invented, 0.9)).unwrap().1, 0.0, "{invented}");
        }
        assert!(parse_text("{}").is_none());
    }

    #[test]
    fn the_alert_is_coded() {
        let at = DateTime::parse_from_rfc3339("2026-12-23T14:32:10+02:00").unwrap();
        let (title, message) = coded(at, &[(1.0, 4.0), (10.0, 12.4)]);
        assert_eq!(title, "⟁ GRID PULSE // 14:32");
        assert_eq!(message, "NODE A70 · 2× ECHO · Δ5s");
        for word in ["voice", "voce", "speech", "heard"] {
            assert!(!format!("{title}{message}").to_lowercase().contains(word));
        }
    }
}
