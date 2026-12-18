use std::{
    collections::HashMap,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rusqlite::Connection;

use crate::{
    error::{AppError, AppResult},
    hub::CamHub,
};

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
    /// Who is in which cam room. Not stored: it only lives while people are there.
    pub cams: CamHub,
    /// STUN/TURN server URLs handed to browsers in cam rooms. Empty means
    /// direct connections only, which is all a LAN needs.
    pub ice_servers: Vec<String>,
}

pub struct Config {
    pub cookie_secure: bool,
    pub trust_proxy: bool,
    pub ice_servers: Vec<String>,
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
            cams: CamHub::default(),
            ice_servers: config.ice_servers.clone(),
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

/// Smallest and largest donation, in cents.
pub const AMOUNT_MIN: i64 = 50;
pub const AMOUNT_MAX: i64 = 1000 * 100;

/// Parses an amount like `5`, `5.5`, `5.50` or `5,50` into cents.
pub fn amount(value: &str) -> AppResult<i64> {
    let bad = || {
        AppError::bad_request(format!(
            "Amount must be between {}.{:02} and {}",
            AMOUNT_MIN / 100,
            AMOUNT_MIN % 100,
            AMOUNT_MAX / 100
        ))
    };
    let s = value.trim().replace(',', ".");
    let (whole, frac) = s.split_once('.').unwrap_or((&s, ""));
    let digits = |d: &str| d.chars().all(|c| c.is_ascii_digit());
    if whole.is_empty() && frac.is_empty() {
        return Err(AppError::bad_request("Amount is required"));
    }
    if !digits(whole) || !digits(frac) || whole.len() > 7 || frac.len() > 2 {
        return Err(bad());
    }
    let whole: i64 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| bad())?
    };
    let frac: i64 = match frac.len() {
        0 => 0,
        1 => frac.parse::<i64>().map_err(|_| bad())? * 10,
        _ => frac.parse().map_err(|_| bad())?,
    };
    let cents = whole * 100 + frac;
    if !(AMOUNT_MIN..=AMOUNT_MAX).contains(&cents) {
        return Err(bad());
    }
    Ok(cents)
}

#[cfg(test)]
mod tests {
    #[test]
    fn amounts_parse_to_cents() {
        for (input, cents) in [
            ("5", 500),
            ("5.5", 550),
            ("5,50", 550),
            (" 12.05 ", 1205),
            (".5", 50),
            ("1000", 100_000),
            ("5.", 500),
        ] {
            assert_eq!(super::amount(input).unwrap(), cents, "{input}");
        }
        for input in ["", "0", "0.49", "1000.01", "-5", "5.555", "1e3", "abc", "."] {
            assert!(super::amount(input).is_err(), "{input}");
        }
    }
}
