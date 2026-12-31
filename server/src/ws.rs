//! WebSocket (RFC 6455), the small part that `robot.rs` needs: text, binary, ping and close, without
//! extensions. Written here because the rest of the server does not need a library for it.

use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use sha1::{Digest as _, Sha1};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadHalf, WriteHalf},
    time::timeout,
};

pub type Reader = ReadHalf<TokioIo<Upgraded>>;
pub type Writer = WriteHalf<TokioIo<Upgraded>>;

const TEXT: u8 = 1;
const BINARY: u8 = 2;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;
/// Nobody may keep the other side waiting for ever.
const WRITE: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    /// A ping or its answer: only a sign of life.
    Alive,
}

fn accept_key(key: &str) -> String {
    crate::downloads::base64_standard(&Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()))
}

fn lists(headers: &HeaderMap, name: header::HeaderName, wanted: &str) -> bool {
    headers.get_all(name).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).any(|v| v.trim().eq_ignore_ascii_case(wanted))
}

/// The answer to send, and the connection once it was sent. `None`: not a WebSocket request.
pub fn accept(req: &mut Request) -> Option<(Response, OnUpgrade)> {
    let headers = req.headers();
    let version = headers.get(header::SEC_WEBSOCKET_VERSION).is_some_and(|v| v == "13");
    let key = headers.get(header::SEC_WEBSOCKET_KEY)?.to_str().ok().filter(|k| k.len() == 24)?;
    if !version || !lists(headers, header::UPGRADE, "websocket") || !lists(headers, header::CONNECTION, "upgrade") {
        return None;
    }
    let answer = HeaderValue::from_str(&accept_key(key)).ok()?;
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let out = response.headers_mut();
    out.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    out.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    out.insert(header::SEC_WEBSOCKET_ACCEPT, answer);
    Some((response, hyper::upgrade::on(req)))
}

pub async fn open(upgrade: OnUpgrade) -> Option<(Reader, Writer)> {
    let connection = timeout(Duration::from_secs(10), upgrade).await.ok()?.ok()?;
    Some(tokio::io::split(TokioIo::new(connection)))
}

fn wrong(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}

/// The next message of a client, at most `most` bytes long; an error also when it says goodbye.
/// Not cancel safe: it belongs in a task of its own.
pub async fn read(from: &mut (impl AsyncRead + Unpin), most: usize) -> io::Result<Message> {
    let mut kind = 0;
    let mut whole = Vec::new();
    loop {
        let mut head = [0u8; 2];
        from.read_exact(&mut head).await?;
        let (last, code) = (head[0] & 0x80 != 0, head[0] & 0x0f);
        if head[0] & 0x70 != 0 || head[1] & 0x80 == 0 {
            return Err(wrong("unknown extension or unmasked data"));
        }
        let length = match head[1] & 0x7f {
            126 => from.read_u16().await? as usize,
            127 => usize::try_from(from.read_u64().await?).map_err(|_| wrong("too long"))?,
            short => short as usize,
        };
        let control = code >= CLOSE;
        if control && (length > 125 || !last) || length > most.saturating_sub(if control { 0 } else { whole.len() }).max(if control { 125 } else { 0 }) {
            return Err(wrong("too long"));
        }
        let mut mask = [0u8; 4];
        from.read_exact(&mut mask).await?;
        let mut data = vec![0u8; length];
        from.read_exact(&mut data).await?;
        for (i, byte) in data.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
        match code {
            // Our own pings carry nothing that has to be compared, and nobody has to answer theirs:
            // both the robot and the browsers only answer.
            PING | PONG => return if kind == 0 { Ok(Message::Alive) } else { Err(wrong("ping inside a message")) },
            CLOSE => return Err(io::ErrorKind::UnexpectedEof.into()),
            0 if kind != 0 => {}
            TEXT | BINARY if kind == 0 => kind = code,
            _ => return Err(wrong("unexpected frame")),
        }
        whole.append(&mut data);
        if last {
            return if kind == TEXT {
                String::from_utf8(whole).map(Message::Text).map_err(|_| wrong("not UTF-8"))
            } else {
                Ok(Message::Binary(whole))
            };
        }
    }
}

