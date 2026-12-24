//! Mesaje private (etapa 7a): contactele și conversația (cerute la 3 s de pagina Mesaje) și
//! trimiterea, cu aceeași criptare ca app/message_crypto.py.
//!
//! Format: `aes256ctr-hmacsha256:v1:` + base64url(0x01 ‖ nonce[16] ‖ AES-256-CTR ‖ HMAC-SHA256[32]).
//! Cheile: HMAC-SHA256(cheia din `message-encryption-key`, eticheta v1). Contorul CTR e nonce-ul
//! ca întreg big-endian pe 128 de biți, ca `pyaes.Counter`. Un mesaj care nu poate fi decriptat
//! trimite cererea la Python înainte de orice scriere (Python ar răspunde 500).

use crate::files::{Files, User, blocking, error, find_user, id, isoformat, open, query_param, refresh};
use aes::cipher::{KeyIvInit, StreamCipher, generic_array::GenericArray};
use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use hmac::{Hmac, Mac};
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::Sha256;
use std::{path::Path, sync::Arc};

type Aes256Ctr = ctr::Ctr128BE<aes::Aes256>;
type HmacSha256 = Hmac<Sha256>;

const PREFIX: &str = "aes256ctr-hmacsha256:v1:";
const VERSION: u8 = 1;

pub(crate) struct Keys {
    encryption: [u8; 32],
    authentication: [u8; 32],
}

fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC acceptă orice cheie");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// base64url cu completare `=`, ca `base64.urlsafe_b64encode`.
fn b64_padded(data: &[u8]) -> String {
    let mut text = crate::web::b64_encode(data);
    while text.len() % 4 != 0 {
        text.push('=');
    }
    text
}

/// Doar forma canonică (alfabet url-safe, completare corectă); altfel `None` și răspunde Python.
fn b64_unpadded(text: &str) -> Option<Vec<u8>> {
    if text.len() % 4 != 0 {
        return None;
    }
    let body = text.trim_end_matches('=');
    if text.len() - body.len() > 2 || !body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return None;
    }
    crate::web::b64_decode(body)
}

/// `load_master_key()` + `derive_keys()`. Cheia lipsă: Python ar crea-o, deci răspunde Python.
pub(crate) fn load_keys(data: &Path) -> Option<Keys> {
    let raw = std::fs::read(data.join("message-encryption-key")).ok()?;
    let master = b64_unpadded(std::str::from_utf8(raw.trim_ascii()).ok()?)?;
    if master.len() != 32 {
        return None;
    }
    Some(Keys {
        encryption: hmac(&master, b"CloudInBuzunar message encryption v1"),
        authentication: hmac(&master, b"CloudInBuzunar message authentication v1"),
    })
}

/// `decrypt_message_content`; `None`: mesaj invalid (MessageDecryptionError în Python).
pub(crate) fn decrypt(stored: &str, keys: &Keys) -> Option<String> {
    let Some(encoded) = stored.strip_prefix(PREFIX) else {
        return Some(stored.to_owned());
    };
    let token = b64_unpadded(encoded)?;
    if token.len() < 1 + 16 + 32 || token[0] != VERSION {
        return None;
    }
    let (authenticated, signature) = token.split_at(token.len() - 32);
    let mut mac = HmacSha256::new_from_slice(&keys.authentication).ok()?;
    mac.update(authenticated);
    mac.verify_slice(signature).ok()?;
    let mut content = authenticated[17..].to_vec();
    Aes256Ctr::new(GenericArray::from_slice(&keys.encryption), GenericArray::from_slice(&authenticated[1..17]))
        .apply_keystream(&mut content);
    String::from_utf8(content).ok()
}

/// `encrypt_message_content`.
pub(crate) fn encrypt(content: &str, keys: &Keys) -> Option<String> {
    let mut nonce = [0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut nonce).ok()?;
    let mut data = content.as_bytes().to_vec();
    Aes256Ctr::new(GenericArray::from_slice(&keys.encryption), GenericArray::from_slice(&nonce)).apply_keystream(&mut data);
    let mut token = vec![VERSION];
    token.extend_from_slice(&nonce);
    token.extend_from_slice(&data);
    let signature = hmac(&keys.authentication, &token);
    token.extend_from_slice(&signature);
    Some(format!("{PREFIX}{}", b64_padded(&token)))
}

enum Route {
    Contacts,
    Conversation(i64),
    Send(i64),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    if *method == Method::GET && path == "/api/messages/contacts" {
        return Some(Route::Contacts);
    }
    let contact = id(path.strip_prefix("/api/messages/conversations/")?)?;
    match method.as_str() {
        "GET" => Some(Route::Conversation(contact)),
        "POST" => Some(Route::Send(contact)),
        _ => None,
    }
}

