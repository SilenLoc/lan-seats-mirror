//! Pages and fragments for everyone: log in, sign up, the board with the seat
//! plan, and the public beamer page.

use std::time::Duration;

use actix_web::{
    HttpRequest, HttpResponse, get,
    http::{
        StatusCode,
        header::{CACHE_CONTROL, LOCATION},
    },
    post, web,
};
use maud::Markup;
use serde::Deserialize;

use crate::{
    auth::{
        MaybeUser, User, check_same_origin, client_ip, end_session, hash_password, removal_cookie,
        start_session, verify_password,
    },
    error::{AppError, AppResult},
    state::{AppState, now_ms, password, text, username},
    store,
    views::{self, BoardView, MESSAGE_MAX, SignupView},
};

type Data = web::Data<AppState>;

const MESSAGES_SHOWN: i64 = 100;
const BOARD_MESSAGES: i64 = 30;
const BOARD_DONATIONS: i64 = 4;
/// How long the beamer shows each room when there are several.
const ROTATE_SECS: i64 = 20;

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(home)
        .service(live_seats)
        .service(live_messages)
        .service(take_seat)
        .service(leave_seat)
        .service(post_message)
        .service(delete_message)
        .service(login_page)
        .service(login)
        .service(signup_page)
        .service(signup)
        .service(logout)
        .service(board)
        .service(live_board);
}

pub fn html(markup: &Markup) -> HttpResponse {
    page(StatusCode::OK, markup)
}

pub fn page(status: StatusCode, markup: &Markup) -> HttpResponse {
    HttpResponse::build(status)
        .content_type("text/html; charset=utf-8")
        .insert_header((CACHE_CONTROL, "no-store"))
        .body(markup.clone().into_string())
}

pub fn see_other(location: &str) -> HttpResponse {
    HttpResponse::SeeOther()
        .insert_header((LOCATION, location))
        .finish()
}

/// Answer to a poll whose version is current: htmx leaves the page as it is.
pub fn unchanged() -> HttpResponse {
    HttpResponse::NoContent()
        .insert_header((CACHE_CONTROL, "no-store"))
        .finish()
}

#[derive(Deserialize)]
pub struct Poll {
    pub v: Option<u64>,
    pub room: Option<i64>,
}

// ---------- Board and seat plan ----------

#[get("/")]
async fn home(state: Data, user: MaybeUser, query: web::Query<Poll>) -> AppResult<HttpResponse> {
    let Some(user) = user.0 else {
        return Ok(see_other("/login"));
    };
    let version = state.version();
    let conn = state.db();
    let rooms = store::rooms(&conn)?;
    let messages = store::messages(&conn, MESSAGES_SHOWN)?;
    Ok(html(&views::home_page(
        &user, &rooms, query.room, &messages, version,
    )))
}

fn render_seat_plan(state: &AppState, user: &User, room: Option<i64>) -> AppResult<HttpResponse> {
    let version = state.version();
    let rooms = store::rooms(&state.db())?;
    Ok(html(&views::seat_plan(user, &rooms, room, version)))
}

fn render_messages(state: &AppState, user: &User) -> AppResult<HttpResponse> {
    let version = state.version();
    let messages = store::messages(&state.db(), MESSAGES_SHOWN)?;
    Ok(html(&views::message_list(user, &messages, version)))
}

#[get("/live/seats")]
async fn live_seats(state: Data, user: User, query: web::Query<Poll>) -> AppResult<HttpResponse> {
    if query.v == Some(state.version()) {
        return Ok(unchanged());
    }
    render_seat_plan(&state, &user, query.room)
}

#[get("/live/messages")]
async fn live_messages(
    state: Data,
    user: User,
    query: web::Query<Poll>,
) -> AppResult<HttpResponse> {
    if query.v == Some(state.version()) {
        return Ok(unchanged());
    }
    render_messages(&state, &user)
}

/// Anyone logged in can take a free seat; it moves them if they sat elsewhere.
#[post("/seats/{room}/{row}/{col}/take")]
async fn take_seat(
    state: Data,
    user: User,
    path: web::Path<(i64, i64, i64)>,
) -> AppResult<HttpResponse> {
    let (room, row, col) = path.into_inner();
    store::take_seat(&mut state.db(), &user, room, (row, col))?;
    state.changed();
    render_seat_plan(&state, &user, Some(room))
}

/// Frees the user's own seat. There is no way for a user to free someone else's.
#[post("/seats/leave")]
async fn leave_seat(state: Data, user: User, query: web::Query<Poll>) -> AppResult<HttpResponse> {
    store::leave_seat(&state.db(), user.id)?;
    state.changed();
    render_seat_plan(&state, &user, query.room)
}

#[derive(Deserialize)]
struct MessageForm {
    #[serde(default)]
    body: String,
}

