//! Questions about this server, in Romanian or English, for administrators.
//!
//!   `POST /api/ai/facts` `{"message"}`  what the server knows, found by rules, in a moment
//!   `POST /api/ai/ask`   `{"message"}`  the same facts told by the local model, as they are written
//!
//! The phone reads about four words a second into a language model, so the model never sees the
//! database: it receives the few lines the rules picked and is told to use nothing else. The exact
//! lines are always shown next to its words. Neither the questions nor the answers are stored.

use crate::{
    ai, ai_runtime, day,
    files::{Files, blocking, error, find_user, open, refresh},
    search::{self, fold},
    sensors, status,
};
use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Datelike as _, Days, Local, NaiveDate, NaiveDateTime, TimeZone as _, Timelike as _, Utc};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{io::AsyncWriteExt as _, sync::Semaphore, time::timeout};

const MAX_LINES: usize = 14;
/// About 250 tokens: half a minute to a minute of reading for the model.
const MAX_BRIEF: usize = 750;
const TALK_GAP: f64 = 90.0;

/// The model answers one question at a time.
static TURN: Semaphore = Semaphore::const_new(1);

// -------------------------------------------------------------- question

#[derive(Default, Debug, PartialEq, Clone, Copy)]
struct Topics {
    status: bool,
    voices: bool,
    touch: bool,
    photos: bool,
    alerts: bool,
    recorded: bool,
    general: bool,
}

impl Topics {
    fn none(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug)]
struct Question {
    romanian: bool,
    from: NaiveDateTime,
    to: NaiveDateTime,
    /// The question names a day or a part of it.
    dated: bool,
    topics: Topics,
    /// The other words, without their endings: „pachetul” is looked for as „pachet”.
    keywords: Vec<String>,
}

const STATUS: [&str; 34] = [
    "merge", "functione", "stare", "ok", "bine", "sanat", "bateri", "temperatur", "cald", "incalz", "spati", "stoca", "memori", "procesor", "copi",
    "backup", "rezerv", "servici", "pornit", "problem", "status", "health", "battery", "storage", "space", "memory", "disk", "hot", "working", "uptime",
    "aria2", "transmission", "adguard", "fine",
];
const VOICES: [&str; 17] = [
    "vorb", "spus", "zis", "voce", "voci", "auzi", "conversat", "discut", "said", "say", "talk", "heard", "hear", "voice", "speak", "spoke", "speech",
];
const TOUCH: [&str; 16] = [
    "atins", "misca", "umbla", "telefon", "ecran", "priza", "incarca", "touch", "moved", "phone", "screen", "charg", "unplug", "aprins", "scos", "plugged",
];
const PHOTOS: [&str; 6] = ["poza", "poze", "fotogr", "photo", "pictur", "foto"];
const ALERTS: [&str; 11] = ["alert", "cutremur", "earthquake", "atac", "attack", "honeypot", "hack", "problem", "eroare", "erori", "error"];
const RECORDED: [&str; 5] = ["inregistr", "filma", "record", "camera", "monitor"];
const GENERAL: [&str; 9] = ["intampl", "petrecut", "rezumat", "summar", "happen", "nou", "noutat", "news", "povest"];

const ROMANIAN: [&str; 34] = [
    "ce", "care", "cine", "este", "e", "azi", "astazi", "ieri", "si", "la", "cu", "cand", "unde", "cate", "cati", "cat", "cum", "mi", "ma", "s", "sa", "au", "totul",
    "din", "pe", "de", "nu", "mai", "cineva", "ceva", "aseara", "despre", "fost", "imi",
];
const ENGLISH: [&str; 32] = [
    "what", "who", "is", "the", "today", "yesterday", "did", "was", "were", "how", "when", "where", "many", "any", "my", "everything", "do", "does", "has", "have",
    "there", "about", "anyone", "someone", "last", "much", "it", "of", "are", "in", "to", "tell",
];
/// Words that say nothing about what is looked for, besides those above.
const EMPTY: [&str; 34] = [
    "server", "serverul", "serverului", "acum", "spune", "arata", "vreau", "avut", "avea", "sunt", "exista", "toate", "ziua", "zile", "casa", "acasa", "home", "show",
    "please", "been", "with", "from", "that", "this", "night", "noapte", "noaptea", "dimineata", "seara", "morning", "evening", "afternoon", "amiaza", "ultima",
];
const DAYS: [(&str, &str); 7] = [
    ("luni", "monday"),
    ("marti", "tuesday"),
    ("miercuri", "wednesday"),
    ("joi", "thursday"),
    ("vineri", "friday"),
    ("sambata", "saturday"),
    ("duminica", "sunday"),
];

