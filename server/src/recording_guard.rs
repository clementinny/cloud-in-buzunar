//! Paza înregistrării: observă când sursa ar trebui să înregistreze și nu o mai face, o
//! repornește și lasă o alertă. În decembrie 2026, serviciul video din Android nu a mai răspuns
//! la oprirea unui segment, iar trei zile nimic nu a semnalat asta.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension};

pub const ALERT_KEY: &str = "monitor:recording";
pub const ALERT_TITLE: &str = "Monitoring stopped";
pub const ALERT_MESSAGE: &str = "The monitoring source stopped responding. The server is restarting it.";

/// Cicluri de un minut fără semn de viață până la alertă și prima repornire.
const PATIENCE: u32 = 3;
/// Apoi se mai încearcă din când în când, nu la fiecare minut.
const RETRY_EVERY: u32 = 10;
/// Un segment are 10 minute: după atâtea minute fără niciunul nou, înregistrarea e blocată.
const STALLED_MINUTES: i64 = 35;
const FRESH_SECONDS: i64 = 60;

/// Ce spune baza de date despre înregistrare.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    wanted: bool,
    /// Sursa a vorbit cu serverul în ultimul minut.
    present: bool,
    /// Cineva privește în direct: atunci camera nu înregistrează, intenționat.
    live: bool,
    recording: bool,
    minutes_since_last: Option<i64>,
}

pub fn read(db: &Connection, now: DateTime<Utc>) -> rusqlite::Result<Reading> {
    let age = |text: &str| DateTime::parse_from_rfc3339(text).ok().map(|t| now.signed_duration_since(t));
    let (desired, actual): (String, String) = db
        .query_row("SELECT desired_mode, actual_mode FROM monitor_recording_settings WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .unwrap_or_else(|| ("off".into(), "off".into()));
    let source: Option<(String, String)> = db
        .query_row("SELECT last_seen_at, desired_state FROM monitor_sources ORDER BY created_at DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let last: Option<String> = db.query_row("SELECT max(created_at) FROM monitor_recordings", [], |r| r.get(0))?;
    Ok(Reading {
        wanted: desired != "off",
        present: source.as_ref().and_then(|(seen, _)| age(seen)).is_some_and(|a| a.num_seconds() < FRESH_SECONDS),
        live: source.is_some_and(|(_, state)| state == "live"),
        recording: actual == desired,
        minutes_since_last: last.as_deref().and_then(age).map(|a| a.num_minutes()),
    })
}

#[derive(Default)]
pub struct Guard {
    /// Cicluri la rând fără înregistrare, deși e cerută.
    down: u32,
    /// Cicluri la rând în care totul pare în regulă.
    steady: i64,
}

#[derive(Debug, PartialEq)]
pub struct Verdict {
    pub down: bool,
    pub restart: bool,
}

impl Guard {
    pub fn observe(&mut self, reading: &Reading) -> Verdict {
        let running = reading.present && (reading.live || reading.recording);
        if !reading.wanted || (running && reading.live) {
            *self = Self::default();
        } else if running {
            self.steady += 1;
            let stalled = self.steady >= STALLED_MINUTES && reading.minutes_since_last.is_none_or(|m| m >= STALLED_MINUTES);
            self.down = if stalled { self.down + 1 } else { 0 };
        } else {
            self.steady = 0;
            self.down += 1;
        }
        let down = self.down >= PATIENCE;
        let restart = down && (self.down - PATIENCE) % RETRY_EVERY == 0;
        if restart {
            self.steady = 0;
        }
        Verdict { down, restart }
    }
}

/// Rulează cu root. Repornește numai dacă sursa este chiar acest telefon și nu a fost dezarmată:
/// camera nu pornește niciodată pe un telefon pe care nu a armat-o cineva.
pub fn restart_script(preferences: &str) -> String {
    format!(
        r#"app=ro.cloudinbuzunar.monitor
state=$(cat {preferences})
case $state in
*'name="armed" value="true"'*)
    facing=environment
    case $state in *'name="camera_facing">user<'*) facing=user;; esac
    motion=false
    case $state in *'name="motion_alert_enabled" value="true"'*) motion=true;; esac
    for name in mediaserver $app; do
        pid=$(pidof $name)
        [ -n "$pid" ] && kill -9 $pid
    done
    sleep 3
    am start-foreground-service -n $app/.MonitorService -a $app.ARM --es camera_facing $facing --ez motion_alert_enabled $motion >/dev/null && echo restarted
    ;;
*) echo elsewhere;;
esac"#
    )
}

