//! Donations to individual people. Play money for now: a donation only
//! records who gave how much to whom; nothing is charged.

use std::time::Duration;

use actix_web::{HttpResponse, get, post, web};
use serde::Deserialize;

use crate::{
    auth::{Admin, User},
    error::{AppError, AppResult},
    pages::{Poll, html, unchanged},
    state::{AppState, amount, text},
    store,
    views::{self, DONATION_MESSAGE_MAX, DonationBoard, fmt_money},
};

type Data = web::Data<AppState>;

const RECENT: i64 = 50;
const TOP: i64 = 10;

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(donations_page)
        .service(live_donations)
        .service(donate)
        .service(delete_donation)
        .service(clear_donations);
}

fn board(state: &AppState) -> AppResult<DonationBoard> {
    let conn = state.db();
    Ok(DonationBoard {
        recent: store::donations(&conn, RECENT)?,
        receivers: store::top_receivers(&conn, TOP)?,
        donors: store::top_donors(&conn, TOP)?,
    })
}

fn render_board(state: &AppState, user: &User) -> AppResult<HttpResponse> {
    let version = state.version();
    Ok(html(&views::donation_board(user, &board(state)?, version)))
}

#[derive(Deserialize)]
struct PageQuery {
    /// Who to preselect in the form.
    to: Option<i64>,
}

#[get("/donations")]
async fn donations_page(
    state: Data,
    user: User,
    query: web::Query<PageQuery>,
) -> AppResult<HttpResponse> {
    let version = state.version();
    let people = store::people(&state.db())?;
    Ok(html(&views::donations_page(
        &user,
        &people,
        query.to,
        &board(&state)?,
        version,
    )))
}

#[get("/live/donations")]
async fn live_donations(
    state: Data,
    user: User,
    query: web::Query<Poll>,
) -> AppResult<HttpResponse> {
    if query.v == Some(state.version()) {
        return Ok(unchanged());
    }
    render_board(&state, &user)
}

#[derive(Deserialize)]
struct DonateForm {
    #[serde(default)]
    to: String,
    #[serde(default)]
    amount: String,
    #[serde(default)]
    message: String,
}

/// Records a donation and answers with a fresh form that confirms it.
#[post("/donations")]
async fn donate(state: Data, user: User, form: web::Form<DonateForm>) -> AppResult<HttpResponse> {
    let to: i64 = form
        .to
        .trim()
        .parse()
        .map_err(|_| AppError::bad_request("Pick who the donation is for"))?;
    let cents = amount(&form.amount)?;
    let message = if form.message.trim().is_empty() {
        String::new()
    } else {
        text(&form.message, "Message", 1, DONATION_MESSAGE_MAX)?
    };
    state.limit(
        &format!("donate|{}", user.id),
        10,
        Duration::from_mins(1),
        "That is a lot of donations. Wait a moment before sending more.",
    )?;
    let conn = state.db();
    let name = store::donate(&conn, &user, to, cents, &message)?;
    let people = store::people(&conn)?;
    drop(conn);
    state.changed();
    let sent = format!("You donated {} to {name}.", fmt_money(cents));
    Ok(html(&views::donate_panel(
        &user,
        &people,
        Some(to),
        Some(&sent),
    )))
}

#[post("/donations/{id}/delete")]
async fn delete_donation(state: Data, admin: Admin, id: web::Path<i64>) -> AppResult<HttpResponse> {
    store::delete_donation(&state.db(), id.into_inner())?;
    state.changed();
    render_board(&state, &admin.0)
}

#[post("/admin/donations/clear")]
async fn clear_donations(state: Data, _: Admin) -> AppResult<HttpResponse> {
    store::clear_donations(&state.db())?;
    state.changed();
    Ok(html(&views::toast("All donations deleted.", false)))
}