const CONTACTS_SQL: &str = "
    SELECT users.id, users.username, users.role,
        COALESCE(SUM(CASE WHEN messages.recipient_id = ?1 AND messages.sender_id = users.id
                          AND messages.read_at IS NULL THEN 1 ELSE 0 END), 0) AS unread_count,
        MAX(messages.id) AS last_message_id,
        (SELECT recent.content FROM private_messages AS recent
          WHERE (recent.sender_id = ?1 AND recent.recipient_id = users.id)
             OR (recent.sender_id = users.id AND recent.recipient_id = ?1)
          ORDER BY recent.id DESC LIMIT 1) AS last_message,
        (SELECT recent.created_at FROM private_messages AS recent
          WHERE (recent.sender_id = ?1 AND recent.recipient_id = users.id)
             OR (recent.sender_id = users.id AND recent.recipient_id = ?1)
          ORDER BY recent.id DESC LIMIT 1) AS last_message_at
    FROM users
    LEFT JOIN private_messages AS messages
        ON (messages.sender_id = ?1 AND messages.recipient_id = users.id)
        OR (messages.sender_id = users.id AND messages.recipient_id = ?1)
    WHERE users.is_active = 1 AND users.id != ?1
    GROUP BY users.id, users.username, users.role
    ORDER BY last_message_id IS NULL, last_message_id DESC, users.username COLLATE NOCASE";

fn contacts(files: &Files, user: &User, keys: &Keys) -> Option<Response> {
    let db = open(&files.db, false).ok()?;
    let mut statement = db.prepare(CONTACTS_SQL).ok()?;
    let rows = statement
        .query_map([user.id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let mut found = Vec::new();
    for (contact, username, role, unread, last, at) in rows {
        let last = match last {
            None => None,
            Some(stored) => {
                // Mesaj nedecriptabil: în Python, excepție netratată (500).
                let Some(text) = decrypt(&stored, keys) else {
                    return Some(crate::fallback::server_error());
                };
                Some(if text.chars().count() > 160 { format!("{}...", text.chars().take(157).collect::<String>()) } else { text })
            }
        };
        found.push(json!({"id": contact, "username": username, "role": role, "unread_count": unread,
                          "last_message": last, "last_message_at": at}));
    }
    Some(Json(json!({"count": found.len(), "contacts": found})).into_response())
}

fn message_json(row: (i64, i64, i64, String, String, Option<String>), user: i64) -> Value {
    let (message, sender, recipient, content, created, read) = row;
    json!({"id": message, "sender_id": sender, "recipient_id": recipient, "content": content,
           "created_at": created, "read_at": read, "is_mine": sender == user})
}

fn conversation(files: &Files, user: &User, contact: i64, query: Option<&str>, keys: &Keys) -> Option<Response> {
    // `int(after_value)`; `ValueError` sau valoare negativă: 400.
    let after = match query_param(query, "after_id")? {
        None => None,
        Some(text) => match crate::multipart::python_int(Some(&text)) {
            Ok(after) if after >= 0 => Some(after),
            _ => return Some(error(StatusCode::BAD_REQUEST, "Invalid message ID")),
        },
    };
    if user.id == contact {
        return Some(error(StatusCode::NOT_FOUND, "The conversation is not available."));
    }
    let mut db = open(&files.db, true).ok()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).ok()?;
    let found = tx
        .query_row("SELECT id, username, role FROM users WHERE id = ?1 AND is_active = 1", [contact], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })
        .optional()
        .ok()?;
    let Some((contact_id, username, role)) = found else {
        return Some(error(StatusCode::NOT_FOUND, "The user is not available."));
    };
    tx.execute(
        "UPDATE private_messages SET read_at = ?1 WHERE sender_id = ?2 AND recipient_id = ?3 AND read_at IS NULL",
        params![isoformat(Utc::now()), contact, user.id],
    )
    .ok()?;
    let columns = "id, sender_id, recipient_id, content, created_at, read_at";
    let pair = "(sender_id = ?1 AND recipient_id = ?2) OR (sender_id = ?2 AND recipient_id = ?1)";
    let sql = match after {
        None => format!(
            "SELECT * FROM (SELECT {columns} FROM private_messages WHERE {pair} ORDER BY id DESC LIMIT 100) ORDER BY id ASC"
        ),
        Some(_) => format!("SELECT {columns} FROM private_messages WHERE ({pair}) AND id > ?3 ORDER BY id ASC LIMIT 100"),
    };
    let rows = {
        let mut statement = tx.prepare(&sql).ok()?;
        let map = |r: &rusqlite::Row<'_>| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?, r.get(4)?, r.get(5)?))
        };
        match after {
            None => statement.query_map(params![user.id, contact], map),
            Some(after) => statement.query_map(params![user.id, contact, after], map),
        }
        .ok()?
        .collect::<Result<Vec<(i64, i64, i64, String, String, Option<String>)>, _>>()
        .ok()?
    };
    let mut messages = Vec::new();
    for (message, sender, recipient, stored, created, read) in rows {
        // Mesaj nedecriptabil: Python a marcat deja mesajele citite, apoi dă 500.
        let Some(content) = decrypt(&stored, keys) else {
            tx.commit().ok()?;
            return Some(crate::fallback::server_error());
        };
        messages.push(message_json((message, sender, recipient, content, created, read), user.id));
    }
    tx.commit().ok()?;
    Some(Json(json!({"contact": {"id": contact_id, "username": username, "role": role}, "messages": messages})).into_response())
}

