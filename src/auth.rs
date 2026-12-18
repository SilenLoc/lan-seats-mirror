use std::{
    fmt::Write as _,
    future::{Ready, ready},
};

use actix_web::{
    FromRequest, HttpRequest,
    cookie::{Cookie, SameSite, time::Duration as CookieDuration},
    dev::Payload,
    http::{
        Method,
        header::{HOST, ORIGIN},
    },
    web,
};
use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{
        SaltString,
        rand_core::{OsRng, RngCore},
    },
};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::{
    error::{AppError, AppResult},
    state::{AppState, now_ms},
};

pub const SESSION_COOKIE: &str = "sid";
const SESSION_DAYS: i64 = 30;

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
}

// ---------- Passwords and tokens ----------

pub fn hash_password(password: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .expect("argon2 with default parameters cannot fail")
        .to_string()
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| {
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// A random, URL-safe token of `bytes` random bytes.
pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buf);
    to_hex(&buf)
}

fn token_hash(token: &str) -> String {
    to_hex(&Sha256::digest(token.as_bytes()))
}

// ---------- Sessions ----------

/// Stores a new session for `user_id` and returns the cookie that carries it.
/// Only a hash of the token is stored, so a copy of the database cannot be used to log in.
pub fn start_session(
    state: &AppState,
    conn: &Connection,
    user_id: i64,
) -> AppResult<Cookie<'static>> {
    let token = random_token(32);
    let now = now_ms();
    conn.execute("DELETE FROM sessions WHERE expires_at < ?1", [now])?;
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
        params![
            token_hash(&token),
            user_id,
            now + SESSION_DAYS * 24 * 60 * 60 * 1000
        ],
    )?;
    Ok(session_cookie(
        state,
        token,
        CookieDuration::days(SESSION_DAYS),
    ))
}

pub fn end_session(conn: &Connection, req: &HttpRequest) -> AppResult<()> {
    if let Some(cookie) = req.cookie(SESSION_COOKIE) {
        conn.execute(
            "DELETE FROM sessions WHERE token_hash = ?1",
            [token_hash(cookie.value())],
        )?;
    }
    Ok(())
}

pub fn removal_cookie(state: &AppState) -> Cookie<'static> {
    session_cookie(state, String::new(), CookieDuration::ZERO)
}

fn session_cookie(state: &AppState, value: String, max_age: CookieDuration) -> Cookie<'static> {
    Cookie::build(SESSION_COOKIE, value)
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(state.cookie_secure)
        .max_age(max_age)
        .finish()
}

pub fn user_by_session(conn: &Connection, token: &str) -> AppResult<Option<User>> {
    Ok(conn
        .query_row(
            "SELECT u.id, u.username, u.display_name, u.is_admin
               FROM sessions s JOIN users u ON u.id = s.user_id
              WHERE s.token_hash = ?1 AND s.expires_at > ?2",
            params![token_hash(token), now_ms()],
            |r| {
                Ok(User {
                    id: r.get(0)?,
                    username: r.get(1)?,
                    display_name: r.get(2)?,
                    is_admin: r.get(3)?,
                })
            },
        )
        .optional()?)
}

// ---------- Request helpers ----------

fn app_state(req: &HttpRequest) -> AppResult<&web::Data<AppState>> {
    req.app_data::<web::Data<AppState>>()
        .ok_or_else(AppError::internal)
}

fn current_user(req: &HttpRequest) -> AppResult<Option<User>> {
    let state = app_state(req)?;
    match req.cookie(SESSION_COOKIE) {
        Some(cookie) => user_by_session(&state.db(), cookie.value()),
        None => Ok(None),
    }
}

/// Refuses state-changing requests from other sites. Browsers send SameSite=Lax
/// cookies only on same-site requests; on top of that a request is refused when the
/// browser marks it cross-site (`Sec-Fetch-Site`) or its `Origin` is another host.
pub fn check_same_origin(req: &HttpRequest) -> AppResult<()> {
    let state = app_state(req)?;
    let refused = || AppError::forbidden("Cross-site request refused");
    if let Some(site) = req.headers().get("sec-fetch-site")
        && !matches!(site.to_str(), Ok("same-origin" | "none"))
    {
        return Err(refused());
    }
    if let Some(origin) = req.headers().get(ORIGIN) {
        let forwarded = state
            .trust_proxy
            .then(|| req.headers().get("x-forwarded-host"))
            .flatten();
        let host = forwarded
            .or_else(|| req.headers().get(HOST))
            .and_then(|v| v.to_str().ok());
        let origin_host = origin
            .to_str()
            .ok()
            .and_then(|o| o.split_once("://"))
            .map(|(_, rest)| rest);
        if host.is_none() || origin_host != host {
            return Err(refused());
        }
    }
    Ok(())
}

pub fn client_ip(req: &HttpRequest) -> String {
    let trust_proxy = app_state(req).is_ok_and(|s| s.trust_proxy);
    if trust_proxy
        && let Some(ip) = req
            .headers()
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
    {
        return ip.trim().to_string();
    }
    req.peer_addr()
        .map_or_else(|| "unknown".to_string(), |a| a.ip().to_string())
}

fn require_user(req: &HttpRequest) -> AppResult<User> {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        check_same_origin(req)?;
    }
    current_user(req)?.ok_or_else(AppError::unauthorized)
}

// ---------- Extractors ----------

impl FromRequest for User {
    type Error = AppError;
    type Future = Ready<Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _: &mut Payload) -> Self::Future {
        ready(require_user(req))
    }
}

/// A logged-in user who is the admin.
pub struct Admin(pub User);

impl FromRequest for Admin {
    type Error = AppError;
    type Future = Ready<Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _: &mut Payload) -> Self::Future {
        ready(require_user(req).and_then(|user| {
            if user.is_admin {
                Ok(Admin(user))
            } else {
                Err(AppError::forbidden("Only the admin can do that"))
            }
        }))
    }
}

/// The logged-in user, if there is one.
pub struct MaybeUser(pub Option<User>);

impl FromRequest for MaybeUser {
    type Error = AppError;
    type Future = Ready<Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _: &mut Payload) -> Self::Future {
        ready(current_user(req).map(MaybeUser))
    }
}
