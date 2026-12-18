//! Admin-only pages and actions: rooms and their layout, invites, people and
//! moderation. Every handler takes [`Admin`], which refuses everyone else.

use actix_web::{
    HttpRequest, HttpResponse, get,
    http::header::{CACHE_CONTROL, LOCATION},
    post, web,
};
use serde::{Deserialize, Serialize};

use crate::{
    auth::Admin,
    error::AppResult,
    pages::{Poll, html, unchanged},
    state::{AppState, text},
    store::{self, Layout, MAX_GRID, MAX_ITEMS, Room, Template},
    views,
};

type Data = web::Data<AppState>;

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(admin_page)
        .service(create_room)
        .service(delete_room)
        .service(room_list)
        .service(old_room_link)
        .service(planner)
        .service(planner_live)
        .service(save_plan)
        .service(clear_seat)
        .service(create_invite)
        .service(delete_invite)
        .service(people)
        .service(free_seat)
        .service(delete_user)
        .service(grant_admin)
        .service(revoke_admin)
        .service(clear_messages);
}

/// `https://host` as the browser sees it, for invite links.
fn base_url(req: &HttpRequest) -> String {
    let info = req.connection_info();
    format!("{}://{}", info.scheme(), info.host())
}

fn see_other(location: &str) -> HttpResponse {
    HttpResponse::SeeOther()
        .insert_header((LOCATION, location))
        .finish()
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
struct NewRoomForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    template: Template,
}

/// Creates a room from a template and opens it in the planner.
#[post("/admin/rooms")]
async fn create_room(
    state: Data,
    _: Admin,
    form: web::Form<NewRoomForm>,
) -> AppResult<HttpResponse> {
    let name = text(&form.name, "Room name", 1, 60)?;
    let id = store::create_room(&state.db(), &name, form.template)?;
    state.changed();
    Ok(see_other(&format!("/admin/rooms/{id}/plan")))
}

#[post("/admin/rooms/{id}/delete")]
async fn delete_room(state: Data, _: Admin, id: web::Path<i64>) -> AppResult<HttpResponse> {
    store::delete_room(&state.db(), id.into_inner())?;
    state.changed();
    let version = state.version();
    let rooms = store::rooms(&state.db())?;
    Ok(html(&views::admin_room_list(&rooms, version)))
}

#[get("/admin/rooms/list")]
async fn room_list(state: Data, _: Admin, query: web::Query<Poll>) -> AppResult<HttpResponse> {
    if query.v == Some(state.version()) {
        return Ok(unchanged());
    }
    let version = state.version();
    let rooms = store::rooms(&state.db())?;
    Ok(html(&views::admin_room_list(&rooms, version)))
}

/// Rooms used to be edited on the admin page; their links lead to the planner now.
#[get("/admin/rooms/{id}")]
async fn old_room_link(_: Admin, id: web::Path<i64>) -> HttpResponse {
    see_other(&format!("/admin/rooms/{}/plan", id.into_inner()))
}

// ---------- Planner ----------

#[derive(Serialize)]
struct SeatedJson {
    row: i64,
    col: i64,
    name: String,
}

/// Who sits where, for the planner to show while it is open.
#[derive(Serialize)]
pub struct LiveJson {
    version: u64,
    seats: Vec<SeatedJson>,
}

impl LiveJson {
    fn new(room: &Room, version: u64) -> Self {
        let mut seats: Vec<_> = room
            .seats
            .iter()
            .map(|(&(row, col), o)| SeatedJson {
                row,
                col,
                name: o.name.clone(),
            })
            .collect();
        seats.sort_by_key(|s| (s.row, s.col));
        Self { version, seats }
    }
}

/// Everything the planner starts with. Rendered into the page as a data attribute.
#[derive(Serialize)]
pub struct PlannerJson<'a> {
    id: i64,
    name: &'a str,
    layout: &'a Layout,
    live: LiveJson,
    max_grid: i64,
    max_items: usize,
}

