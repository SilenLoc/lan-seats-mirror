use actix_web::{App, HttpResponse, HttpServer, Responder, get, middleware::Logger};
use env_logger::Env;

/// Liveness probe used by the Once/Kamal proxy (and ino) before routing traffic.
#[get("/up")]
async fn up() -> impl Responder {
    HttpResponse::Ok().finish()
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

    log::info!("listening on http://{bind_address}:{port}");

    HttpServer::new(|| App::new().wrap(Logger::default()).service(up))
        .bind((bind_address, port))?
        .run()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::{http::StatusCode, test};

    #[actix_web::test]
    async fn up_returns_ok() {
        let app = test::init_service(App::new().service(up)).await;
        let req = test::TestRequest::get().uri("/up").to_request();
        let resp = test::call_service(&app, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }
}
