//! Accounts from the terminal of the phone: `cloud-server user …`. This is how the first
//! administrator is made, and the way back in for someone who forgot the password.

use crate::{
    auth,
    files::{isoformat, open},
};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

const USAGE: &str = "Usage: cloud-server user <command>
  create NAME [--role admin|user]   add an account; the password is asked
  list                              show the accounts
  set-password NAME                 choose a new password
  set-role NAME admin|user
  activate NAME | deactivate NAME
Add --stdin to read the password from standard input.";

fn password(from_stdin: bool) -> Result<String, String> {
    if from_stdin {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
        return Ok(line.trim_end_matches(['\n', '\r']).to_owned());
    }
    let first = crate::kit::ask("Password (at least 12 characters, not shown while typing): ")?;
    if crate::kit::ask("The same password again: ")? != first {
        return Err("The passwords are different.".into());
    }
    Ok(first)
}

fn hash(password: &str) -> Result<String, String> {
    auth::validate_password(password)?;
    auth::generate_hash(password).ok_or("The password could not be prepared.".into())
}

fn find(db: &Connection, name: &str) -> Result<(i64, String, bool), String> {
    db.query_row("SELECT id, role, is_active FROM users WHERE username = ?1 COLLATE NOCASE", [name.trim()], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })
    .optional()
    .map_err(|e| e.to_string())?
    .ok_or(format!("There is no account named {name}."))
}

/// Someone has to remain who can let the others in.
fn last_administrator(db: &Connection, id: i64) -> Result<bool, String> {
    db.query_row("SELECT NOT EXISTS (SELECT 1 FROM users WHERE role = 'admin' AND is_active = 1 AND id <> ?1)", [id], |r| r.get(0))
        .map_err(|e| e.to_string())
}

fn run(data: &Path, arguments: &[&str], from_stdin: bool) -> Result<String, String> {
    let text = |e: rusqlite::Error| e.to_string();
    let db = open(&data.join("cloud-in-buzunar.sqlite3"), true).map_err(text)?;
    match arguments {
        ["create", name] | ["create", name, "--role", "user" | "admin"] => {
            let role = arguments.get(3).copied().unwrap_or("user");
            let name = auth::validate_username(name)?;
            // Before asking for a password that would be of no use.
            if find(&db, &name).is_ok() {
                return Err(format!("There is already an account named {name}."));
            }
            let hash = hash(&password(from_stdin)?)?;
            db.execute(
                "INSERT INTO users (username, password_hash, role, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![name, hash, role, isoformat(Utc::now())],
            )
            .map_err(text)?;
            Ok(format!("The account {name} was created ({role})."))
        }
        ["list"] => {
            let mut statement = db.prepare("SELECT id, username, role, is_active, created_at FROM users ORDER BY username COLLATE NOCASE").map_err(text)?;
            let rows = statement
                .query_map([], |r| {
                    let (id, name, role, active, created): (i64, String, String, bool, String) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
                    Ok(format!("{id:<4} {name:<32} {role:<6} {:<9} {}", if active { "active" } else { "inactive" }, created.get(..10).unwrap_or(&created)))
                })
                .map_err(text)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(text)?;
            Ok(if rows.is_empty() { "There are no accounts yet.".into() } else { rows.join("\n") })
        }
        ["set-password", name] => {
            let (id, ..) = find(&db, name)?;
            let hash = hash(&password(from_stdin)?)?;
            db.execute("UPDATE users SET password_hash = ?1 WHERE id = ?2", params![hash, id]).map_err(text)?;
            Ok(format!("The password of {name} was changed."))
        }
        ["set-role", name, role @ ("admin" | "user")] => {
            let (id, before, active) = find(&db, name)?;
            if before == "admin" && *role == "user" && active && last_administrator(&db, id)? {
                return Err("This is the only administrator. Make another one first.".into());
            }
            db.execute("UPDATE users SET role = ?1 WHERE id = ?2", params![role, id]).map_err(text)?;
            Ok(format!("{name} is now: {role}."))
        }
        [action @ ("activate" | "deactivate"), name] => {
            let (id, role, active) = find(&db, name)?;
            let on = *action == "activate";
            if !on && active && role == "admin" && last_administrator(&db, id)? {
                return Err("This is the only administrator. Make another one first.".into());
            }
            db.execute("UPDATE users SET is_active = ?1 WHERE id = ?2", params![on, id]).map_err(text)?;
            Ok(format!("{name} is now {}.", if on { "active" } else { "inactive" }))
        }
        _ => Err(USAGE.into()),
    }
}

pub fn command(data: &Path, arguments: &[String]) -> i32 {
    let from_stdin = arguments.iter().any(|a| a == "--stdin");
    let words: Vec<&str> = arguments.iter().map(String::as_str).filter(|a| *a != "--stdin").collect();
    let ready = std::fs::create_dir_all(data)
        .and_then(|_| crate::db_init::ensure_session_key(data))
        .map_err(|e| e.to_string())
        .and_then(|_| crate::db_init::initialize(data));
    match ready.and_then(|_| run(data, &words, from_stdin)) {
        Ok(done) => {
            println!("{done}");
            0
        }
        Err(problem) => {
            eprintln!("{problem}");
            1
        }
    }
}