fn split(text: &str) -> Vec<String> {
    fold(text).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// The latest such date that is not in the future.
fn date_in(words: &[String], today: NaiveDate) -> Option<NaiveDate> {
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    if has(&["alaltaieri"]) {
        return today.checked_sub_days(Days::new(2));
    }
    if has(&["ieri", "yesterday", "aseara"]) {
        return today.checked_sub_days(Days::new(1));
    }
    if has(&["azi", "astazi", "today"]) {
        return Some(today);
    }
    for (index, word) in words.iter().enumerate() {
        let month = search::MONTHS.iter().position(|(en, ro)| word.len() >= 3 && (en.starts_with(word.as_str()) || ro.starts_with(word.as_str())));
        let Some(month) = month else { continue };
        let number = |at: Option<usize>| at.and_then(|at| words.get(at)?.trim_end_matches(char::is_alphabetic).parse::<u32>().ok()).filter(|n| (1..=31).contains(n));
        // „mai” and "may" are also ordinary words; only next to a number are they a month.
        let Some(number) = number(index.checked_sub(1)).or_else(|| number(Some(index + 1))) else { continue };
        let year = words.iter().filter_map(|w| w.parse::<i32>().ok()).find(|y| (2000..2100).contains(y));
        let made = |year| NaiveDate::from_ymd_opt(year, month as u32 + 1, number);
        return match year {
            Some(year) => made(year),
            None => made(today.year()).filter(|d| *d <= today).or_else(|| made(today.year() - 1)),
        };
    }
    let weekday = words.iter().find_map(|w| DAYS.iter().position(|(ro, en)| w == ro || w == en || (w.len() > 4 && w.starts_with(ro))))?;
    let back = (7 + today.weekday().num_days_from_monday() as u64 - weekday as u64) % 7;
    today.checked_sub_days(Days::new(back))
}

fn understand(text: &str, now: NaiveDateTime) -> Question {
    let words = split(text);
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    let starts = |list: &[&str]| words.iter().any(|w| list.iter().any(|stem| if stem.len() < 4 { w == stem } else { w.starts_with(stem) }));
    let count = |list: &[&str]| words.iter().filter(|w| list.contains(&w.as_str())).count();
    let romanian = text.chars().any(|c| "ăâîșțşţĂÂÎȘȚŞŢ".contains(c)) || count(&ROMANIAN) >= count(&ENGLISH);
    let today = now.date();
    let named = date_in(&words, today);
    let day = named.unwrap_or(today);
    let at = |day: NaiveDate, hour: u32| day.and_hms_opt(hour, 0, 0).unwrap_or(now);
    let next = |day: NaiveDate| day.checked_add_days(Days::new(1)).unwrap_or(day);
    let night = has(&["noapte", "noaptea", "night"]);
    let (from, to, part) = if night {
        // The night that ended on that morning; "last night" is the one before today.
        let morning = if named.is_none() || has(&["azi"]) { today } else { next(day) };
        (at(morning.checked_sub_days(Days::new(1)).unwrap_or(morning), 22), at(morning, 7), true)
    } else if has(&["dimineata", "morning"]) {
        (at(day, 5), at(day, 12), true)
    } else if has(&["amiaza", "afternoon", "pranz", "noon"]) {
        (at(day, 12), at(day, 18), true)
    } else if has(&["seara", "aseara", "evening", "tonight"]) {
        (at(day, 18), at(next(day), 0), true)
    } else {
        (at(day, 0), at(next(day), 0), false)
    };
    let topics = Topics {
        status: starts(&STATUS),
        voices: starts(&VOICES),
        touch: starts(&TOUCH),
        photos: starts(&PHOTOS),
        alerts: starts(&ALERTS),
        recorded: starts(&RECORDED),
        general: starts(&GENERAL),
    };
    let known = |w: &str| {
        let month = search::MONTHS.iter().any(|(en, ro)| *en == w || *ro == w);
        let stem = [&STATUS[..], &VOICES, &TOUCH, &PHOTOS, &ALERTS, &RECORDED, &GENERAL].iter().any(|list| list.iter().any(|s| s.len() >= 4 && w.starts_with(s)));
        month || stem || ROMANIAN.contains(&w) || ENGLISH.contains(&w) || EMPTY.contains(&w) || DAYS.iter().any(|(ro, en)| w == *ro || w == *en)
    };
    let mut keywords: Vec<String> = words
        .iter()
        .filter(|w| w.chars().count() >= 4 && !w.chars().all(|c| c.is_ascii_digit()) && !known(w))
        .map(|w| w.chars().take((w.chars().count() - 2).max(4)).collect())
        .collect();
    keywords.dedup();
    keywords.truncate(6);
    Question { romanian, from, to, dated: named.is_some() || part, topics, keywords }
}

// ----------------------------------------------------------------- facts

struct Line {
    text: String,
    /// A moment of the Day page, or another page.
    link: Option<String>,
}

fn local(seconds: f64) -> DateTime<Local> {
    Local.timestamp_opt(seconds as i64, 0).earliest().unwrap_or_else(Local::now)
}

fn clock(seconds: f64) -> String {
    local(seconds).format("%H:%M").to_string()
}

fn moment(seconds: f64) -> Option<String> {
    Some(format!("/day#{}", local(seconds).format("%Y-%m-%dT%H:%M")))
}

/// „3 poze”, „20 de poze”, „o poză”.
fn many(romanian: bool, number: usize, ro: (&str, &str), en: (&str, &str)) -> String {
    match (romanian, number) {
        (true, 1) => ro.0.to_owned(),
        (true, n) if n > 0 && !(1..20).contains(&(n % 100)) => format!("{n} de {}", ro.1),
        (true, n) => format!("{n} {}", ro.1),
        (false, 1) => en.0.to_owned(),
        (false, n) => format!("{n} {}", en.1),
    }
}

fn day_name(day: NaiveDate, romanian: bool) -> String {
    let (ro, en) = DAYS[day.weekday().num_days_from_monday() as usize];
    let (month_en, month_ro) = search::MONTHS[day.month0() as usize];
    let capital = |text: &str| text[..1].to_uppercase() + &text[1..];
    let ro = match ro { "marti" => "marți", "sambata" => "sâmbătă", "duminica" => "duminică", other => other };
    if romanian { format!("{ro}, {} {month_ro} {}", day.day(), day.year()) } else { format!("{}, {} {} {}", capital(en), day.day(), capital(month_en), day.year()) }
}

fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most { text.to_owned() } else { format!("{}…", text.chars().take(most).collect::<String>().trim_end()) }
}

