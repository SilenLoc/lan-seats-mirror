//! Admin-only pages and actions: rooms and their layout, invites, people and
//! moderation. Every handler takes [`Admin`], which refuses everyone else.

use actix_web::{HttpRequest, HttpResponse, get, post, web};
use serde::Deserialize;

use crate::{
    auth::Admin,
    error::AppResult,
    pages::{Poll, html, unchanged},
    state::{AppState, text, whole},
    store::{self, MAX_GRID},
    views,
};

type Data = web::Data<AppState>;

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(admin_page)
        .service(create_room)
        .service(update_room)
        .service(delete_room)
        .service(room_grid)
        .service(toggle_gap)
        .service(clear_seat)
        .service(create_invite)
        .service(delete_invite)
        .service(people)
        .service(free_seat)
        .service(delete_user)
        .service(clear_messages);
}

/// `https://host` as the browser sees it, for invite links.
fn base_url(req: &HttpRequest) -> String {
    let info = req.connection_info();
    format!("{}://{}", info.scheme(), info.host())
}

#[get("/admin")]
async fn admin_page(req: HttpRequest, state: Data, admin: Admin) -> AppResult<HttpResponse> {
    let version = state.version();
    let conn = state.db();
    Ok(html(&views::admin_page(
        &admin.0,
        &store::rooms(&conn)?,
        &store::invites(&conn)?,
        &store::members(&conn)?,
        version,
        &base_url(&req),
    )))
}

// ---------- Rooms ----------

#[derive(Deserialize)]
struct RoomForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    rows: String,
    #[serde(default)]
    cols: String,
}

impl RoomForm {
    fn parse(&self) -> AppResult<(String, i64, i64)> {
        Ok((
            text(&self.name, "Room name", 1, 60)?,
            whole(self.rows.trim().parse().ok(), "Rows", 1, MAX_GRID)?,
            whole(self.cols.trim().parse().ok(), "Seats per row", 1, MAX_GRID)?,
        ))
    }
}

fn render_rooms(state: &AppState, notice: Option<&str>) -> AppResult<HttpResponse> {
    let version = state.version();
    let rooms = store::rooms(&state.db())?;
    Ok(html(&views::admin_rooms(&rooms, version, notice)))
}

#[post("/admin/rooms")]
async fn create_room(state: Data, _: Admin, form: web::Form<RoomForm>) -> AppResult<HttpResponse> {
    let (name, rows, cols) = form.parse()?;
    store::create_room(&state.db(), &name, rows, cols)?;
    state.changed();
    render_rooms(&state, Some(&format!("Created \"{name}\".")))
}

#[post("/admin/rooms/{id}")]
async fn update_room(
    state: Data,
    _: Admin,
    id: web::Path<i64>,
    form: web::Form<RoomForm>,
) -> AppResult<HttpResponse> {
    let (name, rows, cols) = form.parse()?;
    let evicted = store::update_room(&mut state.db(), id.into_inner(), &name, rows, cols)?;
    state.changed();
    let notice = match evicted {
        0 => format!("Saved \"{name}\"."),
        1 => format!("Saved \"{name}\". 1 person sat outside the room and lost their seat."),
        n => format!("Saved \"{name}\". {n} people sat outside the room and lost their seat."),
    };
    render_rooms(&state, Some(&notice))
}

#[post("/admin/rooms/{id}/delete")]
async fn delete_room(state: Data, _: Admin, id: web::Path<i64>) -> AppResult<HttpResponse> {
    store::delete_room(&state.db(), id.into_inner())?;
    state.changed();
    render_rooms(&state, Some("Room deleted."))
}

fn render_grid(state: &AppState, id: i64) -> AppResult<HttpResponse> {
    let version = state.version();
    let rooms = store::rooms(&state.db())?;
    // A deleted room's grid is swapped for nothing, which also stops its polling.
    Ok(match rooms.iter().find(|r| r.id == id) {
        Some(room) => html(&views::admin_room_grid(room, version)),
        None => html(&maud::html! {}),
    })
}

