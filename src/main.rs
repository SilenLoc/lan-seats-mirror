mod admin;
mod assets;
mod auth;
mod cams;
mod db;
mod donations;
mod error;
mod hub;
mod pages;
mod state;
mod store;
#[cfg(test)]
mod tests;
mod views;

use std::path::PathBuf;

use actix_web::{
    App, HttpResponse, HttpServer, Responder, get,
    middleware::{DefaultHeaders, Logger},
    web,
};
use env_logger::Env;

use crate::{
    error::AppError,
    state::{AppState, Config},
};

/// Liveness probe used by the Once/Kamal proxy (and ino) before routing traffic.
#[get("/up")]
async fn up() -> impl Responder {
    HttpResponse::Ok().finish()
}

// Inline styles are allowed only for room plans (grid size and where things sit);
// scripts must come from this server.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
    script-src 'self'; \
    style-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net https://fonts.googleapis.com; \
    font-src https://fonts.gstatic.com; \
    img-src 'self' data:; \
    connect-src 'self'; \
    frame-ancestors 'none'; \
    base-uri 'none'; \
    form-action 'self'";

fn security_headers() -> DefaultHeaders {
    DefaultHeaders::new()
        .add(("Content-Security-Policy", CONTENT_SECURITY_POLICY))
        .add(("X-Content-Type-Options", "nosniff"))
        .add(("Referrer-Policy", "same-origin"))
        .add(("X-Frame-Options", "DENY"))
}

/// Every route of the app. Shared by `main` and the tests.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.app_data(
        web::FormConfig::default()
            .limit(16 * 1024)
            .error_handler(|err, _| AppError::bad_request(format!("Invalid form: {err}")).into()),
    )
    .app_data(
        web::JsonConfig::default()
            .limit(512 * 1024)
            .error_handler(|err, _| AppError::bad_request(format!("Invalid data: {err}")).into()),
    )
    .app_data(
        web::QueryConfig::default()
            .error_handler(|err, _| AppError::bad_request(format!("Invalid link: {err}")).into()),
    )
    .service(up)
    .configure(pages::configure)
    .configure(admin::configure)
    .configure(cams::configure)
    .configure(donations::configure)
    .configure(assets::configure);
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    env_logger::Builder::from_env(Env::default().default_filter_or("info")).init();

    let port = std::env::var("PORT")
        .ok()
        .and_then(|port| port.trim().parse::<u16>().ok())
        .unwrap_or(80);
    let bind_address = std::env::var("BIND_ADDRESS")
        .ok()
        .map(|address| address.trim().to_string())
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| "0.0.0.0".to_string());
    let data_dir = std::env::var("DATA_DIR")
        .ok()
        .filter(|dir| !dir.trim().is_empty())
        .map_or_else(|| PathBuf::from("data"), PathBuf::from);

    std::fs::create_dir_all(&data_dir)?;
    let db_path = data_dir.join("seats.db");
    let conn = db::open(&db_path).map_err(std::io::Error::other)?;
    let config = Config {
        cookie_secure: env_flag("COOKIE_SECURE"),
        trust_proxy: env_flag("TRUST_PROXY"),
        // Comma-separated, e.g. `stun:stun.example.org:3478`. Only needed when
        // people are not on the same network.
        ice_servers: std::env::var("ICE_SERVERS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(String::from)
            .collect(),
    };
    let state = web::Data::new(AppState::new(conn, &config));

    log::info!("database at {}", db_path.display());
    log::info!("listening on http://{bind_address}:{port}");

    HttpServer::new(move || {
        App::new()
            .app_data(state.clone())
            .wrap(security_headers())
            .wrap(Logger::default())
            .configure(configure)
    })
    .bind((bind_address, port))?
    .run()
    .await
}