fn quote(at: f64, text: &str, romanian: bool, with_day: bool) -> Line {
    let when = if with_day { local(at).format("%d.%m, %H:%M").to_string() } else { clock(at) };
    let text = cut(text, 160);
    Line { text: if romanian { format!("{when}: „{text}”") } else { format!("{when}: “{text}”") }, link: moment(at) }
}

struct Day {
    recorded: f64,
    /// `(start, end)` of each conversation.
    talks: Vec<(f64, f64)>,
    said: Vec<(f64, String)>,
    alerts: Vec<Value>,
    photos: Vec<f64>,
}

fn gather(files: &Files, user: i64, from: i64, to: i64) -> Option<Day> {
    // The page asks for one day; a night or a part of a day is shorter.
    let found = day::day(files, user, from, to)?;
    let (start, end) = (from as f64, to as f64);
    let mut day = Day { recorded: 0.0, talks: Vec::new(), said: Vec::new(), alerts: found["alerts"].as_array()?.clone(), photos: Vec::new() };
    for recording in found["recordings"].as_array()? {
        let (began, ended) = (recording["start"].as_f64()?, recording["end"].as_f64()?);
        day.recorded += (ended.min(end) - began.max(start)).max(0.0);
        for voice in recording["voices"].as_array()? {
            let (at, until) = (began + voice["start"].as_f64()?, began + voice["end"].as_f64()?);
            if at < start || at >= end {
                continue;
            }
            match day.talks.last_mut() {
                Some(last) if at - last.1 < TALK_GAP => last.1 = last.1.max(until),
                _ => day.talks.push((at, until)),
            }
            if let Some(text) = voice["text"].as_str() {
                day.said.push((at, text.to_owned()));
            }
        }
    }
    day.photos = found["photos"].as_array()?.iter().filter_map(|p| p["at"].as_f64()).collect();
    Some(day)
}

