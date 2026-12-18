use std::{
    collections::HashMap,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rusqlite::Connection;

use crate::error::{AppError, AppResult};

/// Shared by every request.
pub struct AppState {
    db: Mutex<Connection>,
    /// Bumped on every change, so clients can poll cheaply for "anything new?".
    version: AtomicU64,
    limits: Mutex<HashMap<String, (u32, Instant)>>,
    /// Hash compared against when a username does not exist, so a miss
    /// takes as long as a wrong password.
    pub dummy_hash: String,
    pub cookie_secure: bool,
    pub trust_proxy: bool,
}

pub struct Config {
    pub cookie_secure: bool,
    pub trust_proxy: bool,
}

impl AppState {
    pub fn new(db: Connection, config: &Config) -> Self {
        Self {
            db: Mutex::new(db),
            version: AtomicU64::new(now_ms().cast_unsigned()),
            limits: Mutex::new(HashMap::new()),
            dummy_hash: crate::auth::hash_password("not a real password"),
            cookie_secure: config.cookie_secure,
            trust_proxy: config.trust_proxy,
        }
    }

    pub fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst)
    }

    pub fn changed(&self) {
        self.version.fetch_add(1, Ordering::SeqCst);
    }

    /// Fixed-window limiter: allows `max` hits per `window` for each key.
    pub fn limit(&self, key: &str, max: u32, window: Duration, message: &str) -> AppResult<()> {
        let mut limits = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if limits.len() > 10_000 {
            limits.retain(|_, (_, reset)| *reset > now);
        }
        let entry = limits.entry(key.to_string()).or_insert((0, now + window));
        if entry.1 <= now {
            *entry = (0, now + window);
        }
        entry.0 += 1;
        if entry.0 > max {
            return Err(AppError::too_many(message));
        }
        Ok(())
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

// ---------- Input validation ----------

/// Trims `value` and checks its length in characters.
pub fn text(value: &str, label: &str, min: usize, max: usize) -> AppResult<String> {
    let s = value.trim();
    let len = s.chars().count();
    if len < min || len > max {
        return Err(AppError::bad_request(if len == 0 {
            format!("{label} is required")
        } else {
            format!("{label} must be {min} to {max} characters")
        }));
    }
    Ok(s.to_string())
}

pub fn whole(value: Option<i64>, label: &str, min: i64, max: i64) -> AppResult<i64> {
    match value {
        Some(v) if (min..=max).contains(&v) => Ok(v),
        _ => Err(AppError::bad_request(format!(
            "{label} must be a whole number from {min} to {max}"
        ))),
    }
}

pub fn username(value: &str) -> AppResult<String> {
    let s = text(value, "Username", 3, 32)?.to_lowercase();
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err(AppError::bad_request(
            "Username may only use letters, digits, dot, dash and underscore",
        ));
    }
    Ok(s)
}

pub fn password(value: &str) -> AppResult<&str> {
    let len = value.chars().count();
    if !(8..=200).contains(&len) {
        return Err(AppError::bad_request(
            "Password must be 8 to 200 characters",
        ));
    }
    Ok(value)
}
