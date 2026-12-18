//! Cam rooms: anyone logged in can open one, join it and stream their camera
//! to everyone else in it. Browsers connect to each other directly (WebRTC);
//! these routes only track who is in a room and relay the connection setup.
//! See [`crate::hub`].

use std::time::{Duration, Instant};

use actix_web::{HttpResponse, get, http::header::CACHE_CONTROL, post, web};
use serde::Deserialize;

use crate::{
    auth::User,
    error::{AppError, AppResult},
    pages::{Poll, html, see_other, unchanged},
    state::{AppState, text},
    store, views,
};

type Data = web::Data<AppState>;

/// Most setup messages one request may carry, and the size of each.
const SIGNALS_MAX: usize = 100;
const SIGNAL_BYTES_MAX: usize = 64 * 1024;

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(cams_page)
        .service(live_cams)
        .service(create)
        .service(close)
        .service(room_page)
        .service(join)
        .service(poll)
        .service(signal)
        .service(leave);
}

/// Drops people whose browser went away without saying so.
fn prune(state: &AppState) {
    if state.cams.prune(Instant::now()) {
        state.changed();
    }
}

fn render_list(state: &AppState, user: &User) -> AppResult<HttpResponse> {
    prune(state);
    let version = state.version();
    let rooms = store::cam_rooms(&state.db())?;
    Ok(html(&views::cam_list(
        user,
        &rooms,
        &state.cams.rooms(),
        version,
    )))
}

#[get("/cams")]
async fn cams_page(state: Data, user: User) -> AppResult<HttpResponse> {
    prune(&state);
    let version = state.version();
    let rooms = store::cam_rooms(&state.db())?;
    Ok(html(&views::cams_page(
        &user,
        &rooms,
        &state.cams.rooms(),
        version,
    )))
}

#[get("/live/cams")]
async fn live_cams(state: Data, user: User, query: web::Query<Poll>) -> AppResult<HttpResponse> {
    prune(&state);
    if query.v == Some(state.version()) {
        return Ok(unchanged());
    }
    render_list(&state, &user)
}

#[derive(Deserialize)]
struct NewCamRoom {
    #[serde(default)]
    name: String,
}

#[post("/cams")]
async fn create(state: Data, user: User, form: web::Form<NewCamRoom>) -> AppResult<HttpResponse> {
    let name = text(&form.name, "Room name", 1, 60)?;
    state.limit(
        &format!("cam-room|{}", user.id),
        5,
        Duration::from_mins(5),
        "You opened a lot of rooms just now. Wait a bit.",
    )?;
    let id = store::create_cam_room(&state.db(), &user, &name)?;
    state.changed();
    Ok(see_other(&format!("/cams/{id}")))
}

/// Closes a room and sends everyone in it out.
#[post("/cams/{id}/delete")]
async fn close(state: Data, user: User, id: web::Path<i64>) -> AppResult<HttpResponse> {
    let id = id.into_inner();
    store::delete_cam_room(&state.db(), &user, id)?;
    state.cams.close_room(id);
    state.changed();
    render_list(&state, &user)
}

#[get("/cams/{id}")]
async fn room_page(state: Data, user: User, id: web::Path<i64>) -> AppResult<HttpResponse> {
    let conn = state.db();
    let room = store::cam_room(&conn, id.into_inner())?;
    let people = store::people(&conn)?;
    drop(conn);
    let ice = serde_json::to_string(&state.ice_servers)?;
    Ok(html(&views::cam_room_page(&user, &room, &people, &ice)))
}

fn json(value: &impl serde::Serialize) -> HttpResponse {
    HttpResponse::Ok()
        .insert_header((CACHE_CONTROL, "no-store"))
        .json(value)
}

#[derive(Deserialize)]
struct JoinBody {
    #[serde(default)]
    video: bool,
    #[serde(default)]
    audio: bool,
}

#[post("/cams/{id}/join")]
async fn join(
    state: Data,
    user: User,
    id: web::Path<i64>,
    body: web::Json<JoinBody>,
) -> AppResult<HttpResponse> {
    let id = id.into_inner();
    // The room must still exist; a closed room cannot be joined again.
    store::cam_room(&state.db(), id)?;
    prune(&state);
    let peer = state.cams.join(id, &user, body.video, body.audio)?;
    state.changed();
    Ok(json(&serde_json::json!({ "peer": peer })))
}

#[derive(Deserialize)]
struct PollQuery {
    peer: String,
    #[serde(default)]
    after: u64,
    video: Option<u8>,
    audio: Option<u8>,
}

/// Keeps the peer in the room and hands it the room and its messages.
/// 410 Gone means the server forgot the peer: it should join again.
#[get("/cams/{id}/poll")]
async fn poll(
    state: Data,
    user: User,
    id: web::Path<i64>,
    query: web::Query<PollQuery>,
) -> AppResult<HttpResponse> {
    prune(&state);
    let Some((update, changed)) = state.cams.poll(
        id.into_inner(),
        &query.peer,
        user.id,
        query.after,
        query.video.map(|v| v != 0),
        query.audio.map(|a| a != 0),
    ) else {
        return Err(gone());
    };
    if changed {
        state.changed();
    }
    Ok(json(&update))
}

fn gone() -> AppError {
    AppError::new(
        actix_web::http::StatusCode::GONE,
        "You are no longer in this cam room",
    )
}

#[derive(Deserialize)]
struct SignalOut {
    to: String,
    data: serde_json::Value,
}

#[derive(Deserialize)]
struct SignalBody {
    peer: String,
    signals: Vec<SignalOut>,
}

#[post("/cams/{id}/signal")]
async fn signal(
    state: Data,
    user: User,
    id: web::Path<i64>,
    body: web::Json<SignalBody>,
) -> AppResult<HttpResponse> {
    let SignalBody { peer, signals } = body.into_inner();
    if signals.len() > SIGNALS_MAX {
        return Err(AppError::bad_request("Too many messages at once"));
    }
    let mut messages = Vec::with_capacity(signals.len());
    for s in signals {
        if s.data.to_string().len() > SIGNAL_BYTES_MAX {
            return Err(AppError::bad_request("Message too large"));
        }
        messages.push((s.to, s.data));
    }
    state
        .cams
        .signal(id.into_inner(), &peer, user.id, messages)?;
    Ok(HttpResponse::NoContent().finish())
}

#[derive(Deserialize)]
struct LeaveBody {
    peer: String,
}

#[post("/cams/{id}/leave")]
async fn leave(
    state: Data,
    user: User,
    id: web::Path<i64>,
    body: web::Json<LeaveBody>,
) -> AppResult<HttpResponse> {
    if state.cams.leave(id.into_inner(), &body.peer, user.id) {
        state.changed();
    }
    Ok(HttpResponse::NoContent().finish())
}