fn is_touch(alert: &Value) -> bool {
    alert["touched"] == true || alert["category"] == "charger"
}

/// What an alert says, in the language of the question.
fn told(alert: &Value, ro: bool) -> String {
    let (key, title) = (alert["key"].as_str().unwrap_or_default(), alert["title"].as_str().unwrap_or_default());
    let solved = alert["type"] == "resolved";
    let say = |romanian: &str, english: &str| if ro { romanian.to_owned() } else { english.to_owned() };
    if key.ends_with(":screen") {
        return say("cineva a aprins ecranul telefonului", "someone turned on the phone screen");
    }
    if key.ends_with(":movement") {
        return say("telefonul a fost mișcat", "the phone was moved");
    }
    if key.starts_with("charger:") {
        return if solved { say("telefonul a fost pus la încărcat", "the phone was plugged in") } else { say("telefonul a fost scos din priză", "the phone was unplugged") };
    }
    if let Some(service) = key.strip_prefix("service:") {
        return match (ro, solved) {
            (true, true) => format!("serviciul {service} și-a revenit"),
            (true, false) => format!("serviciul {service} nu a răspuns"),
            (false, true) => format!("the service {service} recovered"),
            (false, false) => format!("the service {service} did not answer"),
        };
    }
    let title = if ro { title.replace("Earthquake", "Cutremur") } else { title.to_owned() };
    if solved { format!("{}: {title}", say("rezolvat", "resolved")) } else { title }
}

/// Repeats of the same thing become one line, at the first time, with their number.
fn events(alerts: &[&Value], ro: bool, most: usize) -> Vec<Line> {
    let mut groups: Vec<(f64, f64, String, usize)> = Vec::new();
    for alert in alerts {
        let (at, text) = (alert["at"].as_f64().unwrap_or(0.0), told(alert, ro));
        match groups.iter_mut().rev().find(|(_, last, known, _)| *known == text && at - *last < 3600.0) {
            Some(group) => (group.1, group.3) = (at, group.3 + 1),
            None => groups.push((at, at, text, 1)),
        }
    }
    let left_out = groups.len().saturating_sub(most);
    let mut lines: Vec<Line> = groups
        .into_iter()
        .skip(left_out)
        .map(|(at, _, text, times)| Line {
            text: if times > 1 { format!("{}: {text} (×{times})", clock(at)) } else { format!("{}: {text}", clock(at)) },
            link: moment(at),
        })
        .collect();
    if left_out > 0 {
        lines.insert(0, Line { text: if ro { format!("și încă {left_out} mai devreme") } else { format!("and {left_out} earlier") }, link: None });
    }
    lines
}

fn between(times: &[f64], ro: bool) -> String {
    match (times.first(), times.last()) {
        (Some(a), Some(b)) if clock(*a) != clock(*b) => {
            if ro { format!(", între {} și {}", clock(*a), clock(*b)) } else { format!(", between {} and {}", clock(*a), clock(*b)) }
        }
        (Some(a), _) => format!(", {} {}", if ro { "la" } else { "at" }, clock(*a)),
        _ => String::new(),
    }
}