#[post("/messages")]
async fn post_message(
    state: Data,
    user: User,
    form: web::Form<MessageForm>,
) -> AppResult<HttpResponse> {
    let body = text(&form.body, "Message", 1, MESSAGE_MAX)?;
    state.limit(
        &format!("message|{}", user.id),
        5,
        Duration::from_secs(30),
        "Slow down a little before posting again",
    )?;
    store::post_message(&state.db(), &user, &body)?;
    state.changed();
    let version = state.version();
    let messages = store::messages(&state.db(), MESSAGES_SHOWN)?;
    Ok(html(&views::message_panel(&user, &messages, version, true)))
}

#[post("/messages/{id}/delete")]
async fn delete_message(state: Data, user: User, id: web::Path<i64>) -> AppResult<HttpResponse> {
    store::delete_message(&state.db(), &user, id.into_inner())?;
    state.changed();
    render_messages(&state, &user)
}

// ---------- Log in / sign up / log out ----------

#[get("/login")]
async fn login_page(state: Data, user: MaybeUser) -> AppResult<HttpResponse> {
    if user.0.is_some() {
        return Ok(see_other("/"));
    }
    if store::user_count(&state.db())? == 0 {
        return Ok(see_other("/signup"));
    }
    Ok(html(&views::login_page(None, "")))
}

#[derive(Deserialize)]
struct LoginForm {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
}

#[post("/login")]
async fn login(
    req: HttpRequest,
    state: Data,
    form: web::Form<LoginForm>,
) -> AppResult<HttpResponse> {
    check_same_origin(&req)?;
    let name = form.username.trim().to_lowercase();
    let ip = client_ip(&req);
    let window = Duration::from_mins(15);
    let too_many = "Too many login attempts. Wait a few minutes and try again.";
    let limited = state
        .limit(&format!("login-ip|{ip}"), 100, window, too_many)
        .and_then(|()| state.limit(&format!("login|{ip}|{name}"), 10, window, too_many));
    if let Err(err) = limited {
        return Ok(page(
            err.status(),
            &views::login_page(Some(err.message()), &name),
        ));
    }

    let found = store::login_candidate(&state.db(), &name)?;
    let hash = found
        .as_ref()
        .map_or_else(|| state.dummy_hash.clone(), |(_, h)| h.clone());
    let pw = form.password.clone();
    let valid = web::block(move || verify_password(&pw, &hash)).await?;
    let Some((user, _)) = found.filter(|_| valid) else {
        return Ok(page(
            StatusCode::UNAUTHORIZED,
            &views::login_page(Some("Wrong username or password"), &name),
        ));
    };
    let cookie = start_session(&state, &state.db(), user.id)?;
    let mut res = see_other("/");
    res.add_cookie(&cookie).map_err(|_| AppError::internal())?;
    Ok(res)
}

#[derive(Deserialize)]
struct InviteQuery {
    #[serde(default)]
    invite: String,
}

#[get("/signup")]
async fn signup_page(
    state: Data,
    user: MaybeUser,
    query: web::Query<InviteQuery>,
) -> AppResult<HttpResponse> {
    if user.0.is_some() {
        return Ok(see_other("/"));
    }
    let conn = state.db();
    let first = store::user_count(&conn)? == 0;
    let invite = query.invite.trim();
    let invite_ok = !first && !invite.is_empty() && store::invite_is_valid(&conn, invite)?;
    Ok(html(&views::signup_page(&SignupView {
        first,
        invite,
        invite_ok,
        error: None,
        display_name: "",
        username: "",
    })))
}

#[derive(Deserialize)]
struct SignupForm {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    invite: String,
}

/// The first account becomes the admin; every later one needs a valid invite.
#[post("/signup")]
async fn signup(
    req: HttpRequest,
    state: Data,
    form: web::Form<SignupForm>,
) -> AppResult<HttpResponse> {
    check_same_origin(&req)?;
    match create_account(&req, &state, &form).await {
        Ok(user) => {
            let cookie = start_session(&state, &state.db(), user.id)?;
            state.changed();
            let mut res = see_other(if user.is_admin { "/admin" } else { "/" });
            res.add_cookie(&cookie).map_err(|_| AppError::internal())?;
            Ok(res)
        }
        Err(err) if err.status().is_client_error() => {
            let conn = state.db();
            let first = store::user_count(&conn)? == 0;
            let invite = form.invite.trim();
            let invite_ok = !first && store::invite_is_valid(&conn, invite)?;
            Ok(page(
                err.status(),
                &views::signup_page(&SignupView {
                    first,
                    invite,
                    invite_ok,
                    error: Some(err.message()),
                    display_name: &form.display_name,
                    username: &form.username,
                }),
            ))
        }
        Err(err) => Err(err),
    }
}

