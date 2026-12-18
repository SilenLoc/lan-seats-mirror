//! Static files, compiled into the binary so the image needs no extra files.

use actix_web::{HttpResponse, get, http::header::CACHE_CONTROL, web};

const ASSETS: &[(&str, &str, &str)] = &[
    // htmx 4, copied from the twig project (assets/h.js).
    (
        "h.js",
        "text/javascript; charset=utf-8",
        include_str!("web/h.js"),
    ),
    (
        "planner.js",
        "text/javascript; charset=utf-8",
        include_str!("web/planner.js"),
    ),
    (
        "beamer.js",
        "text/javascript; charset=utf-8",
        include_str!("web/beamer.js"),
    ),
    (
        "cams.js",
        "text/javascript; charset=utf-8",
        include_str!("web/cams.js"),
    ),
    (
        "app.css",
        "text/css; charset=utf-8",
        include_str!("web/app.css"),
    ),
    (
        "homelan.css",
        "text/css; charset=utf-8",
        include_str!("web/homelan.css"),
    ),
    ("logo.svg", "image/svg+xml", include_str!("web/logo.svg")),
    (
        "favicon.svg",
        "image/svg+xml",
        include_str!("web/favicon.svg"),
    ),
];

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(asset);
}

#[get("/static/{name}")]
async fn asset(name: web::Path<String>) -> HttpResponse {
    ASSETS
        .iter()
        .find(|(file, _, _)| *file == name.as_str())
        .map_or_else(
            || HttpResponse::NotFound().body("Not found"),
            |(_, content_type, body)| {
                HttpResponse::Ok()
                    .content_type(*content_type)
                    .insert_header((CACHE_CONTROL, "no-cache"))
                    .body(*body)
            },
        )
}