fn day_lines(day: &Day, question: &Question) -> Vec<Line> {
    let (ro, topics) = (question.romanian, question.topics);
    let all = topics.general || topics.none() || (topics == Topics { status: true, alerts: topics.alerts, ..Topics::default() } && question.dated);
    let plain = |text: String| Line { text, link: None };
    let mut lines = Vec::new();
    if all || topics.recorded {
        let hours = day.recorded / 3600.0;
        lines.push(plain(match (ro, hours) {
            (true, h) if h <= 0.0 => "Nu există înregistrări.".into(),
            (false, h) if h <= 0.0 => "There are no recordings.".into(),
            (true, h) if h < 1.0 => format!("Înregistrat: {:.0} min.", h * 60.0),
            (false, h) if h < 1.0 => format!("Recorded: {:.0} min.", h * 60.0),
            (true, h) => format!("Înregistrat: {} h.", format!("{h:.1}").replace('.', ",")),
            (false, h) => format!("Recorded: {h:.1} h."),
        }));
    }
    if all || topics.voices {
        let starts: Vec<f64> = day.talks.iter().map(|(at, _)| *at).collect();
        lines.push(plain(match (ro, starts.is_empty()) {
            (true, true) => "Nu s-a auzit nicio voce.".into(),
            (false, true) => "No voices were heard.".into(),
            _ => format!("{}: {}{}.", if ro { "Voci" } else { "Voices" },
                         many(ro, starts.len(), ("o conversație", "conversații"), ("one conversation", "conversations")), between(&starts, ro)),
        }));
        // The newest, unless a word was asked for.
        let wanted: Vec<&(f64, String)> = day.said.iter().filter(|(_, text)| mentions(text, &question.keywords)).collect();
        let chosen = if wanted.is_empty() { day.said.iter().collect() } else { wanted };
        let most = if topics.voices { 9 } else { 3 };
        lines.extend(chosen.iter().skip(chosen.len().saturating_sub(most)).map(|(at, text)| quote(*at, text, ro, false)));
    }
    if all || topics.touch {
        let touched: Vec<&Value> = day.alerts.iter().filter(|a| is_touch(a)).collect();
        if touched.is_empty() {
            lines.push(plain(if ro { "Telefonul nu a fost atins sau mișcat.".into() } else { "The phone was not touched or moved.".into() }));
        }
        lines.extend(events(&touched, ro, if topics.touch { 10 } else { 4 }));
    }
    if all || topics.alerts {
        let others: Vec<&Value> = day.alerts.iter().filter(|a| !is_touch(a)).collect();
        if others.is_empty() {
            lines.push(plain(if ro { "Nicio altă alertă.".into() } else { "No other alerts.".into() }));
        }
        lines.extend(events(&others, ro, if topics.alerts { 8 } else { 3 }));
    }
    if (all && !day.photos.is_empty()) || topics.photos {
        lines.push(if day.photos.is_empty() {
            plain(if ro { "Nicio poză făcută atunci.".into() } else { "No photos were taken then.".into() })
        } else {
            let count = many(ro, day.photos.len(), ("o poză", "poze"), ("one photo", "photos"));
            Line { text: format!("{}: {count}{}.", if ro { "Poze" } else { "Photos" }, between(&day.photos, ro)), link: Some("/photos".into()) }
        });
    }
    lines
}

fn mentions(text: &str, keywords: &[String]) -> bool {
    let text = fold(text);
    keywords.iter().any(|word| text.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(word.as_str())))
}

/// The state right now, from the same checks as the Status page.
async fn state_lines(files: &Files, ro: bool) -> Vec<Line> {
    let Some(data) = files.uploads.parent().map(std::path::Path::to_path_buf) else { return Vec::new() };
    let Some(found) = status::system_status(data.clone(), files.db.clone()).await else { return Vec::new() };
    let empty = Vec::new();
    let services = found["services"].as_array().unwrap_or(&empty);
    let failing: Vec<String> = services
        .iter()
        .filter(|s| matches!(s["state"].as_str(), Some("critical" | "offline" | "warning")) && s["impact"] != "none")
        .map(|s| format!("{} ({})", s["name"].as_str().unwrap_or("?"), s["summary"].as_str().unwrap_or_default().trim_end_matches('.')))
        .collect();
    let metric = |service: &str, name: &str| {
        services.iter().find(|s| s["id"] == service)?["metrics"].as_array()?.iter().find(|m| m["label"] == name)?["value"].as_str().map(str::to_owned)
    };
    let mut lines = vec![Line {
        text: match (ro, found["overall"].as_str()) {
            (true, Some("healthy")) => "Serverul merge normal, toate serviciile verificate răspund.".into(),
            (false, Some("healthy")) => "The server works normally; all checked services answer.".into(),
            (true, Some("critical")) => format!("Serverul are o problemă gravă: {}.", failing.join("; ")),
            (false, Some("critical")) => format!("The server has a serious problem: {}.", failing.join("; ")),
            (true, _) => format!("Serverul merge, dar e ceva de verificat: {}.", failing.join("; ")),
            (false, _) => format!("The server works, but something needs checking: {}.", failing.join("; ")),
        },
        link: Some("/status".into()),
    }];
    let mut parts = Vec::new();
    if let Some(days) = status::system_uptime().map(|s| (s / 86_400.0) as usize) {
        let days = if ro { many(true, days, ("o zi", "zile"), ("", "")) } else { many(false, days, ("", ""), ("one day", "days")) };
        parts.push(if ro { format!("pornit de {days}") } else { format!("up for {days}") });
    }
    let disk = sensors::storage(&data);
    if let (Some(used), Some(free)) = (disk["used_percent"].as_f64(), disk["free_bytes"].as_f64()) {
        let free = free / 1e9;
        parts.push(if ro { format!("stocare ocupată {used:.0}%, {free:.0} GB liberi") } else { format!("storage {used:.0}% full, {free:.0} GB free") });
    }
    let memory = sensors::meminfo();
    if let (Some(total), Some(free)) = (memory.get("MemTotal").filter(|t| **t > 0), memory.get("MemAvailable")) {
        let used = total.saturating_sub(*free) as f64 / *total as f64 * 100.0;
        parts.push(if ro { format!("memorie {used:.0}%") } else { format!("memory {used:.0}%") });
    }
    if let Some(level) = metric("battery", "Charging") {
        let heat = metric("battery", "Temperature").map(|t| format!(", {t}")).unwrap_or_default();
        parts.push(if ro { format!("baterie {level}{heat}") } else { format!("battery {level}{heat}") });
    }
    if let Some(age) = metric("backup", "Latest") {
        let age = age.trim_end_matches(" ago").to_owned();
        parts.push(if ro { format!("ultima copie de rezervă acum {}", age.replace('d', " z")) } else { format!("last backup {age} ago") });
    }
    lines.extend(parts.into_iter().map(|part| Line { text: part[..1].to_uppercase() + &part[1..] + ".", link: None }));
    lines
}