pub const PREFERENCES: &str = "/data/data/ro.cloudinbuzunar.monitor/shared_prefs/monitor_state.xml";

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: Reading = Reading { wanted: true, present: true, live: false, recording: true, minutes_since_last: Some(4) };

    fn watch(guard: &mut Guard, reading: &Reading, cycles: usize) -> Vec<Verdict> {
        (0..cycles).map(|_| guard.observe(reading)).collect()
    }

    #[test]
    fn a_silent_source_is_reported_and_restarted_now_and_then() {
        let mut guard = Guard::default();
        assert!(watch(&mut guard, &GOOD, 30).iter().all(|v| !v.down));
        let gone = Reading { present: false, ..GOOD };
        let seen = watch(&mut guard, &gone, 25);
        assert_eq!(seen.iter().position(|v| v.down), Some(2));
        let restarts: Vec<_> = seen.iter().enumerate().filter(|(_, v)| v.restart).map(|(i, _)| i).collect();
        assert_eq!(restarts, [2, 12, 22]);
        assert_eq!(guard.observe(&GOOD), Verdict { down: false, restart: false });
        // Sursa răspunde, dar camera nu pornește.
        assert!(watch(&mut guard, &Reading { recording: false, ..GOOD }, 3)[2].restart);
    }

    #[test]
    fn nothing_happens_when_recording_is_off_or_somebody_watches() {
        let mut guard = Guard::default();
        for reading in [
            Reading { wanted: false, present: false, ..GOOD },
            Reading { live: true, recording: false, minutes_since_last: Some(500), ..GOOD },
        ] {
            assert!(watch(&mut guard, &reading, 90).iter().all(|v| !v.down));
        }
    }

    #[test]
    fn a_recorder_that_delivers_nothing_is_stalled() {
        let mut guard = Guard::default();
        // Abia pornită: ultima înregistrare e de acum trei zile, dar primul segment încă se scrie.
        let old = Reading { minutes_since_last: Some(4320), ..GOOD };
        assert!(watch(&mut guard, &old, 34).iter().all(|v| !v.down));
        assert!(watch(&mut guard, &old, 3)[2].restart);
    }

    #[test]
    fn the_database_is_read_as_the_source_writes_it() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE monitor_recording_settings (id INTEGER, desired_mode TEXT, actual_mode TEXT);
             CREATE TABLE monitor_sources (last_seen_at TEXT, desired_state TEXT, created_at TEXT);
             CREATE TABLE monitor_recordings (created_at TEXT);",
        )
        .unwrap();
        let now = DateTime::parse_from_rfc3339("2026-12-28T18:00:00+00:00").unwrap().with_timezone(&Utc);
        assert!(!read(&db, now).unwrap().wanted);
        db.execute_batch(
            "INSERT INTO monitor_recording_settings VALUES (1, 'video', 'video');
             INSERT INTO monitor_sources VALUES ('2026-12-28T17:59:50.123456+00:00', 'armed', '2026-12-28T10:00:00+00:00');
             INSERT INTO monitor_recordings VALUES ('2026-12-28T17:56:00.000001+00:00');",
        )
        .unwrap();
        assert_eq!(read(&db, now).unwrap(), Reading { minutes_since_last: Some(3), ..GOOD });
        db.execute_batch("UPDATE monitor_sources SET last_seen_at = '2026-12-25T16:04:00+00:00'").unwrap();
        assert!(!read(&db, now).unwrap().present);
    }

    #[cfg(unix)]
    #[test]
    fn the_camera_starts_only_on_a_phone_that_was_armed() {
        let folder = std::env::temp_dir().join(format!("guard-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("state.xml");
        let run = |state: &str| {
            std::fs::write(&file, state).unwrap();
            let script = format!(
                "pidof() {{ echo 77; }}; kill() {{ echo \"kill $*\" >&2; }}; sleep() {{ :; }}; am() {{ echo \"am $*\" >&2; }}\n{}",
                restart_script(file.to_str().unwrap())
            );
            let output = std::process::Command::new("sh").arg("-c").arg(script).output().unwrap();
            (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap())
        };
        let (said, done) = run(
            "<map>\n<string name=\"camera_facing\">environment</string>\n<boolean name=\"armed\" value=\"true\" />\n\
             <string name=\"recording_camera_facing\">user</string>\n<boolean name=\"motion_alert_enabled\" value=\"true\" /></map>",
        );
        assert_eq!(said, "restarted\n");
        assert_eq!(
            done,
            "kill -9 77\nkill -9 77\nam start-foreground-service -n ro.cloudinbuzunar.monitor/.MonitorService \
             -a ro.cloudinbuzunar.monitor.ARM --es camera_facing environment --ez motion_alert_enabled true\n"
        );
        assert_eq!(run("<map><boolean name=\"armed\" value=\"false\" /></map>"), ("elsewhere\n".into(), String::new()));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