async fn write(to: &mut (impl AsyncWrite + Unpin), code: u8, data: &[u8]) -> io::Result<()> {
    let mut frame = Vec::with_capacity(data.len() + 10);
    frame.push(0x80 | code);
    match data.len() {
        short @ 0..=125 => frame.push(short as u8),
        middle @ 126..=0xffff => {
            frame.push(126);
            frame.extend_from_slice(&(middle as u16).to_be_bytes());
        }
        long => {
            frame.push(127);
            frame.extend_from_slice(&(long as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(data);
    timeout(WRITE, async {
        to.write_all(&frame).await?;
        to.flush().await
    })
    .await?
}

pub async fn text(to: &mut (impl AsyncWrite + Unpin), text: &str) -> io::Result<()> {
    write(to, TEXT, text.as_bytes()).await
}

pub async fn binary(to: &mut (impl AsyncWrite + Unpin), data: &[u8]) -> io::Result<()> {
    write(to, BINARY, data).await
}

pub async fn ping(to: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
    write(to, PING, b"").await
}

/// 1000 is an ordinary end; 4000 and above are for the page to explain.
pub async fn close(to: &mut (impl AsyncWrite + Unpin), code: u16) {
    let _ = write(to, CLOSE, &code.to_be_bytes()).await;
    let _ = timeout(WRITE, to.shutdown()).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(first: u8, data: &[u8]) -> Vec<u8> {
        let mask = [0x11, 0x22, 0x33, 0x44];
        let mut frame = vec![first];
        match data.len() {
            n @ 0..=125 => frame.push(0x80 | n as u8),
            n @ 126..=0xffff => {
                frame.push(0xfe);
                frame.extend((n as u16).to_be_bytes());
            }
            n => {
                frame.push(0xff);
                frame.extend((n as u64).to_be_bytes());
            }
        }
        frame.extend(mask);
        frame.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        frame
    }

    async fn all(bytes: &[u8], most: usize) -> Vec<Result<Message, io::ErrorKind>> {
        let mut from = bytes;
        let mut out = Vec::new();
        loop {
            let next = read(&mut from, most).await.map_err(|e| e.kind());
            let end = next.is_err();
            out.push(next);
            if end {
                return out;
            }
        }
    }

    #[test]
    fn the_key_of_the_standard() {
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[tokio::test]
    async fn messages() {
        let picture = vec![7u8; 70_000];
        let bytes = [client(0x81, b"M 60 0 5"), client(0x8a, b""), client(0x82, &picture), client(0x01, b"ca"), client(0x80, b"dru"), client(0x88, b"")].concat();
        let end = Err(io::ErrorKind::UnexpectedEof);
        assert_eq!(
            all(&bytes, 100_000).await,
            [Ok(Message::Text("M 60 0 5".into())), Ok(Message::Alive), Ok(Message::Binary(picture)), Ok(Message::Text("cadru".into())), end]
        );
    }

    #[tokio::test]
    async fn refused() {
        let invalid = [Err(io::ErrorKind::InvalidData)];
        assert_eq!(all(&client(0x82, &[0; 101]), 100).await, invalid);
        assert_eq!(all(&[client(0x02, &[0; 60]), client(0x80, &[0; 60])].concat(), 100).await, invalid);
        assert_eq!(all(&client(0x81, &[0xff]), 100).await, invalid);
        assert_eq!(all(&client(0x80, b"alone"), 100).await, invalid);
        assert_eq!(all(&client(0xc1, b"packed"), 100).await, invalid);
        assert_eq!(all(&[0x81, 0x01, b'x'], 100).await, invalid, "not masked");
        assert_eq!(all(&[0x82, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff], 100).await, invalid);
        assert_eq!(all(&client(0x81, b"cut")[..7], 100).await, [Err(io::ErrorKind::UnexpectedEof)]);
    }

    #[tokio::test]
    async fn written() {
        let mut out = Vec::new();
        text(&mut out, "S").await.unwrap();
        ping(&mut out).await.unwrap();
        binary(&mut out, &[9; 300]).await.unwrap();
        assert_eq!(out[..5], [0x81, 1, b'S', 0x89, 0]);
        assert_eq!(out[5..9], [0x82, 126, 1, 44]);
        assert_eq!(out.len(), 309);
    }
}