struct Facts {
    romanian: bool,
    title: String,
    lines: Vec<Line>,
}

async fn facts(files: &Arc<Files>, user: i64, text: &str) -> Option<Facts> {
    let question = understand(text, Local::now().naive_local());
    let ro = question.romanian;
    let topics = question.topics;
    let mut lines = Vec::new();
    let mut title = Vec::new();
    // „Ce s-a vorbit despre pachet?”: looked for in everything that was said, not only today.
    if !question.keywords.is_empty() && !question.dated {
        let (worker, words) = (files.clone(), question.keywords.clone());
        let found = blocking(move || {
            let db = open(&worker.db, false).ok()?;
            Some(search::spoken(&db).unwrap_or_default().into_iter().filter(|s| mentions(&s.text, &words)).collect::<Vec<_>>())
        })
        .await
        .unwrap_or_default();
        if !found.is_empty() {
            title.push(if ro { "Spus pe înregistrări".to_owned() } else { "Said on the recordings".to_owned() });
            lines.extend(found.iter().skip(found.len().saturating_sub(8)).map(|s| quote(s.at as f64, &s.text, ro, true)));
        }
    }
    let answered = !lines.is_empty() && (topics.none() || topics == Topics { voices: true, ..Topics::default() });
    if topics.status && !question.dated || topics.general && !question.dated {
        title.push(if ro { "Acum".to_owned() } else { "Now".to_owned() });
        let state = state_lines(files, ro).await;
        // For a summary of the day, the first line is enough.
        lines.extend(state.into_iter().take(if topics.status { 7 } else { 1 }));
    }
    let only_state = topics.status && !question.dated && topics == Topics { status: true, ..Topics::default() };
    if !answered && !only_state {
        let start = Local.from_local_datetime(&question.from).earliest()?.timestamp();
        let end = Local.from_local_datetime(&question.to).earliest()?.timestamp();
        let worker = files.clone();
        let day = blocking(move || gather(&worker, user, start, end)).await?;
        let name = day_name(question.from.date(), ro);
        let whole = question.from.hour() == 0 && question.to.hour() == 0;
        title.push(if whole { name } else { format!("{name}, {}–{}", question.from.format("%H:%M"), question.to.format("%H:%M")) });
        lines.extend(day_lines(&day, &question));
    }
    lines.truncate(MAX_LINES);
    Some(Facts { romanian: ro, title: title.join(" · "), lines })
}

// ----------------------------------------------------------------- model

fn prompt(facts: &Facts) -> String {
    // The instructions first and always the same: the model keeps them read between questions.
    let rules = if facts.romanian {
        "Ești asistentul unui server de acasă. Răspunzi în română, natural și scurt, în cel mult 3 propoziții. Folosești DOAR datele de mai jos și nu inventezi nimic. \
         Dacă răspunsul nu e în date, spui că nu apare în datele serverului.\n\nDate — "
    } else {
        "You are the assistant of a home server. You answer in English, naturally and briefly, in at most 3 sentences. You use ONLY the data below and never invent anything. \
         If the answer is not in the data, you say that the server has no data about it.\n\nData — "
    };
    let mut brief = String::new();
    for line in &facts.lines {
        if brief.chars().count() + line.text.chars().count() > MAX_BRIEF {
            break;
        }
        brief.push_str("\n- ");
        brief.push_str(&line.text);
    }
    format!("{rules}{}:{brief}", facts.title)
}

