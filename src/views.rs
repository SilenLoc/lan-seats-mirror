//! HTML, rendered with maud. Fragments that change while a page is open poll
//! themselves with htmx (`every 2s`); the server answers 204 when nothing changed,
//! which htmx does not swap.

use std::collections::HashMap;

use maud::{DOCTYPE, Markup, PreEscaped, html};

use crate::{
    auth::User,
    hub::PeerInfo,
    store::{CamRoom, Cell, Donation, Invite, Item, Kind, Member, Message, Person, Room, Tally},
};

pub const MESSAGE_MAX: usize = 280;
pub const DONATION_MESSAGE_MAX: usize = 140;
/// Donations are play money for now; this only labels the amounts.
pub const CURRENCY: &str = "CHF";
const POLL: &str = "every 2s";

// ---------- Formatting ----------

fn zoned(ms: i64) -> Option<jiff::ZonedDateTime> {
    jiff::Timestamp::from_millisecond(ms)
        .ok()
        .map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()))
}

/// Local time of day, in the server's `TZ`.
pub fn fmt_time(ms: i64) -> String {
    zoned(ms).map_or_else(String::new, |z| z.strftime("%H:%M").to_string())
}

pub fn fmt_date(ms: i64) -> String {
    zoned(ms).map_or_else(String::new, |z| z.strftime("%-d %b, %H:%M").to_string())
}

/// `CHF 5.50`.
pub fn fmt_money(cents: i64) -> String {
    format!("{CURRENCY} {}.{:02}", cents / 100, cents % 100)
}

fn iso(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map_or_else(|_| String::new(), |t| t.to_string())
}

// ---------- Shell ----------