#[get("/admin/rooms/{id}/grid")]
async fn room_grid(
    state: Data,
    _: Admin,
    id: web::Path<i64>,
    query: web::Query<Poll>,
) -> AppResult<HttpResponse> {
    if query.v == Some(state.version()) {
        return Ok(unchanged());
    }
    render_grid(&state, id.into_inner())
}

#[post("/admin/rooms/{id}/seats/{row}/{col}/toggle")]
async fn toggle_gap(
    state: Data,
    _: Admin,
    path: web::Path<(i64, i64, i64)>,
) -> AppResult<HttpResponse> {
    let (id, row, col) = path.into_inner();
    store::toggle_gap(&mut state.db(), id, (row, col))?;
    state.changed();
    render_grid(&state, id)
}

#[post("/admin/rooms/{id}/seats/{row}/{col}/clear")]
async fn clear_seat(
    state: Data,
    _: Admin,
    path: web::Path<(i64, i64, i64)>,
) -> AppResult<HttpResponse> {
    let (id, row, col) = path.into_inner();
    store::clear_seat(&state.db(), id, (row, col))?;
    state.changed();
    render_grid(&state, id)
}

// ---------- Invites ----------

#[derive(Deserialize)]
struct InviteForm {
    #[serde(default)]
    note: String,
}

#[post("/admin/invites")]
async fn create_invite(
    req: HttpRequest,
    state: Data,
    _: Admin,
    form: web::Form<InviteForm>,
) -> AppResult<HttpResponse> {
    let note = if form.note.trim().is_empty() {
        String::new()
    } else {
        text(&form.note, "Note", 1, 80)?
    };
    let conn = state.db();
    let code = store::create_invite(&conn, &note)?;
    let invites = store::invites(&conn)?;
    drop(conn);
    state.changed();
    Ok(html(&views::admin_invites(
        &invites,
        &base_url(&req),
        Some(&code),
    )))
}

#[post("/admin/invites/{code}/delete")]
async fn delete_invite(
    req: HttpRequest,
    state: Data,
    _: Admin,
    code: web::Path<String>,
) -> AppResult<HttpResponse> {
    let conn = state.db();
    store::delete_invite(&conn, &code)?;
    let invites = store::invites(&conn)?;
    drop(conn);
    state.changed();
    Ok(html(&views::admin_invites(&invites, &base_url(&req), None)))
}

// ---------- People and moderation ----------

fn render_people(state: &AppState, admin: &Admin) -> AppResult<HttpResponse> {
    let version = state.version();
    let members = store::members(&state.db())?;
    Ok(html(&views::admin_people(&members, &admin.0, version)))
}

#[get("/admin/people")]
async fn people(state: Data, admin: Admin, query: web::Query<Poll>) -> AppResult<HttpResponse> {
    if query.v == Some(state.version()) {
        return Ok(unchanged());
    }
    render_people(&state, &admin)
}

#[post("/admin/users/{id}/free-seat")]
async fn free_seat(state: Data, admin: Admin, id: web::Path<i64>) -> AppResult<HttpResponse> {
    store::leave_seat(&state.db(), id.into_inner())?;
    state.changed();
    render_people(&state, &admin)
}

#[post("/admin/users/{id}/delete")]
async fn delete_user(state: Data, admin: Admin, id: web::Path<i64>) -> AppResult<HttpResponse> {
    store::delete_user(&state.db(), &admin.0, id.into_inner())?;
    state.changed();
    render_people(&state, &admin)
}

#[post("/admin/messages/clear")]
async fn clear_messages(state: Data, _: Admin) -> AppResult<HttpResponse> {
    store::clear_messages(&state.db())?;
    state.changed();
    Ok(html(&views::toast("All messages deleted.", false)))
}