/// Sends the model's words to `out` as they come. `Err`: what to tell the user.
async fn tell(out: &mut tokio::io::DuplexStream, payload: &Value) -> Result<(), &'static str> {
    const SILENT: &str = "The AI model did not answer.";
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new()).build_http::<Body>();
    let request = Request::builder()
        .method("POST")
        .uri(format!("http://127.0.0.1:{}/v1/chat/completions", ai::llama_port()))
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .map_err(|_| SILENT)?;
    let response = timeout(Duration::from_secs(300), client.request(request)).await.map_err(|_| SILENT)?.map_err(|_| SILENT)?;
    if !response.status().is_success() {
        return Err(SILENT);
    }
    let mut body = response.into_body();
    let (mut pending, mut wrote) = (Vec::<u8>::new(), false);
    while let Some(frame) = timeout(Duration::from_secs(300), body.frame()).await.map_err(|_| SILENT)? {
        let Ok(data) = frame.map_err(|_| SILENT)?.into_data() else { continue };
        pending.extend_from_slice(&data);
        while let Some(end) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            let Some(event) = line.strip_prefix(b"data: ").and_then(|text| serde_json::from_slice::<Value>(text).ok()) else { continue };
            if let Some(words) = event["choices"][0]["delta"]["content"].as_str().filter(|w| !w.is_empty()) {
                wrote = true;
                // The page was closed: dropping the connection stops the model.
                out.write_all(words.as_bytes()).await.map_err(|_| "")?;
            }
        }
    }
    if wrote { Ok(()) } else { Err(SILENT) }
}