/// The logo mark from `web/logo.svg`: the screen, its cable and the gamepad,
/// drawn in `currentColor` so it follows the text colour.
fn mark(class: &str) -> Markup {
    html! {
        svg class=(class) xmlns="http://www.w3.org/2000/svg" viewBox="150 77 89 124" aria-hidden="true" {
            (PreEscaped(r#"<g fill="none" stroke="currentColor" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round"><path d="M181 139.5H160a6 6 0 0 1-6-6V87a6 6 0 0 1 6-6h69a6 6 0 0 1 6 6v46.5a6 6 0 0 1-6 6h-22c-7 0-11 3-13 8.5c-2 5-3 9.5-1.5 13c1.5 2.5 5 1 9-1.5c5-3 10-5 16-5c8 0 12 9 13 22c1 12-1 19.5-5 19.5c-5 0-9-7-15-10c-9-3.5-31-3.5-40 0c-6 3-10 10-15 10c-4 0-6-7.5-5-19.5c1-12 6-21.5 15-22c5-.3 9 .5 12 1.5"/><path stroke-width="3.6" stroke-linecap="butt" d="M173 169.5v12M167 175.5h12"/></g><g fill="currentColor"><circle cx="215" cy="169.5" r="3"/><circle cx="215" cy="181" r="3"/><circle cx="209.3" cy="175.3" r="3"/><circle cx="220.7" cy="175.3" r="3"/></g>"#))
        }
    }
}

fn auth_logo() -> Markup {
    html! { img.auth-logo src="/static/logo.svg" alt="HomeLAN" width="200" height="200"; }
}

fn head(title: &str) -> Markup {
    html! {
        meta charset="utf-8";
        meta name="viewport" content="width=device-width, initial-scale=1";
        title { (title) " · Seats" }
        link rel="icon" type="image/svg+xml" href="/static/favicon.svg";
        link rel="stylesheet" href="https://cdn.jsdelivr.net/npm/daisyui@5.8.3/daisyui.css";
        link rel="stylesheet" href="/static/homelan.css";
        link rel="stylesheet" href="/static/app.css";
        meta name="htmx-config" content=r#"{"noSwap":[204,304]}"#;
        script src="/static/h.js" {}
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Nav {
    Board,
    Cams,
    Donations,
    Admin,
    None,
}

pub fn layout(title: &str, user: Option<&User>, nav: Nav, content: &Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" data-theme="homelan" {
            head { (head(title)) }
            body {
                header.topbar {
                    a.brand href="/" { (mark("mark")) "SEATS" }
                    @if let Some(user) = user {
                        nav.nav aria-label="Main" {
                            a.btn.btn-sm.btn-primary[nav == Nav::Board] href="/" { "Board" }
                            a.btn.btn-sm.btn-primary[nav == Nav::Cams] href="/cams" { "Cams" }
                            a.btn.btn-sm.btn-primary[nav == Nav::Donations] href="/donations" { "Donate" }
                            @if user.is_admin {
                                a.btn.btn-sm.btn-primary[nav == Nav::Admin] href="/admin" { "Admin" }
                            }
                            a.btn.btn-sm href="/board" target="_blank" rel="noopener" { "Beamer" }
                        }
                        div.nav {
                            span.user-chip title=(format!("@{}", user.username)) {
                                (user.display_name)
                                @if user.is_admin { span.badge.badge-accent.badge-sm { "Admin" } }
                            }
                            form method="post" action="/logout" {
                                button.btn.btn-sm type="submit" { "Log out" }
                            }
                        }
                    } @else {
                        a.btn.btn-sm href="/board" target="_blank" rel="noopener" { "Beamer" }
                    }
                }
                main.page { (content) }
                div.toasts id="toasts" aria-live="polite" {}
            }
        }
    }
}

pub fn toast(message: &str, error: bool) -> Markup {
    html! {
        div.alert.toast-item.alert-error[error].alert-info[!error] role=(if error { "alert" } else { "status" }) {
            (message)
        }
    }
}

fn field(label: &str, input: &Markup, hint: Option<&str>) -> Markup {
    html! {
        label.field {
            span.field-label { (label) }
            (input)
            @if let Some(hint) = hint { span.field-hint { (hint) } }
        }
    }
}

// ---------- Log in / sign up ----------

pub fn login_page(error: Option<&str>, username: &str) -> Markup {
    let content = html! {
        div.auth-wrap {
            (auth_logo())
            form.card.panel.auth-card method="post" action="/login" {
                h1 { "Log in" }
                @if let Some(error) = error { div.alert.alert-error role="alert" { (error) } }
                (field("Username", &html! {
                    input.input.w-full name="username" value=(username) required autocomplete="username" autocapitalize="off" autofocus;
                }, None))
                (field("Password", &html! {
                    input.input.w-full type="password" name="password" required autocomplete="current-password";
                }, None))
                button.btn.btn-primary.w-full type="submit" { "Log in" }
                p.field-hint { "New here? Ask the admin for an invite link." }
            }
        }
    };
    layout("Log in", None, Nav::None, &content)
}

pub struct SignupView<'a> {
    pub first: bool,
    pub invite: &'a str,
    pub invite_ok: bool,
    pub error: Option<&'a str>,
    pub display_name: &'a str,
    pub username: &'a str,
}

pub fn signup_page(v: &SignupView) -> Markup {
    let content = if !v.first && !v.invite_ok {
        html! {
            div.auth-wrap {
                (auth_logo())
                form.card.panel.auth-card method="get" action="/signup" {
                    h1 { "Join" }
                    div.alert.alert-warning role="alert" {
                        @if v.invite.is_empty() {
                            "You need an invite link from the admin to create an account."
                        } @else {
                            "This invite link is not valid or has already been used. Ask the admin for a new one."
                        }
                    }
                    (field("Invite code", &html! {
                        input.input.w-full name="invite" required autocomplete="off" spellcheck="false";
                    }, Some("The code is the part after invite= in the link.")))
                    button.btn.btn-primary.w-full type="submit" { "Continue" }
                    p.field-hint { "Already have an account? " a.link href="/login" { "Log in" } }
                }
            }
        }
    } else {
        html! {
            div.auth-wrap {
                (auth_logo())
                form.card.panel.auth-card method="post" action="/signup" {
                    h1 { @if v.first { "Set up" } @else { "Join" } }
                    p.muted {
                        @if v.first {
                            "Nobody has signed up yet, so this account becomes the admin. Everyone else joins through invite links you create."
                        } @else {
                            "Create your account. Your display name is shown on the seat plan and the board."
                        }
                    }
                    @if let Some(error) = v.error { div.alert.alert-error role="alert" { (error) } }
                    input type="hidden" name="invite" value=(v.invite);
                    (field("Display name", &html! {
                        input.input.w-full name="display_name" value=(v.display_name) maxlength="40" required autocomplete="nickname" autofocus;
                    }, None))
                    (field("Username", &html! {
                        input.input.w-full name="username" value=(v.username) minlength="3" maxlength="32" required autocomplete="username" autocapitalize="off";
                    }, Some("For logging in: letters, digits, dot, dash and underscore.")))
                    (field("Password", &html! {
                        input.input.w-full type="password" name="password" minlength="8" required autocomplete="new-password";
                    }, Some("At least 8 characters.")))
                    button.btn.btn-primary.w-full type="submit" {
                        @if v.first { "Create admin account" } @else { "Create account" }
                    }
                    @if !v.first {
                        p.field-hint { "Already have an account? " a.link href="/login" { "Log in" } }
                    }
                }
            }
        }
    };
    layout("Sign up", None, Nav::None, &content)
}

// ---------- Seat grid ----------

/// The room plan, top-down: furniture, then seats on top. `seat` renders each
/// seat from its cell and label.
fn room_grid(room: &Room, seat: impl Fn(Cell, &str) -> Markup) -> Markup {
    let layout = &room.layout;
    let mut items: Vec<&Item> = layout.items.iter().collect();
    items.sort_by_key(|i| i.kind.layer());
    // Rooms without a stage or screen say which way is the front.
    let front = !items
        .iter()
        .any(|i| matches!(i.kind, Kind::Stage | Kind::Screen));
    html! {
        div.room {
            @if front { div.room-front { "Front" } }
            div.seat-scroll {
                div.seat-grid style=(format!("--cols:{};--rows:{}", layout.width, layout.height)) {
                    @for item in items {
                        @let area = format!(
                            "grid-area:{}/{}/span {}/span {}",
                            item.y + 1, item.x + 1, item.h, item.w
                        );
                        @if item.kind == Kind::Seat {
                            div.slot style=(area) { (seat(item.cell(), &item.seat_label())) }
                        } @else {
                            div class=(format!("fx fx-{}", item.kind.as_str())) style=(area)
                                title=[(!item.label.is_empty()).then_some(&item.label)]
                                aria-hidden="true"
                            {
                                @if !item.label.is_empty() { span.fx-label { (item.label) } }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn seat_inner(label: &str, name: Option<&str>) -> Markup {
    html! {
        span.seat-label { (label) }
        @if let Some(name) = name { span.seat-name { (name) } }
    }
}

fn legend() -> Markup {
    html! {
        div.legend {
            span.legend-item { span.legend-swatch.seat-free {} "Free" }
            span.legend-item { span.legend-swatch.seat-mine {} "You" }
            span.legend-item { span.legend-swatch.seat-taken {} "Taken" }
        }
    }
}

// ---------- Home: seat plan and message board ----------

pub fn home_page(
    user: &User,
    rooms: &[Room],
    selected: Option<i64>,
    messages: &[Message],
    version: u64,
) -> Markup {
    let content = html! {
        div.home-grid {
            (seat_plan(user, rooms, selected, version))
            (message_panel(user, messages, version, false))
        }
    };
    layout("Board", Some(user), Nav::Board, &content)
}

/// The room to show: the one asked for, else the user's, else the first.
fn pick_room(rooms: &[Room], selected: Option<i64>, user_id: i64) -> Option<&Room> {
    selected
        .and_then(|id| rooms.iter().find(|r| r.id == id))
        .or_else(|| rooms.iter().find(|r| r.seat_of(user_id).is_some()))
        .or_else(|| rooms.first())
}

pub fn seat_plan(user: &User, rooms: &[Room], selected: Option<i64>, version: u64) -> Markup {
    let room = pick_room(rooms, selected, user.id);
    let room_query = room.map_or(String::new(), |r| format!("room={}&", r.id));
    let mine = rooms
        .iter()
        .find_map(|r| r.seat_of(user.id).map(|cell| (r, cell)));

    html! {
        section.card.panel id="seat-plan"
            hx-get=(format!("/live/seats?{room_query}v={version}"))
            hx-trigger=(POLL) hx-swap="outerHTML"
        {
            div.panel-head {
                h2 { "Seat plan" }
                (legend())
            }
            div.seat-status {
                @if let Some((r, cell)) = mine {
                    span { "You sit at " strong { (r.name) " / " (r.label_of(cell)) } }
                    button.btn.btn-sm.btn-secondary type="button"
                        hx-post=(format!("/seats/leave?{room_query}"))
                        hx-target="#seat-plan" hx-swap="outerHTML"
                    { "Go home" }
                } @else if rooms.is_empty() {
                    span {
                        @if user.is_admin {
                            "No rooms yet. Create one in " a.link href="/admin" { "Admin" } "."
                        } @else {
                            "No rooms yet. The admin has not set one up."
                        }
                    }
                } @else {
                    span { "Pick a free seat to sit down. Click your seat again to go home." }
                }
            }
            @if rooms.len() > 1 {
                div.tabs.tabs-box.room-tabs role="tablist" {
                    @for r in rooms {
                        @let active = room.is_some_and(|room| room.id == r.id);
                        a.tab.tab-active[active] role="tab" aria-selected=(active) href=(format!("/?room={}", r.id)) {
                            (r.name) " (" (r.seated()) "/" (r.seat_count()) ")"
                        }
                    }
                }
            }
            @if let Some(room) = room {
                (room_grid(room, |cell, label| user_cell(user, room, cell, label)))
            }
        }
    }
}

fn user_cell(user: &User, room: &Room, cell: Cell, label: &str) -> Markup {
    let room_query = format!("room={}", room.id);
    match room.seats.get(&cell) {
        Some(o) if o.user_id == user.id => html! {
            button.seat.seat-mine type="button"
                title=(format!("{label}: your seat. Click to go home."))
                aria-label=(format!("{label}, your seat. Go home"))
                hx-post=(format!("/seats/leave?{room_query}"))
                hx-target="#seat-plan" hx-swap="outerHTML"
            { (seat_inner(label, Some("You"))) }
        },
        Some(o) => html! {
            a.seat.seat-taken href=(format!("/donations?to={}", o.user_id))
                title=(format!("{label}: {}. Click to send a donation.", o.name))
            {
                (seat_inner(label, Some(&o.name)))
            }
        },
        None => html! {
            button.seat.seat-free type="button"
                title=(format!("{label}: free. Click to sit here."))
                aria-label=(format!("{label}, free. Sit here"))
                hx-post=(format!("/seats/{}/{}/{}/take", room.id, cell.0, cell.1))
                hx-target="#seat-plan" hx-swap="outerHTML"
            { (seat_inner(label, None)) }
        },
    }
}

pub fn message_panel(user: &User, messages: &[Message], version: u64, focus: bool) -> Markup {
    html! {
        section.card.panel id="message-panel" {
            h2 { "Message board" }
            form.composer hx-post="/messages" hx-target="#message-panel" hx-swap="outerHTML" {
                input.input.w-full name="body" maxlength=(MESSAGE_MAX) required autocomplete="off"
                    placeholder="Say something to the room..." aria-label="Message" autofocus[focus];
                button.btn.btn-primary type="submit" { "Send" }
            }
            (message_list(user, messages, version))
        }
    }
}

pub fn message_list(user: &User, messages: &[Message], version: u64) -> Markup {
    html! {
        ol.msg-list id="messages"
            hx-get=(format!("/live/messages?v={version}"))
            hx-trigger=(POLL) hx-swap="outerHTML"
        {
            @for m in messages {
                (message_item(m, user.id == m.user_id || user.is_admin, false))
            }
            @if messages.is_empty() { li.empty { "No messages yet. Say hi!" } }
        }
    }
}

fn message_item(m: &Message, can_delete: bool, is_new: bool) -> Markup {
    html! {
        li.msg.msg-new[is_new] {
            div.msg-meta {
                span.msg-name { (m.name) }
                time.msg-time datetime=(iso(m.created_at)) { (fmt_time(m.created_at)) }
                @if can_delete {
                    button.msg-del type="button" title="Delete message" aria-label="Delete message"
                        hx-post=(format!("/messages/{}/delete", m.id))
                        hx-target="#messages" hx-swap="outerHTML"
                        hx-confirm="Delete this message?"
                    { "X" }
                }
            }
            p.msg-body { (m.body) }
        }
    }
}

// ---------- Beamer ----------

pub struct BoardView<'a> {
    pub rooms: &'a [Room],
    pub room: Option<&'a Room>,
    pub messages: &'a [Message],
    /// Messages newer than this id flash once.
    pub seen: i64,
    /// Poll URL for the next refresh.
    pub poll: String,
    pub clock: String,
    pub host: &'a str,
    pub rotating: bool,
    pub donations: &'a [Donation],
    /// Donations newer than this id flash once.
    pub donations_seen: i64,
    /// People in a cam room with their camera on.
    pub on_camera: usize,
}

pub fn board_page(view: &BoardView) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" data-theme="homelan" {
            head {
                (head("Beamer"))
                script src="/static/beamer.js" defer {}
            }
            body.beamer-body { (board_live(view)) }
        }
    }
}

pub fn board_live(v: &BoardView) -> Markup {
    let total: usize = v.rooms.iter().map(Room::seat_count).sum();
    let seated: usize = v.rooms.iter().map(Room::seated).sum();
    html! {
        div.beamer id="board" hx-get=(v.poll) hx-trigger=(POLL) hx-swap="outerHTML" {
            header.beamer-head {
                div.beamer-brand {
                    (mark("mark mark-lg"))
                    h1 { "Seats" }
                }
                span.badge.badge-secondary { (seated) "/" (total) " seated" }
                @if v.on_camera > 0 {
                    span.badge.badge-accent { (v.on_camera) " on cam" }
                }
                span.beamer-clock { (v.clock) }
            }
            section.card.beamer-room {
                div.panel-head {
                    h2 { (v.room.map_or("No room yet", |r| r.name.as_str())) }
                    @if let Some(room) = v.room {
                        span.badge.badge-primary { (room.seated()) "/" (room.seat_count()) " seated" }
                    }
                    @if v.rotating {
                        span.pager {
                            @for r in v.rooms {
                                span.pager-dot.active[v.room.is_some_and(|room| room.id == r.id)] title=(r.name) {}
                            }
                        }
                    }
                    @if v.room.is_some() {
                        div.zoom-ctl role="group" aria-label="Zoom" {
                            button.btn.btn-xs type="button" data-zoom="out" title="Zoom out (-)" aria-label="Zoom out" { "-" }
                            button.btn.btn-xs.zoom-level type="button" data-zoom="fit" title="Fit the room (0)" aria-label="Fit the room" { "100%" }
                            button.btn.btn-xs type="button" data-zoom="in" title="Zoom in (+)" aria-label="Zoom in" { "+" }
                        }
                    }
                }
                div.beamer-room-area data-room=[v.room.map(|r| r.id)] {
                    @if let Some(room) = v.room {
                        (room_grid(room, |cell, label| board_cell(room, cell, label)))
                    } @else {
                        p.beamer-empty { "The seat plan appears here once the admin creates a room." }
                    }
                }
            }
            div.beamer-split role="separator" tabindex="0" aria-orientation="vertical"
                aria-label="Resize the seat plan and messages" title="Drag to resize. Double-click to reset." {}
            @if !v.donations.is_empty() {
                section.card.beamer-dons {
                    h2 { "Donations" }
                    ol.msg-list {
                        @for d in v.donations {
                            (donation_item(d, false, d.id > v.donations_seen))
                        }
                    }
                }
            }
            section.card.beamer-msgs {
                h2 { "Messages" }
                ol.msg-list {
                    @for m in v.messages {
                        (message_item(m, false, m.id > v.seen))
                    }
                    @if v.messages.is_empty() { li.empty { "No messages yet. Log in and say hi!" } }
                }
            }
            footer.beamer-foot { "Log in, pick your seat and post at " strong { (v.host) } }
        }
    }
}

fn board_cell(room: &Room, cell: Cell, label: &str) -> Markup {
    if let Some(o) = room.seats.get(&cell) {
        html! { div.seat.seat-taken title=(o.name) { (seat_inner(label, Some(&o.name))) } }
    } else {
        html! { div.seat.seat-free { (seat_inner(label, None)) } }
    }
}

// ---------- Admin ----------

pub fn admin_page(
    admin: &User,
    rooms: &[Room],
    invites: &[Invite],
    members: &[Member],
    version: u64,
    base_url: &str,
) -> Markup {
    let content = html! {
        div.admin-page {
            h1 { "Admin" }
            (admin_rooms(rooms, version))
            (admin_invites(invites, base_url, None))
            (admin_people(members, admin, version))
            section.card.panel {
                h2 { "Message board" }
                p.muted { "You can delete single messages on the board. This removes all of them, also from the beamer." }
                div {
                    button.btn.btn-error type="button"
                        hx-post="/admin/messages/clear" hx-target="#toasts" hx-swap="beforeend"
                        hx-confirm="Delete every message on the board?"
                    { "Clear all messages" }
                }
            }
            section.card.panel {
                h2 { "Donations" }
                p.muted { "Donations are play money: nothing is charged. You can delete single ones on the donations page. This removes all of them and resets the leaderboard." }
                div {
                    button.btn.btn-error type="button"
                        hx-post="/admin/donations/clear" hx-target="#toasts" hx-swap="beforeend"
                        hx-confirm="Delete every donation and reset the leaderboard?"
                    { "Clear all donations" }
                }
            }
        }
    };
    layout("Admin", Some(admin), Nav::Admin, &content)
}

pub fn admin_rooms(rooms: &[Room], version: u64) -> Markup {
    html! {
        section.vstack id="admin-rooms" {
            h2 { "Rooms" }
            p.muted {
                "Lay out each room in the planner: drag in seats, tables, a stage, walls and doors. "
                "People keep their seat when you move it."
            }
            (admin_room_list(rooms, version))
            form.card.panel method="post" action="/admin/rooms" {
                h3 { "New room" }
                div.form-row.form-row-new {
                    (field("Name", &html! { input.input.w-full name="name" maxlength="60" required placeholder="Main hall"; }, None))
                    (field("Start from", &html! {
                        select.select.w-full name="template" {
                            option value="rows" { "Rows of seats" }
                            option value="tables" { "Tables (LAN party)" }
                            option value="empty" { "Empty room" }
                        }
                    }, None))
                    button.btn.btn-primary type="submit" { "Create and open planner" }
                }
            }
        }
    }
}

/// The rooms with a small preview each. Polls, so it shows who sits where.
pub fn admin_room_list(rooms: &[Room], version: u64) -> Markup {
    html! {
        div.room-list id="room-list"
            hx-get=(format!("/admin/rooms/list?v={version}"))
            hx-trigger=(POLL) hx-swap="outerHTML"
        {
            @if rooms.is_empty() { p.muted { "No rooms yet. Create the first one below." } }
            @for room in rooms {
                section.card.panel.room-card {
                    div.panel-head {
                        h3.room-title { (room.name) }
                        span.badge.badge-secondary { (room.seated()) "/" (room.seat_count()) " seated" }
                    }
                    a.room-preview href=(format!("/admin/rooms/{}/plan", room.id)) aria-label=(format!("Open {} in the planner", room.name)) {
                        (room_grid(room, |cell, label| board_cell(room, cell, label)))
                    }
                    div.row {
                        a.btn.btn-sm.btn-primary href=(format!("/admin/rooms/{}/plan", room.id)) { "Open planner" }
                        button.btn.btn-sm.btn-error type="button"
                            hx-post=(format!("/admin/rooms/{}/delete", room.id))
                            hx-target="#room-list" hx-swap="outerHTML"
                            hx-confirm=(format!("Delete \"{}\"? Everyone sitting there loses their seat.", room.name))
                        { "Delete" }
                    }
                }
            }
        }
    }
}

// ---------- Planner ----------

/// Palette entries: kind, name, default size.
const PALETTE: &[(Kind, &str, i64, i64)] = &[
    (Kind::Seat, "Seat", 1, 1),
    (Kind::Table, "Table", 3, 1),
    (Kind::Round, "Round table", 2, 2),
    (Kind::Stage, "Stage", 6, 2),
    (Kind::Screen, "Screen", 5, 1),
    (Kind::Wall, "Wall", 4, 1),
    (Kind::Door, "Door", 1, 2),
    (Kind::Window, "Window", 3, 1),
    (Kind::Pillar, "Pillar", 1, 1),
    (Kind::Plant, "Plant", 1, 1),
    (Kind::Zone, "Zone", 4, 3),
    (Kind::Text, "Text", 3, 1),
];

/// The room planner. `data` is the JSON the script starts from; the script
/// (`/static/planner.js`) builds the canvas and inspector.
pub fn planner_page(admin: &User, room: &Room, data: &str) -> Markup {
    let content = html! {
        div.planner id="planner" data-plan=(data) data-room=(room.id) {
            header.planner-bar {
                a.btn.btn-sm href="/admin" title="Back to admin" { "< Admin" }
                label.planner-name {
                    span.sr-only { "Room name" }
                    input.input.input-sm id="pl-name" maxlength="60" required value=(room.name) aria-label="Room name";
                }
                div.planner-group aria-label="Room size" {
                    label.planner-num { span { "W" } input.input.input-sm id="pl-width" type="number" min="1" max=(crate::store::MAX_GRID) aria-label="Width in cells"; }
                    span.muted { "x" }
                    label.planner-num { span { "H" } input.input.input-sm id="pl-height" type="number" min="1" max=(crate::store::MAX_GRID) aria-label="Depth in cells"; }
                    button.btn.btn-sm type="button" id="pl-fit-room" title="Shrink the room to what is on it" { "Trim" }
                }
                div.planner-group {
                    button.btn.btn-sm type="button" id="pl-undo" title="Undo (Ctrl+Z)" { "Undo" }
                    button.btn.btn-sm type="button" id="pl-redo" title="Redo (Ctrl+Shift+Z)" { "Redo" }
                }
                div.planner-group {
                    button.btn.btn-sm type="button" id="pl-zoom-out" title="Zoom out (-)" { "-" }
                    button.btn.btn-sm type="button" id="pl-zoom-fit" title="Fit to screen (0)" { span id="pl-zoom" { "100%" } }
                    button.btn.btn-sm type="button" id="pl-zoom-in" title="Zoom in (+)" { "+" }
                }
                div.planner-save {
                    span.planner-status id="pl-status" aria-live="polite" {}
                    button.btn.btn-sm.btn-primary type="button" id="pl-save" title="Save (Ctrl+S)" { "Save" }
                }
            }
            div.planner-body {
                aside.planner-side.planner-palette aria-label="Tools and things to place" {
                    h3 { "Tools" }
                    div.tool-list role="radiogroup" aria-label="Tool" {
                        button.tool type="button" data-tool="select" title="Select and move (V)" { span.tool-key { "V" } "Select" }
                        button.tool type="button" data-tool="fill" title="Drag to fill an area with seats, Alt-drag to clear seats (S)" { span.tool-key { "S" } "Seat brush" }
                        button.tool type="button" data-tool="pan" title="Move the view (H, or hold Space)" { span.tool-key { "H" } "Pan" }
                    }
                    h3 { "Place" }
                    p.field-hint { "Drag onto the plan, or click and then click the plan." }
                    div.palette-list {
                        @for (kind, name, w, h) in PALETTE {
                            button.palette-item type="button" data-kind=(kind.as_str()) data-w=(w) data-h=(h) title=(format!("{name} ({w}x{h})")) {
                                span class=(format!("palette-swatch fx fx-{}", kind.as_str())) {}
                                (name)
                            }
                        }
                    }
                }
                div.planner-stage {
                    div.planner-scroll id="pl-scroll" tabindex="0" aria-label="Room plan" {
                        div.planner-canvas id="pl-canvas" {}
                    }
                    div.planner-hint id="pl-hint" {}
                }
                aside.planner-side.planner-inspector id="pl-inspector" aria-label="Selection" {}
            }
        }
        script src="/static/planner.js" defer {}
    };
    layout(
        &format!("Plan {}", room.name),
        Some(admin),
        Nav::Admin,
        &content,
    )
}

pub fn invite_url(base_url: &str, code: &str) -> String {
    format!("{base_url}/signup?invite={code}")
}

pub fn admin_invites(invites: &[Invite], base_url: &str, fresh: Option<&str>) -> Markup {
    html! {
        section.card.panel id="admin-invites" {
            h2 { "Invites" }
            p.muted {
                "A normal link signs up one person; send it to them directly. "
                "A reusable link signs up anyone who has it, as often as needed, until you delete it."
            }
            form.form-row.invite-form hx-post="/admin/invites" hx-target="#admin-invites" hx-swap="outerHTML" {
                (field("Note", &html! { input.input.w-full name="note" maxlength="80" placeholder="Who is it for? (optional)"; }, None))
                label.check {
                    input.checkbox type="checkbox" name="reusable" value="1";
                    span { "Reusable" }
                }
                button.btn.btn-primary type="submit" { "Create invite" }
            }
            @if let Some(code) = fresh {
                div.alert.alert-success role="status" {
                    div {
                        "New invite link, copy it and send it:"
                        code.invite-url { (invite_url(base_url, code)) }
                    }
                }
            }
            div.vstack {
                @for inv in invites { (invite_row(inv, base_url)) }
                @if invites.is_empty() { p.muted { "No invites yet." } }
            }
        }
    }
}

fn invite_row(inv: &Invite, base_url: &str) -> Markup {
    let delete = format!("/admin/invites/{}/delete", inv.code);
    if inv.reusable {
        return html! {
            div.invite {
                span.badge.badge-accent { "Reusable" }
                span.invite-text {
                    @if inv.note.is_empty() { "No note" } @else { strong { (inv.note) } }
                    " / "
                    @match inv.uses {
                        0 => "not used yet",
                        1 => "1 sign-up",
                        n => { (n) " sign-ups" },
                    }
                }
                input.input.input-sm.invite-link readonly value=(invite_url(base_url, &inv.code)) aria-label="Invite link";
                button.btn.btn-sm.btn-error type="button"
                    hx-post=(delete) hx-target="#admin-invites" hx-swap="outerHTML"
                    hx-confirm="Delete this reusable link? Nobody can sign up with it any more. Accounts made with it stay."
                { "Delete" }
            }
        };
    }
    if let (Some(used_at), Some(used_by)) = (inv.used_at, &inv.used_by) {
        return html! {
            div.invite.invite-used {
                span.badge.badge-neutral { "Used" }
                span.invite-text {
                    @if !inv.note.is_empty() { strong { (inv.note) ": " } }
                    (used_by) " joined " (fmt_date(used_at))
                }
                button.btn.btn-sm type="button" hx-post=(delete) hx-target="#admin-invites" hx-swap="outerHTML" { "Remove" }
            }
        };
    }
    html! {
        div.invite {
            span.badge.badge-success { "Open" }
            span.invite-text {
                @if inv.note.is_empty() { "No note" } @else { strong { (inv.note) } }
                " / created " (fmt_date(inv.created_at))
            }
            input.input.input-sm.invite-link readonly value=(invite_url(base_url, &inv.code)) aria-label="Invite link";
            button.btn.btn-sm type="button"
                hx-post=(delete) hx-target="#admin-invites" hx-swap="outerHTML"
                hx-confirm="Revoke this invite? The link stops working."
            { "Revoke" }
        }
    }
}

pub fn admin_people(members: &[Member], admin: &User, version: u64) -> Markup {
    html! {
        section.card.panel id="admin-people"
            hx-get=(format!("/admin/people?v={version}"))
            hx-trigger=(POLL) hx-swap="outerHTML"
        {
            div.panel-head {
                h2 { "People" }
                span.badge.badge-secondary {
                    (members.len()) " people / " (members.iter().filter(|m| m.is_admin).count()) " admins"
                }
            }
            div.table-wrap {
                table.table {
                    thead { tr { th { "Name" } th { "Seat" } th { "Joined" } th {} } }
                    tbody {
                        @for m in members {
                            tr {
                                td {
                                    div.user-name {
                                        (m.display_name)
                                        @if m.is_admin { span.badge.badge-accent.badge-sm { "Admin" } }
                                    }
                                    div.field-hint { "@" (m.username) }
                                }
                                td {
                                    @if let Some((room_name, label)) = &m.seat {
                                        (room_name) " / " (label)
                                    } @else { "-" }
                                }
                                td { (fmt_date(m.created_at)) }
                                td.actions {
                                    @if m.seat.is_some() {
                                        button.btn.btn-sm type="button"
                                            hx-post=(format!("/admin/users/{}/free-seat", m.id))
                                            hx-target="#admin-people" hx-swap="outerHTML"
                                        { "Free seat" }
                                    }
                                    @if m.id != admin.id {
                                        @if m.is_admin {
                                            button.btn.btn-sm type="button"
                                                hx-post=(format!("/admin/users/{}/revoke-admin", m.id))
                                                hx-target="#admin-people" hx-swap="outerHTML"
                                                hx-confirm=(format!("Take admin rights away from {}?", m.display_name))
                                            { "Remove admin" }
                                        } @else {
                                            button.btn.btn-sm.btn-secondary type="button"
                                                hx-post=(format!("/admin/users/{}/grant-admin", m.id))
                                                hx-target="#admin-people" hx-swap="outerHTML"
                                                hx-confirm=(format!("Make {} an admin? They can manage rooms, invites and people, including you.", m.display_name))
                                            { "Make admin" }
                                        }
                                        button.btn.btn-sm.btn-error type="button"
                                            hx-post=(format!("/admin/users/{}/delete", m.id))
                                            hx-target="#admin-people" hx-swap="outerHTML"
                                            hx-confirm=(format!("Remove the account of {}? Their seat and messages are deleted too.", m.display_name))
                                        { "Remove" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---------- Cam rooms ----------

pub fn cams_page(
    user: &User,
    rooms: &[CamRoom],
    live: &HashMap<i64, Vec<PeerInfo>>,
    version: u64,
) -> Markup {
    let content = html! {
        div.vstack {
            div.panel-head {
                h1 { "Cam rooms" }
            }
            p.muted {
                "Join a room to stream your camera to everyone in it, or just watch. "
                "Video goes straight from browser to browser and is never recorded."
            }
            (cam_list(user, rooms, live, version))
            form.card.panel method="post" action="/cams" {
                h3 { "Open a cam room" }
                div.form-row {
                    (field("Name", &html! { input.input.w-full name="name" maxlength="60" required placeholder="Chill corner"; }, None))
                    button.btn.btn-primary type="submit" { "Open and join" }
                }
            }
        }
    };
    layout("Cams", Some(user), Nav::Cams, &content)
}

/// The cam rooms and who is in each. Polls, so people show up as they join.
pub fn cam_list(
    user: &User,
    rooms: &[CamRoom],
    live: &HashMap<i64, Vec<PeerInfo>>,
    version: u64,
) -> Markup {
    html! {
        div.cam-list id="cam-list"
            hx-get=(format!("/live/cams?v={version}"))
            hx-trigger=(POLL) hx-swap="outerHTML"
        {
            @if rooms.is_empty() { p.empty { "No cam rooms yet. Open the first one below." } }
            @for room in rooms {
                @let peers = live.get(&room.id).map_or(&[][..], Vec::as_slice);
                section.card.panel.cam-card {
                    div.panel-head {
                        h3.room-title { (room.name) }
                        @if peers.is_empty() {
                            span.badge.badge-ghost { "Empty" }
                        } @else {
                            span.badge.badge-accent { (peers.len()) " in the room" }
                        }
                    }
                    @if peers.is_empty() {
                        p.muted { "Nobody here yet." }
                    } @else {
                        ul.cam-people {
                            @for p in peers {
                                li {
                                    span.cam-dot.is-on[p.video] title=(if p.video { "Camera on" } else { "Watching" }) {}
                                    (p.name)
                                }
                            }
                        }
                    }
                    div.row {
                        a.btn.btn-sm.btn-primary href=(format!("/cams/{}", room.id)) { "Join" }
                        @if room.can_close(user) {
                            button.btn.btn-sm.btn-error type="button"
                                hx-post=(format!("/cams/{}/delete", room.id))
                                hx-target="#cam-list" hx-swap="outerHTML"
                                hx-confirm=(format!("Close \"{}\"? Everyone in it is sent out.", room.name))
                            { "Close" }
                        }
                    }
                }
            }
        }
    }
}

/// A cam room. The script (`/static/cams.js`) joins, connects to everyone
/// and builds the video tiles.
pub fn cam_room_page(user: &User, room: &CamRoom, people: &[Person], ice: &str) -> Markup {
    let content = html! {
        div.cam-page id="cam" data-room=(room.id) data-me=(user.id) data-name=(user.display_name) data-ice=(ice) {
            header.cam-bar {
                a.btn.btn-sm href="/cams" { "< Cams" }
                h1.cam-title { (room.name) }
                span.cam-status id="cam-status" aria-live="polite" {}
                div.cam-controls id="cam-controls" hidden {
                    button.btn.btn-sm type="button" id="cam-video" aria-pressed="false" { "Camera" }
                    button.btn.btn-sm type="button" id="cam-audio" aria-pressed="false" { "Mic" }
                    button.btn.btn-sm.btn-error type="button" id="cam-leave" { "Leave" }
                }
            }
            div.cam-layout {
                div.cam-main {
                    div.card.panel.cam-join id="cam-join" {
                        h2 { "Join the room" }
                        p.muted {
                            "Everyone in the room sees and hears you while your camera and mic are on. "
                            "You can turn them off any time, or just watch."
                        }
                        div.row {
                            button.btn.btn-primary type="button" id="join-cam" { "Join with camera" }
                            button.btn type="button" id="join-watch" { "Just watch" }
                        }
                        p.field-hint.hint-error id="cam-insecure" hidden {
                            "Browsers only share a camera on a secure (https) page, so you can only watch here."
                        }
                    }
                    div.cam-grid id="cam-grid" {}
                }
                aside.cam-side {
                    (donate_panel(user, people, None, None))
                }
            }
        }
        script src="/static/cams.js" defer {}
    };
    layout(&room.name, Some(user), Nav::Cams, &content)
}

// ---------- Donations ----------

pub fn donations_page(
    user: &User,
    people: &[Person],
    to: Option<i64>,
    board: &DonationBoard,
    version: u64,
) -> Markup {
    let content = html! {
        div.home-grid.donate-grid {
            div.vstack {
                (donate_panel(user, people, to, None))
            }
            (donation_board(user, board, version))
        }
    };
    layout("Donate", Some(user), Nav::Donations, &content)
}

/// The form to give someone a donation. `sent` confirms the last one.
pub fn donate_panel(user: &User, people: &[Person], to: Option<i64>, sent: Option<&str>) -> Markup {
    html! {
        section.card.panel id="donate-panel" {
            div.panel-head {
                h2 { "Send a donation" }
                span.badge.badge-warning { "Play money" }
            }
            p.field-hint { "Nothing is charged yet. Donations show who backs whom, on the leaderboard and the beamer." }
            @if let Some(sent) = sent { div.alert.alert-success role="status" { (sent) } }
            form.donate-form hx-post="/donations" hx-target="#donate-panel" hx-swap="outerHTML" {
                (field("To", &html! {
                    select.select.w-full id="donate-to" name="to" required {
                        option value="" disabled selected[to.is_none()] { "Pick someone" }
                        @for p in people.iter().filter(|p| p.id != user.id) {
                            option value=(p.id) selected[to == Some(p.id)] { (p.name) }
                        }
                    }
                }, None))
                (field(&format!("Amount ({CURRENCY})"), &html! {
                    input.input.w-full id="donate-amount" name="amount" inputmode="decimal" required
                        autocomplete="off" placeholder="5.00" autofocus[sent.is_some()];
                }, None))
                (field("Message", &html! {
                    input.input.w-full name="message" maxlength=(DONATION_MESSAGE_MAX) autocomplete="off"
                        placeholder="Optional, shown with the donation";
                }, None))
                button.btn.btn-primary type="submit" { "Donate" }
            }
        }
    }
}

pub struct DonationBoard {
    pub recent: Vec<Donation>,
    pub receivers: Vec<Tally>,
    pub donors: Vec<Tally>,
}

/// Leaderboard and recent donations. Polls, so new donations show up.
pub fn donation_board(user: &User, board: &DonationBoard, version: u64) -> Markup {
    html! {
        section.card.panel id="donation-board"
            hx-get=(format!("/live/donations?v={version}"))
            hx-trigger=(POLL) hx-swap="outerHTML"
        {
            h2 { "Leaderboard" }
            div.tally-grid {
                (tally_list("Most received", &board.receivers, user.id))
                (tally_list("Most generous", &board.donors, user.id))
            }
            h2 { "Recent donations" }
            ol.msg-list {
                @for d in &board.recent {
                    (donation_item(d, user.is_admin, false))
                }
                @if board.recent.is_empty() { li.empty { "No donations yet. Be the first!" } }
            }
        }
    }
}

fn tally_list(title: &str, tallies: &[Tally], me: i64) -> Markup {
    html! {
        div.tally {
            h3 { (title) }
            @if tallies.is_empty() {
                p.muted { "Nobody yet." }
            } @else {
                ol.tally-list {
                    @for (rank, t) in tallies.iter().enumerate() {
                        li.is-me[t.user_id == me] {
                            span.tally-rank { (rank + 1) "." }
                            span.tally-name { (t.name) }
                            span.tally-amount { (fmt_money(t.cents)) }
                            span.field-hint {
                                @if t.count == 1 { "1 donation" } @else { (t.count) " donations" }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn donation_item(d: &Donation, can_delete: bool, is_new: bool) -> Markup {
    html! {
        li.msg.don.msg-new[is_new] {
            div.msg-meta {
                span.don-who {
                    span.msg-name { (d.from_name) }
                    span.don-to { " to " }
                    span.msg-name { (d.to_name) }
                }
                span.don-amount { (fmt_money(d.cents)) }
                time.msg-time datetime=(iso(d.created_at)) { (fmt_time(d.created_at)) }
                @if can_delete {
                    button.msg-del type="button" title="Delete donation" aria-label="Delete donation"
                        hx-post=(format!("/donations/{}/delete", d.id))
                        hx-target="#donation-board" hx-swap="outerHTML"
                        hx-confirm="Delete this donation?"
                    { "X" }
                }
            }
            @if !d.message.is_empty() { p.msg-body { (d.message) } }
        }
    }
}