fn json(value: &impl Serialize) -> HttpResponse {
    HttpResponse::Ok()
        .insert_header((CACHE_CONTROL, "no-store"))
        .json(value)
}

#[get("/admin/rooms/{id}/plan")]
async fn planner(state: Data, admin: Admin, id: web::Path<i64>) -> AppResult<HttpResponse> {
    let version = state.version();
    let room = store::room(&state.db(), id.into_inner())?;
    let data = PlannerJson {
        id: room.id,
        name: &room.name,
        layout: &room.layout,
        live: LiveJson::new(&room, version),
        max_grid: MAX_GRID,
        max_items: MAX_ITEMS,
    };
    Ok(html(&views::planner_page(
        &admin.0,
        &room,
        &serde_json::to_string(&data)?,
    )))
}

#[get("/admin/rooms/{id}/plan/live")]
async fn planner_live(
    state: Data,
    _: Admin,
    id: web::Path<i64>,
    query: web::Query<Poll>,
) -> AppResult<HttpResponse> {
    let version = state.version();
    if query.v == Some(version) {
        return Ok(unchanged());
    }
    let room = store::room(&state.db(), id.into_inner())?;
    Ok(json(&LiveJson::new(&room, version)))
}

#[derive(Deserialize)]
struct PlanBody {
    name: String,
    layout: Layout,
}

#[derive(Serialize)]
struct SavedJson {
    evicted: usize,
    live: LiveJson,
}

#[post("/admin/rooms/{id}/plan")]
async fn save_plan(
    state: Data,
    _: Admin,
    id: web::Path<i64>,
    body: web::Json<PlanBody>,
) -> AppResult<HttpResponse> {
    let id = id.into_inner();
    let PlanBody { name, layout } = body.into_inner();
    let name = text(&name, "Room name", 1, 60)?;
    let layout = layout.validated()?;
    let evicted = store::save_room(&mut state.db(), id, &name, &layout)?;
    state.changed();
    let version = state.version();
    let room = store::room(&state.db(), id)?;
    Ok(json(&SavedJson {
        evicted,
        live: LiveJson::new(&room, version),
    }))
}

/// Removes whoever sits in a seat.
#[post("/admin/rooms/{id}/seats/{row}/{col}/clear")]
async fn clear_seat(
    state: Data,
    _: Admin,
    path: web::Path<(i64, i64, i64)>,
) -> AppResult<HttpResponse> {
    let (id, row, col) = path.into_inner();
    store::clear_seat(&state.db(), id, (row, col))?;
    state.changed();
    let version = state.version();
    let room = store::room(&state.db(), id)?;
    Ok(json(&LiveJson::new(&room, version)))
}

// ---------- Invites ----------

#[derive(Deserialize)]
struct InviteForm {
    #[serde(default)]
    note: String,
    /// A checkbox: present (any value) when ticked.
    #[serde(default)]
    reusable: Option<String>,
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
    let code = store::create_invite(&conn, &note, form.reusable.is_some())?;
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

#[post("/admin/users/{id}/grant-admin")]
async fn grant_admin(state: Data, admin: Admin, id: web::Path<i64>) -> AppResult<HttpResponse> {
    store::set_admin(&state.db(), &admin.0, id.into_inner(), true)?;
    state.changed();
    render_people(&state, &admin)
}

#[post("/admin/users/{id}/revoke-admin")]
async fn revoke_admin(state: Data, admin: Admin, id: web::Path<i64>) -> AppResult<HttpResponse> {
    store::set_admin(&state.db(), &admin.0, id.into_inner(), false)?;
    state.changed();
    render_people(&state, &admin)
}

#[post("/admin/messages/clear")]
async fn clear_messages(state: Data, _: Admin) -> AppResult<HttpResponse> {
    store::clear_messages(&state.db())?;
    state.changed();
    Ok(html(&views::toast("All messages deleted.", false)))
}