async fn ask(files: Arc<Files>, message: String, facts: Facts) -> Response {
    let Ok(turn) = TURN.try_acquire() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "The AI is still answering another question.");
    };
    let Some(data) = files.uploads.parent().map(std::path::Path::to_path_buf) else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
    };
    ai::mark_activity(&data);
    if let Err(problem) = ai_runtime::start_selected(&data).await {
        return error(StatusCode::SERVICE_UNAVAILABLE, &format!("The AI model could not start: {problem}"));
    }
    let payload = json!({
        "messages": [{"role": "system", "content": prompt(&facts)}, {"role": "user", "content": message}],
        "temperature": 0.1, "top_p": 0.8, "max_tokens": 140, "stream": true, "cache_prompt": true,
    });
    let (mut writer, reader) = tokio::io::duplex(16 * 1024);
    tokio::spawn(async move {
        let _turn = turn;
        match tell(&mut writer, &payload).await {
            Ok(()) | Err("") => {}
            // After the start of the answer there is no status code left to use.
            Err(problem) => {
                let _ = writer.write_all(format!("\n[{problem}]").as_bytes()).await;
            }
        }
        ai::mark_activity(&data);
    });
    let mut response = Response::new(Body::from_stream(tokio_util::io::ReaderStream::new(reader)));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let words = match (req.method(), req.uri().path()) {
        (&Method::POST, "/api/ai/facts") => false,
        (&Method::POST, "/api/ai/ask") => true,
        _ => return Err(req),
    };
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let Ok((parts, body)) = crate::auth::buffer(req).await else {
        return Ok(error(StatusCode::BAD_REQUEST, "The request is incomplete."));
    };
    let (worker, user_id) = (files.clone(), session.user_id);
    match blocking(move || find_user(&*open(&worker.db, false).ok()?, user_id)).await {
        None => return Ok(error(StatusCode::SERVICE_UNAVAILABLE, "The database is not responding.")),
        Some(Some(user)) if user.active && user.role == "admin" => {}
        Some(Some(user)) if user.active => return Ok(error(StatusCode::FORBIDDEN, "Administrator access required")),
        Some(_) => return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required")),
    }
    let message = crate::auth::json_object(&parts.headers, &body)
        .and_then(|p| Some(p.get("message")?.as_str()?.trim().to_owned()))
        .filter(|text| !text.is_empty() && text.chars().count() <= 300);
    let Some(message) = message else {
        return Ok(error(StatusCode::BAD_REQUEST, "Ask in at most 300 characters."));
    };
    let mut response = match facts(&files, user_id, &message).await {
        None => error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
        Some(facts) if words => ask(files.clone(), message, facts).await,
        Some(facts) => {
            let lines: Vec<Value> = facts.lines.iter().map(|line| json!({"text": line.text, "link": line.link})).collect();
            Json(json!({"language": if facts.romanian { "ro" } else { "en" }, "title": facts.title, "lines": lines})).into_response()
        }
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thursday evening.
    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(20, 43, 0).unwrap()
    }

    fn span(text: &str) -> String {
        let question = understand(text, now());
        format!("{} {}", question.from.format("%d.%m %H"), question.to.format("%d.%m %H"))
    }

    #[test]
    fn the_time_asked_for() {
        assert_eq!(span("Ce s-a întâmplat azi?"), "24.12 00 25.12 00");
        assert_eq!(span("what happened yesterday"), "23.12 00 24.12 00");
        assert_eq!(span("Ce s-a vorbit alaltăieri?"), "22.12 00 23.12 00");
        assert_eq!(span("a umblat cineva la telefon aseară?"), "23.12 18 24.12 00");
        assert_eq!(span("ce s-a auzit azi-noapte?"), "23.12 22 24.12 07");
        assert_eq!(span("anything last night?"), "23.12 22 24.12 07");
        assert_eq!(span("marți dimineață"), "22.12 05 22.12 12");
        assert_eq!(span("joi"), "24.12 00 25.12 00");
        assert_eq!(span("ce a fost vineri"), "18.12 00 19.12 00");
        assert_eq!(span("pe 5 decembrie"), "05.12 00 06.12 00");
        assert_eq!(span("on december 30th"), "30.12 00 31.12 00");
        assert_eq!(understand("on december 30th", now()).from.year(), 2025);
        // „mai” is not May here, and tomorrow's date does not exist yet.
        assert_eq!(span("mai e ceva de făcut?"), "24.12 00 25.12 00");
        assert!(!understand("mai e ceva de făcut?", now()).dated);
    }

    #[test]
    fn what_is_asked() {
        let topics = |text: &str| understand(text, now()).topics;
        assert_eq!(topics("Ce s-a vorbit azi?"), Topics { voices: true, ..Topics::default() });
        assert_eq!(topics("A mișcat cineva telefonul?"), Topics { touch: true, ..Topics::default() });
        assert_eq!(topics("Is everything ok?"), Topics { status: true, ..Topics::default() });
        assert_eq!(topics("câte poze am făcut ieri"), Topics { photos: true, ..Topics::default() });
        assert_eq!(topics("Ce s-a întâmplat ieri?"), Topics { general: true, ..Topics::default() });
        assert!(topics("Când ajunge pachetul?").none());
        assert_eq!(understand("Când ajunge pachetul?", now()).keywords, ["ajun", "pachet"]);
        assert!(understand("Ce s-a întâmplat azi la server?", now()).keywords.is_empty());
        for (text, romanian) in [("Ce s-a intamplat azi?", true), ("What happened today?", false), ("status", true), ("Is it hot?", false), ("mișcare", true)] {
            assert_eq!(understand(text, now()).romanian, romanian, "{text}");
        }
    }

    #[test]
    fn words_with_other_endings() {
        let keywords = understand("Când ajunge pachetul?", now()).keywords;
        assert!(mentions("Pachetele vin mâine.", &keywords));
        assert!(!mentions("Am împachetat tot.", &keywords));
        assert!(!mentions("orice", &[]));
    }

    #[test]
    fn romanian_numbers() {
        let photos = |n| many(true, n, ("o poză", "poze"), ("one photo", "photos"));
        assert_eq!([0, 1, 2, 19, 20, 101, 119, 120].map(photos),
                   ["0 poze", "o poză", "2 poze", "19 poze", "20 de poze", "101 poze", "119 poze", "120 de poze"]);
        assert_eq!(day_name(now().date(), true), "joi, 24 decembrie 2026");
        assert_eq!(day_name(now().date(), false), "Thursday, 24 December 2026");
    }

    #[test]
    fn the_model_reads_little() {
        let line = || Line { text: "x".repeat(200), link: None };
        let facts = Facts { romanian: true, title: "azi".into(), lines: (0..14).map(|_| line()).collect() };
        assert!(prompt(&facts).chars().count() < MAX_BRIEF + 400);
        assert_eq!(cut("abcdef", 3), "abc…");
    }
}
