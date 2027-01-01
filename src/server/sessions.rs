//! Browser sessions are local to one dashboard process and one configured HTTPS origin.
use super::error;
use anyhow::{Result, ensure};
use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{COOKIE, SET_COOKIE},
    },
    response::{IntoResponse, Response},
};
use rand::{TryRngCore, rngs::OsRng};
use serde::{
    Deserialize,
    de::{Error, MapAccess, Visitor},
};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

pub(super) const PATH: &str = "/api/v1/session";
const NAME: &str = "__Host-svcmon";
const COOKIE_FLAGS: &str = "Path=/; Secure; HttpOnly; SameSite=Strict";
const CAPACITY: usize = 256;
const SESSION: Duration = Duration::from_secs(12 * 3600);
// Match Chromium's maximum persistent cookie lifetime.
const REMEMBER: Duration = Duration::from_secs(400 * 24 * 3600);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key([u8; 32]);

#[derive(Clone, Copy)]
pub(super) struct Presented(pub Option<Key>);

/// Only the digest is retained. Never select the first of two conflicting cookies.
pub(super) fn cookie(headers: &HeaderMap) -> Result<Option<Key>, ()> {
    let mut key = None;
    for line in headers.get_all(COOKIE) {
        for pair in line.to_str().map_err(|_| ())?.split(';') {
            let (name, value) = pair.trim().split_once('=').ok_or(())?;
            if name.trim() != NAME {
                continue;
            }
            if key.is_some()
                || name != NAME
                || value.len() != 64
                || !value.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(());
            }
            key = Some(Key(Sha256::digest(value.as_bytes()).into()));
        }
    }
    Ok(key)
}

pub(super) struct Sessions {
    pub origin: String,
    // Ordered by issuance. Prune expired entries before evicting the oldest.
    entries: Mutex<VecDeque<(Key, Instant)>>,
}

impl Sessions {
    pub fn new(origin: &str) -> Result<Self> {
        let url = url::Url::parse(origin)?;
        ensure!(
            url.scheme() == "https"
                && url.host().is_some()
                && url.port() != Some(0)
                && url.origin().ascii_serialization() == origin,
            "server.public_origin must be a canonical HTTPS origin without a path"
        );
        Ok(Self {
            origin: origin.to_owned(),
            entries: Mutex::new(VecDeque::new()),
        })
    }

    pub fn matches(&self, host: &str) -> bool {
        self.origin.strip_prefix("https://") == Some(host)
    }

    pub fn valid(&self, key: Key) -> bool {
        let entries = self.entries.lock().unwrap();
        let now = Instant::now();
        entries
            .iter()
            .any(|(id, expires)| *id == key && *expires > now)
    }

    fn revoke(&self, key: Option<Key>) {
        if let Some(key) = key {
            self.entries.lock().unwrap().retain(|(id, _)| *id != key);
        }
    }

    fn issue(&self, previous: Option<Key>, remember: bool) -> Result<String> {
        let mut random = [0u8; 32];
        OsRng.try_fill_bytes(&mut random)?;
        let token = format!("{:x}", Sha256::digest(random));
        let key = Key(Sha256::digest(token.as_bytes()).into());
        let mut entries = self.entries.lock().unwrap();
        let now = Instant::now();
        entries.retain(|(id, expires)| Some(*id) != previous && *expires > now);
        if entries.len() == CAPACITY {
            entries.pop_front();
        }
        entries.push_back((key, now + if remember { REMEMBER } else { SESSION }));
        Ok(token)
    }
}

pub(super) struct Login {
    remember: bool,
}

// A derived struct would accept arrays as well as objects.
impl<'de> Deserialize<'de> for Login {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Login;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object with one remember boolean")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Login, M::Error> {
                if map.next_key::<String>()?.as_deref() != Some("remember") {
                    return Err(M::Error::missing_field("remember"));
                }
                let remember = map.next_value()?;
                if map.next_key::<String>()?.is_some() {
                    return Err(M::Error::custom("unexpected field"));
                }
                Ok(Login { remember })
            }
        }
        de.deserialize_map(Object)
    }
}

fn response(token: &str, max_age: Option<u64>) -> Response {
    let mut value = format!("{NAME}={token}; {COOKIE_FLAGS}");
    if let Some(seconds) = max_age {
        value.push_str(&format!("; Max-Age={seconds}"));
    }
    let mut cookie = HeaderValue::from_str(&value).expect("fixed flags and hexadecimal token");
    cookie.set_sensitive(true);
    (StatusCode::NO_CONTENT, [(SET_COOKIE, cookie)]).into_response()
}

pub(super) async fn login(
    State(sessions): State<Arc<Sessions>>,
    Extension(Presented(previous)): Extension<Presented>,
    payload: Result<Json<Login>, JsonRejection>,
) -> Response {
    let remember = match payload {
        Ok(Json(login)) => login.remember,
        Err(err) => {
            return error(
                err.status(),
                "Expected a JSON object with one remember boolean",
            );
        }
    };
    match sessions.issue(previous, remember) {
        Ok(token) => response(&token, remember.then_some(REMEMBER.as_secs())),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "Could not issue a session"),
    }
}

pub(super) async fn logout(
    State(sessions): State<Arc<Sessions>>,
    Extension(Presented(key)): Extension<Presented>,
) -> Response {
    sessions.revoke(key);
    response("", Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(sessions: &Sessions, remember: bool) -> Key {
        let token = sessions.issue(None, remember).unwrap();
        Key(Sha256::digest(token.as_bytes()).into())
    }

    #[tokio::test(start_paused = true)]
    async fn expiration_is_absolute_and_capacity_evicts_oldest() {
        let sessions = Sessions::new("https://example.org").unwrap();
        let short = issue(&sessions, false);
        let long = issue(&sessions, true);
        tokio::time::advance(SESSION - Duration::from_secs(1)).await;
        assert!(sessions.valid(short));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!sessions.valid(short));
        assert!(sessions.valid(long));
        tokio::time::advance(REMEMBER - SESSION - Duration::from_secs(1)).await;
        assert!(sessions.valid(long));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!sessions.valid(long));
        let oldest = issue(&sessions, true);
        let mut newest = oldest;
        for _ in 0..CAPACITY {
            newest = issue(&sessions, false);
        }
        assert_eq!(sessions.entries.lock().unwrap().len(), CAPACITY);
        assert!(!sessions.valid(oldest));
        assert!(sessions.valid(newest));
    }
}