fn send(files: &Files, user: &User, contact: i64, payload: &Map<String, Value>, keys: &Keys) -> Option<Response> {
    let bad = |message: &str| Some(error(StatusCode::BAD_REQUEST, message));
    if contact == user.id {
        return bad("You cannot send messages to yourself.");
    }
    let mut db = open(&files.db, true).ok()?;
    let active = |db: &rusqlite::Connection| {
        db.query_row("SELECT id FROM users WHERE id = ?1 AND is_active = 1", [contact], |r| r.get::<_, i64>(0))
            .optional()
            .ok()
    };
    if active(&db)?.is_none() {
        return Some(error(StatusCode::NOT_FOUND, "The user is not available."));
    }
    let Some(Value::String(content)) = payload.get("content") else {
        return bad("The message must be text.");
    };
    if content.chars().any(|c| ('\u{1c}'..='\u{1f}').contains(&c)) {
        return None;
    }
    let content = content.trim();
    if content.is_empty() {
        return bad("The message cannot be empty.");
    }
    if content.chars().count() > 2000 {
        return bad("The message cannot exceed 2000 characters.");
    }
    let encrypted = encrypt(content, keys)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).ok()?;
    if active(&tx)?.is_none() {
        return bad("The user is not available.");
    }
    let created = isoformat(Utc::now());
    tx.execute(
        "INSERT INTO private_messages (sender_id, recipient_id, content, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![user.id, contact, encrypted, created],
    )
    .ok()?;
    let message = tx.last_insert_rowid();
    let read: Option<String> = tx.query_row("SELECT read_at FROM private_messages WHERE id = ?1", [message], |r| r.get(0)).ok()?;
    tx.commit().ok()?;
    let row = (message, user.id, contact, content.to_owned(), created, read);
    Some((StatusCode::CREATED, Json(json!({"message": message_json(row, user.id)}))).into_response())
}

/// `Err(req)`: cererea merge la Python, neschimbată.
pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let Some(route) = parse(req.method(), req.uri().path()) else {
        return Err(req);
    };
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Err(req);
    };
    let (db, user_id) = (files.db.clone(), session.user_id);
    let Some(user) = blocking(move || find_user(&*open(&db, false).ok()?, user_id)?).await.filter(|u| u.active) else {
        return Err(req);
    };
    let query = req.uri().query().map(str::to_owned);
    let response = match route {
        Route::Send(contact) => {
            let (parts, body) = crate::auth::buffer(req).await?;
            let Some(payload) = crate::auth::json_object(&parts.headers, &body) else {
                return Err(Request::from_parts(parts, Body::from(body)));
            };
            let worker = files.clone();
            let result = blocking(move || {
                let keys = load_keys(worker.uploads.parent()?)?;
                send(&worker, &user, contact, &payload, &keys)
            })
            .await;
            match result {
                Some(response) => response,
                None => return Err(Request::from_parts(parts, Body::from(body))),
            }
        }
        route => {
            let worker = files.clone();
            let result = blocking(move || {
                let keys = load_keys(worker.uploads.parent()?)?;
                match route {
                    Route::Contacts => contacts(&worker, &user, &keys),
                    Route::Conversation(contact) => conversation(&worker, &user, contact, query.as_deref(), &keys),
                    Route::Send(_) => None,
                }
            })
            .await;
            match result {
                Some(response) => response,
                None => return Err(req),
            }
        }
    };
    let mut response = response;
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_compatible_tokens() {
        let keys = Keys { encryption: [7; 32], authentication: [9; 32] };
        let token = encrypt("Salut, Ședință 😀", &keys).unwrap();
        assert!(token.starts_with(PREFIX));
        assert_eq!(decrypt(&token, &keys).as_deref(), Some("Salut, Ședință 😀"));
        assert_eq!(decrypt("text vechi necriptat", &keys).as_deref(), Some("text vechi necriptat"));
        // Un caracter din mijloc schimbat sigur (nu la întâmplare, ca să nu coincidă cu originalul).
        let position = PREFIX.len() + 10;
        let original = token.as_bytes()[position];
        let mut broken = token.clone();
        broken.replace_range(position..=position, if original == b'A' { "B" } else { "A" });
        assert_eq!(decrypt(&broken, &keys), None);
        assert_eq!(b64_unpadded(&b64_padded(b"ab")), Some(b"ab".to_vec()));
    }

    #[test]
    fn python_vector() {
        // Generat cu app/message_crypto.py (cheie de test base64url de 32 de octeți 0x01..0x20).
        let master: Vec<u8> = (1..=32).collect();
        let keys = Keys {
            encryption: hmac(&master, b"CloudInBuzunar message encryption v1"),
            authentication: hmac(&master, b"CloudInBuzunar message authentication v1"),
        };
        let token = include_str!("../tests/python-message.txt").trim();
        assert_eq!(decrypt(token, &keys).as_deref(), Some("Mesaj de test: ăîșțâ ✓"));
    }
}