async fn create_account(req: &HttpRequest, state: &AppState, form: &SignupForm) -> AppResult<User> {
    state.limit(
        &format!("signup|{}", client_ip(req)),
        20,
        Duration::from_mins(15),
        "Too many sign-ups from here. Try again later.",
    )?;
    let display_name = text(&form.display_name, "Display name", 1, 40)?;
    let username = username(&form.username)?;
    let pw = password(&form.password)?.to_string();
    let hash = web::block(move || hash_password(&pw)).await?;
    store::create_user(
        &mut state.db(),
        &display_name,
        &username,
        &hash,
        form.invite.trim(),
    )
}

#[post("/logout")]
async fn logout(req: HttpRequest, state: Data) -> AppResult<HttpResponse> {
    check_same_origin(&req)?;
    end_session(&state.db(), &req)?;
    let mut res = see_other("/login");
    res.add_cookie(&removal_cookie(&state))
        .map_err(|_| AppError::internal())?;
    Ok(res)
}

// ---------- Beamer ----------

#[derive(Deserialize)]
struct BoardQuery {
    room: Option<i64>,
    /// The state key of what the beamer shows now.
    k: Option<String>,
    /// Newest message id the beamer has shown.
    m: Option<i64>,
    /// Newest donation id the beamer has shown.
    d: Option<i64>,
}

/// What the beamer shows changes with the data, the room rotation and the clock.
fn board_key(version: u64, slot: i64, clock: &str) -> String {
    format!("{version}.{slot}.{clock}")
}

fn board_view_markup(
    req: &HttpRequest,
    state: &AppState,
    query: &BoardQuery,
    full_page: bool,
) -> AppResult<Markup> {
    let pinned = query.room;
    if state.cams.prune(std::time::Instant::now()) {
        state.changed();
    }
    let version = state.version();
    let conn = state.db();
    let rooms = store::rooms(&conn)?;
    let messages = store::messages(&conn, BOARD_MESSAGES)?;
    let donations = store::donations(&conn, BOARD_DONATIONS)?;
    drop(conn);

    let now = now_ms();
    let rotating = pinned.is_none() && rooms.len() > 1;
    let slot = if rotating {
        now / 1000 / ROTATE_SECS
    } else {
        0
    };
    let room = match pinned {
        Some(id) => rooms.iter().find(|r| r.id == id),
        None if rooms.is_empty() => None,
        None => {
            let count = i64::try_from(rooms.len()).unwrap_or(1);
            usize::try_from(slot % count)
                .ok()
                .and_then(|i| rooms.get(i))
        }
    };
    let newest = messages.first().map_or(0, |m| m.id);
    let newest_donation = donations.first().map_or(0, |d| d.id);
    let clock = views::fmt_time(now);
    let key = board_key(version, slot, &clock);
    let room_param = pinned.map_or(String::new(), |id| format!("room={id}&"));
    let poll = format!("/live/board?{room_param}k={key}&m={newest}&d={newest_donation}");
    let host = req.connection_info().host().to_string();

    let view = BoardView {
        rooms: &rooms,
        room,
        messages: &messages,
        // On first load nothing is new; afterwards, whatever arrived since the last render.
        seen: if full_page {
            newest
        } else {
            query.m.unwrap_or(newest)
        },
        poll,
        clock,
        host: &host,
        rotating,
        donations: &donations,
        donations_seen: if full_page {
            newest_donation
        } else {
            query.d.unwrap_or(newest_donation)
        },
        on_camera: state.cams.on_camera(),
    };
    Ok(if full_page {
        views::board_page(&view)
    } else {
        views::board_live(&view)
    })
}

/// The public beamer page: seat plan and messages, no login needed.
/// `?room=<id>` pins one room; otherwise rooms take turns.
#[get("/board")]
async fn board(
    req: HttpRequest,
    state: Data,
    query: web::Query<BoardQuery>,
) -> AppResult<HttpResponse> {
    Ok(html(&board_view_markup(&req, &state, &query, true)?))
}

#[get("/live/board")]
async fn live_board(
    req: HttpRequest,
    state: Data,
    query: web::Query<BoardQuery>,
) -> AppResult<HttpResponse> {
    let rotating_slot = {
        let rooms = store::rooms(&state.db())?.len();
        if query.room.is_none() && rooms > 1 {
            now_ms() / 1000 / ROTATE_SECS
        } else {
            0
        }
    };
    if state.cams.prune(std::time::Instant::now()) {
        state.changed();
    }
    let key = board_key(state.version(), rotating_slot, &views::fmt_time(now_ms()));
    if query.k.as_deref() == Some(key.as_str()) {
        return Ok(unchanged());
    }
    Ok(html(&board_view_markup(&req, &state, &query, false)?))
}
