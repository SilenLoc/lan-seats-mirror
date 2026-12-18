//! Reads and writes on the database. Every rule about who may do what with a
//! seat lives here, so handlers cannot bypass it.

use std::collections::{BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{
    auth::{User, random_token},
    error::{AppError, AppResult},
    state::now_ms,
};

/// Largest width or height of a room, in cells.
pub const MAX_GRID: i64 = 40;
/// Most things a room plan may hold.
pub const MAX_ITEMS: usize = 1600;
const LABEL_MAX: usize = 40;
const SEAT_LABEL_MAX: usize = 8;

/// `(row, col)`: the cell a seat sits in.
pub type Cell = (i64, i64);

pub struct Occupant {
    pub user_id: i64,
    pub name: String,
}

/// What can be placed on a room plan. Only seats can be sat in; everything
/// else is furniture that shapes the room.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Seat,
    Table,
    Round,
    Stage,
    Screen,
    Wall,
    Door,
    Window,
    Pillar,
    Plant,
    Zone,
    Text,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Seat => "seat",
            Self::Table => "table",
            Self::Round => "round",
            Self::Stage => "stage",
            Self::Screen => "screen",
            Self::Wall => "wall",
            Self::Door => "door",
            Self::Window => "window",
            Self::Pillar => "pillar",
            Self::Plant => "plant",
            Self::Zone => "zone",
            Self::Text => "text",
        }
    }

    /// Drawing order: zones at the bottom, seats on top.
    pub fn layer(self) -> u8 {
        match self {
            Self::Zone => 0,
            Self::Text => 2,
            Self::Seat => 3,
            _ => 1,
        }
    }
}

fn one() -> i64 {
    1
}

/// One thing on the plan, covering `w` × `h` cells from its top-left cell `(x, y)`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Stable across edits, so an occupant moves along with their seat.
    pub id: i64,
    pub kind: Kind,
    pub x: i64,
    pub y: i64,
    #[serde(default = "one")]
    pub w: i64,
    #[serde(default = "one")]
    pub h: i64,
    #[serde(default)]
    pub label: String,
}

impl Item {
    pub fn cell(&self) -> Cell {
        (self.y, self.x)
    }

    /// A seat's own label, or its row letter and column number.
    pub fn seat_label(&self) -> String {
        if self.label.is_empty() {
            seat_label(self.cell())
        } else {
            self.label.clone()
        }
    }
}

/// A top-down room plan on a grid of `width` × `height` cells.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Layout {
    pub width: i64,
    pub height: i64,
    pub items: Vec<Item>,
}

impl Layout {
    pub fn seats(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.kind == Kind::Seat)
    }

    pub fn seat_at(&self, cell: Cell) -> Option<&Item> {
        self.seats().find(|i| i.cell() == cell)
    }

    /// Checks a plan sent by the planner and tidies its labels.
    pub fn validated(mut self) -> AppResult<Self> {
        let bad = |m: String| Err(AppError::bad_request(m));
        if !(1..=MAX_GRID).contains(&self.width) || !(1..=MAX_GRID).contains(&self.height) {
            return bad(format!(
                "The room must be 1 to {MAX_GRID} cells wide and deep"
            ));
        }
        if self.items.len() > MAX_ITEMS {
            return bad(format!("A room can hold at most {MAX_ITEMS} things"));
        }
        let mut ids = BTreeSet::new();
        let mut seats = BTreeSet::new();
        for item in &mut self.items {
            if item.id <= 0 || !ids.insert(item.id) {
                return bad("Every item needs its own id".into());
            }
            if item.kind == Kind::Seat && (item.w != 1 || item.h != 1) {
                return bad("A seat takes exactly one cell".into());
            }
            if item.x < 0
                || item.y < 0
                || item.w < 1
                || item.h < 1
                || item.x + item.w > self.width
                || item.y + item.h > self.height
            {
                return bad(format!("A {} sticks out of the room", item.kind.as_str()));
            }
            if item.kind == Kind::Seat && !seats.insert(item.cell()) {
                return bad("Two seats are on the same spot".into());
            }
            item.label = item.label.trim().to_string();
            let max = if item.kind == Kind::Seat {
                SEAT_LABEL_MAX
            } else {
                LABEL_MAX
            };
            if item.label.chars().count() > max {
                return bad(format!(
                    "A {} label can be at most {max} characters",
                    item.kind.as_str()
                ));
            }
        }
        Ok(self)
    }

    /// The plan of a room made before the planner existed: a full grid of
    /// seats with some cells left out.
    fn from_grid(rows: i64, cols: i64, gaps: &BTreeSet<Cell>) -> Self {
        let mut items = Vec::new();
        for row in 0..rows {
            for col in 0..cols {
                if !gaps.contains(&(row, col)) {
                    items.push(Item {
                        id: row * 1000 + col + 1,
                        kind: Kind::Seat,
                        x: col,
                        y: row,
                        w: 1,
                        h: 1,
                        label: String::new(),
                    });
                }
            }
        }
        Self {
            width: cols,
            height: rows,
            items,
        }
    }
}

pub struct Room {
    pub id: i64,
    pub name: String,
    pub layout: Layout,
    pub seats: HashMap<Cell, Occupant>,
}

impl Room {
    pub fn seat_count(&self) -> usize {
        self.layout.seats().count()
    }

    pub fn seated(&self) -> usize {
        self.seats.len()
    }

    pub fn seat_of(&self, user_id: i64) -> Option<Cell> {
        self.seats
            .iter()
            .find(|(_, o)| o.user_id == user_id)
            .map(|(cell, _)| *cell)
    }

    pub fn label_of(&self, cell: Cell) -> String {
        self.layout
            .seat_at(cell)
            .map_or_else(|| seat_label(cell), Item::seat_label)
    }
}

/// Row letters A..Z, then AA, AB, ... and the 1-based column number.
pub fn seat_label((row, col): Cell) -> String {
    let mut letters = Vec::new();
    let mut n = row;
    loop {
        letters.push(char::from(b'A' + u8::try_from(n % 26).unwrap_or(0)));
        n = n / 26 - 1;
        if n < 0 {
            break;
        }
    }
    letters.reverse();
    format!("{}{}", letters.into_iter().collect::<String>(), col + 1)
}

pub struct Message {
    pub id: i64,
    pub body: String,
    pub created_at: i64,
    pub user_id: i64,
    pub name: String,
}

pub struct Member {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
    pub created_at: i64,
    /// Room name and seat label.
    pub seat: Option<(String, String)>,
}

pub struct Invite {
    pub code: String,
    pub note: String,
    pub created_at: i64,
    pub used_at: Option<i64>,
    pub used_by: Option<String>,
    /// A reusable link signs up any number of people until it is deleted.
    pub reusable: bool,
    pub uses: i64,
}

// ---------- Rooms from before the planner store gaps as a JSON list of "row:col" ----------

fn parse_gaps(json: &str) -> AppResult<BTreeSet<Cell>> {
    let keys: Vec<String> = serde_json::from_str(json)?;
    Ok(keys
        .iter()
        .filter_map(|k| {
            let (r, c) = k.split_once(':')?;
            Some((r.parse().ok()?, c.parse().ok()?))
        })
        .collect())
}

// ---------- Reads ----------

pub fn rooms(conn: &Connection) -> AppResult<Vec<Room>> {
    let mut rooms = conn
        .prepare("SELECT id, name, rows, cols, blocked, layout FROM rooms ORDER BY id")?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?
        .map(|row| {
            let (id, name, rows, cols, gaps, layout) = row?;
            let layout = match layout {
                Some(json) => serde_json::from_str(&json)?,
                None => Layout::from_grid(rows, cols, &parse_gaps(&gaps)?),
            };
            Ok(Room {
                id,
                name,
                layout,
                seats: HashMap::new(),
            })
        })
        .collect::<AppResult<Vec<_>>>()?;

    let seated = conn
        .prepare(
            "SELECT s.room_id, s.row, s.col, u.id, u.display_name
               FROM seats s JOIN users u ON u.id = s.user_id",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                (r.get(1)?, r.get(2)?),
                Occupant {
                    user_id: r.get(3)?,
                    name: r.get(4)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (room_id, cell, occupant) in seated {
        if let Some(room) = rooms.iter_mut().find(|r| r.id == room_id) {
            room.seats.insert(cell, occupant);
        }
    }
    Ok(rooms)
}

pub fn room(conn: &Connection, id: i64) -> AppResult<Room> {
    rooms(conn)?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| AppError::not_found("Room not found"))
}

pub fn messages(conn: &Connection, limit: i64) -> AppResult<Vec<Message>> {
    Ok(conn
        .prepare(
            "SELECT m.id, m.body, m.created_at, u.id, u.display_name
               FROM messages m JOIN users u ON u.id = m.user_id
              ORDER BY m.id DESC LIMIT ?1",
        )?
        .query_map([limit], |r| {
            Ok(Message {
                id: r.get(0)?,
                body: r.get(1)?,
                created_at: r.get(2)?,
                user_id: r.get(3)?,
                name: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn members(conn: &Connection) -> AppResult<Vec<Member>> {
    let rooms = rooms(conn)?;
    Ok(conn
        .prepare(
            "SELECT u.id, u.username, u.display_name, u.is_admin, u.created_at,
                    s.room_id, s.row, s.col
               FROM users u
               LEFT JOIN seats s ON s.user_id = u.id
              ORDER BY u.id",
        )?
        .query_map([], |r| {
            let room_id: Option<i64> = r.get(5)?;
            let seat = match room_id {
                Some(id) => {
                    let cell = (r.get(6)?, r.get(7)?);
                    rooms
                        .iter()
                        .find(|room| room.id == id)
                        .map(|room| (room.name.clone(), room.label_of(cell)))
                }
                None => None,
            };
            Ok(Member {
                id: r.get(0)?,
                username: r.get(1)?,
                display_name: r.get(2)?,
                is_admin: r.get(3)?,
                created_at: r.get(4)?,
                seat,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn invites(conn: &Connection) -> AppResult<Vec<Invite>> {
    Ok(conn
        .prepare(
            "SELECT i.code, i.note, i.created_at, i.used_at, u.display_name, i.reusable, i.uses
               FROM invites i LEFT JOIN users u ON u.id = i.used_by
              ORDER BY i.reusable DESC, (i.used_at IS NOT NULL), i.created_at DESC",
        )?
        .query_map([], |r| {
            let used_at: Option<i64> = r.get(3)?;
            let used_by: Option<String> = r.get(4)?;
            Ok(Invite {
                code: r.get(0)?,
                note: r.get(1)?,
                created_at: r.get(2)?,
                used_at,
                // The account may have been removed since; the invite stays used.
                used_by: used_at.map(|_| used_by.unwrap_or_else(|| "a removed user".into())),
                reusable: r.get(5)?,
                uses: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn user_count(conn: &Connection) -> AppResult<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?)
}

/// Whether `code` can still sign someone up: a reusable invite, or a
/// single-use one nobody has used yet.
pub fn invite_is_valid(conn: &Connection, code: &str) -> AppResult<bool> {
    Ok(conn
        .query_row(
            "SELECT reusable OR used_at IS NULL FROM invites WHERE code = ?1",
            [code],
            |r| r.get::<_, bool>(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// The user and password hash for a login attempt.
pub fn login_candidate(conn: &Connection, username: &str) -> AppResult<Option<(User, String)>> {
    Ok(conn
        .query_row(
            "SELECT id, username, display_name, is_admin, pw_hash FROM users WHERE username = ?1",
            [username],
            |r| {
                Ok((
                    User {
                        id: r.get(0)?,
                        username: r.get(1)?,
                        display_name: r.get(2)?,
                        is_admin: r.get(3)?,
                    },
                    r.get(4)?,
                ))
            },
        )
        .optional()?)
}

// ---------- Accounts ----------

/// Creates an account. The first account becomes the admin; every later one
/// needs a valid invite. A single-use invite is marked as used; a reusable one
/// only counts the sign-up.
pub fn create_user(
    conn: &mut Connection,
    display_name: &str,
    username: &str,
    pw_hash: &str,
    invite: &str,
) -> AppResult<User> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let first = user_count(&tx)? == 0;
    if !first && (invite.is_empty() || !invite_is_valid(&tx, invite)?) {
        return Err(AppError::forbidden(
            "This invite link is not valid or has already been used. Ask the admin for a new one.",
        ));
    }
    let taken = tx
        .query_row(
            "SELECT 1 FROM users WHERE username = ?1",
            [username],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if taken {
        return Err(AppError::conflict("That username is taken"));
    }
    let now = now_ms();
    tx.execute(
        "INSERT INTO users (username, display_name, pw_hash, is_admin, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![username, display_name, pw_hash, first, now],
    )?;
    let id = tx.last_insert_rowid();
    if !first {
        tx.execute(
            "UPDATE invites SET uses = uses + 1,
                    used_at = CASE WHEN reusable THEN used_at ELSE ?1 END,
                    used_by = CASE WHEN reusable THEN used_by ELSE ?2 END
              WHERE code = ?3",
            params![now, id, invite],
        )?;
    }
    tx.commit()?;
    Ok(User {
        id,
        username: username.to_string(),
        display_name: display_name.to_string(),
        is_admin: first,
    })
}

pub fn delete_user(conn: &Connection, admin: &User, id: i64) -> AppResult<()> {
    if id == admin.id {
        return Err(AppError::bad_request("You cannot remove your own account"));
    }
    conn.execute("DELETE FROM users WHERE id = ?1", [id])?;
    Ok(())
}

/// Makes `id` an admin or a normal user. Admins cannot demote themselves, so
/// there is always at least one admin left.
pub fn set_admin(conn: &Connection, admin: &User, id: i64, is_admin: bool) -> AppResult<()> {
    if id == admin.id {
        return Err(AppError::bad_request(
            "You cannot change your own admin rights",
        ));
    }
    let changed = conn.execute(
        "UPDATE users SET is_admin = ?1 WHERE id = ?2",
        params![is_admin, id],
    )?;
    if changed == 0 {
        return Err(AppError::not_found("User not found"));
    }
    Ok(())
}

pub fn create_invite(conn: &Connection, note: &str, reusable: bool) -> AppResult<String> {
    let code = random_token(12);
    conn.execute(
        "INSERT INTO invites (code, note, created_at, reusable) VALUES (?1, ?2, ?3, ?4)",
        params![code, note, now_ms(), reusable],
    )?;
    Ok(code)
}

pub fn delete_invite(conn: &Connection, code: &str) -> AppResult<()> {
    conn.execute("DELETE FROM invites WHERE code = ?1", [code])?;
    Ok(())
}

// ---------- Seats ----------

/// Sits `user` in a free seat, moving them if they already sit elsewhere.
pub fn take_seat(conn: &mut Connection, user: &User, room_id: i64, cell: Cell) -> AppResult<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let room = room(&tx, room_id)?;
    let (row, col) = cell;
    if room.layout.seat_at(cell).is_none() {
        return Err(AppError::bad_request("That spot is not a seat"));
    }
    match room.seats.get(&cell) {
        Some(o) if o.user_id == user.id => return Ok(()),
        Some(_) => return Err(AppError::conflict("Someone is already sitting there")),
        None => {}
    }
    tx.execute("DELETE FROM seats WHERE user_id = ?1", [user.id])?;
    tx.execute(
        "INSERT INTO seats (room_id, row, col, user_id, since) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![room_id, row, col, user.id, now_ms()],
    )?;
    tx.commit()?;
    Ok(())
}

/// Frees the seat of `user_id`. Users can only call this for themselves; the
/// admin also through [`clear_seat`].
pub fn leave_seat(conn: &Connection, user_id: i64) -> AppResult<()> {
    conn.execute("DELETE FROM seats WHERE user_id = ?1", [user_id])?;
    Ok(())
}

pub fn clear_seat(conn: &Connection, room_id: i64, (row, col): Cell) -> AppResult<()> {
    conn.execute(
        "DELETE FROM seats WHERE room_id = ?1 AND row = ?2 AND col = ?3",
        params![room_id, row, col],
    )?;
    Ok(())
}

// ---------- Rooms ----------

/// Starting points for a new room.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Template {
    #[default]
    Empty,
    /// Rows of seats facing a screen, with an aisle down the middle.
    Rows,
    /// Rows of long tables with seats on both sides.
    Tables,
}

impl Template {
    pub fn layout(self) -> Layout {
        let mut items = Vec::new();
        let mut add = |kind, x, y, w, h, label: &str| {
            let id = i64::try_from(items.len()).unwrap_or(0) + 1;
            items.push(Item {
                id,
                kind,
                x,
                y,
                w,
                h,
                label: label.to_string(),
            });
        };
        match self {
            Self::Empty => {
                add(Kind::Stage, 6, 0, 8, 2, "Stage");
                Layout {
                    width: 20,
                    height: 14,
                    items,
                }
            }
            Self::Rows => {
                add(Kind::Screen, 3, 0, 9, 1, "Screen");
                for row in 0..6 {
                    for col in (1..7).chain(8..14) {
                        add(Kind::Seat, col, row + 2, 1, 1, "");
                    }
                }
                add(Kind::Door, 14, 8, 1, 2, "");
                Layout {
                    width: 15,
                    height: 10,
                    items,
                }
            }
            Self::Tables => {
                add(Kind::Stage, 5, 0, 8, 2, "Stage");
                for block in 0..3 {
                    let y = 3 + block * 4;
                    for (x0, x1) in [(1, 8), (10, 17)] {
                        for x in x0..x1 {
                            add(Kind::Seat, x, y, 1, 1, "");
                        }
                        add(Kind::Table, x0, y + 1, x1 - x0, 1, "");
                        for x in x0..x1 {
                            add(Kind::Seat, x, y + 2, 1, 1, "");
                        }
                    }
                }
                add(Kind::Door, 0, 13, 1, 2, "");
                Layout {
                    width: 18,
                    height: 15,
                    items,
                }
            }
        }
    }
}

pub fn create_room(conn: &Connection, name: &str, template: Template) -> AppResult<i64> {
    let layout = template.layout();
    conn.execute(
        "INSERT INTO rooms (name, rows, cols, layout, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            name,
            layout.height,
            layout.width,
            serde_json::to_string(&layout)?,
            now_ms()
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Saves a room's name and plan. People keep their seat when it moved (it
/// keeps its id); returns how many lost theirs because it was removed.
pub fn save_room(conn: &mut Connection, id: i64, name: &str, layout: &Layout) -> AppResult<usize> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let room = room(&tx, id)?;
    let sitting = tx
        .prepare("SELECT row, col, user_id, since FROM seats WHERE room_id = ?1")?
        .query_map([id], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<Vec<(Cell, i64, i64)>>>()?;
    tx.execute("DELETE FROM seats WHERE room_id = ?1", [id])?;
    let mut evicted = 0;
    for (cell, user_id, since) in sitting {
        let moved_to = room
            .layout
            .seat_at(cell)
            .and_then(|old| layout.seats().find(|new| new.id == old.id))
            .map(Item::cell);
        if let Some((row, col)) = moved_to {
            tx.execute(
                "INSERT INTO seats (room_id, row, col, user_id, since) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, row, col, user_id, since],
            )?;
        } else {
            evicted += 1;
        }
    }
    tx.execute(
        "UPDATE rooms SET name = ?1, rows = ?2, cols = ?3, blocked = '[]', layout = ?4 WHERE id = ?5",
        params![
            name,
            layout.height,
            layout.width,
            serde_json::to_string(layout)?,
            id
        ],
    )?;
    tx.commit()?;
    Ok(evicted)
}

pub fn delete_room(conn: &Connection, id: i64) -> AppResult<()> {
    conn.execute("DELETE FROM rooms WHERE id = ?1", [id])?;
    Ok(())
}

// ---------- Messages ----------

pub fn post_message(conn: &Connection, user: &User, body: &str) -> AppResult<()> {
    conn.execute(
        "INSERT INTO messages (user_id, body, created_at) VALUES (?1, ?2, ?3)",
        params![user.id, body, now_ms()],
    )?;
    Ok(())
}

/// Authors can delete their own messages; the admin can delete any.
pub fn delete_message(conn: &Connection, user: &User, id: i64) -> AppResult<()> {
    let author: Option<i64> = conn
        .query_row("SELECT user_id FROM messages WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    match author {
        None => return Err(AppError::not_found("Message not found")),
        Some(author) if author != user.id && !user.is_admin => {
            return Err(AppError::forbidden("You can only delete your own messages"));
        }
        Some(_) => {}
    }
    conn.execute("DELETE FROM messages WHERE id = ?1", [id])?;
    Ok(())
}

pub fn clear_messages(conn: &Connection) -> AppResult<()> {
    conn.execute("DELETE FROM messages", [])?;
    Ok(())
}

// ---------- Cam rooms ----------

/// Most cam rooms there can be at once.
pub const MAX_CAM_ROOMS: i64 = 30;

pub struct CamRoom {
    pub id: i64,
    pub name: String,
    pub created_by: Option<i64>,
}

impl CamRoom {
    /// Whoever opened a room can close it again; admins can close any.
    pub fn can_close(&self, user: &User) -> bool {
        user.is_admin || self.created_by == Some(user.id)
    }
}

pub fn cam_rooms(conn: &Connection) -> AppResult<Vec<CamRoom>> {
    Ok(conn
        .prepare("SELECT id, name, created_by FROM cam_rooms ORDER BY id")?
        .query_map([], |r| {
            Ok(CamRoom {
                id: r.get(0)?,
                name: r.get(1)?,
                created_by: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn cam_room(conn: &Connection, id: i64) -> AppResult<CamRoom> {
    conn.query_row(
        "SELECT id, name, created_by FROM cam_rooms WHERE id = ?1",
        [id],
        |r| {
            Ok(CamRoom {
                id: r.get(0)?,
                name: r.get(1)?,
                created_by: r.get(2)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| AppError::not_found("This cam room was closed"))
}

pub fn create_cam_room(conn: &Connection, user: &User, name: &str) -> AppResult<i64> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM cam_rooms", [], |r| r.get(0))?;
    if count >= MAX_CAM_ROOMS {
        return Err(AppError::conflict(format!(
            "There are already {MAX_CAM_ROOMS} cam rooms. Close one first."
        )));
    }
    conn.execute(
        "INSERT INTO cam_rooms (name, created_by, created_at) VALUES (?1, ?2, ?3)",
        params![name, user.id, now_ms()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn delete_cam_room(conn: &Connection, user: &User, id: i64) -> AppResult<()> {
    if !cam_room(conn, id)?.can_close(user) {
        return Err(AppError::forbidden(
            "Only whoever opened this room or an admin can close it",
        ));
    }
    conn.execute("DELETE FROM cam_rooms WHERE id = ?1", [id])?;
    Ok(())
}

// ---------- Donations ----------
//
// Play money for now: a donation only records who gave how much to whom.
// Nothing is charged and nobody has a balance to spend from.

pub struct Donation {
    pub id: i64,
    pub from_name: String,
    pub to_name: String,
    pub cents: i64,
    pub message: String,
    pub created_at: i64,
}

/// A person's donations added up.
pub struct Tally {
    pub user_id: i64,
    pub name: String,
    pub cents: i64,
    pub count: i64,
}

/// Someone who can receive a donation.
pub struct Person {
    pub id: i64,
    pub name: String,
}

pub fn people(conn: &Connection) -> AppResult<Vec<Person>> {
    Ok(conn
        .prepare("SELECT id, display_name FROM users ORDER BY display_name COLLATE NOCASE, id")?
        .query_map([], |r| {
            Ok(Person {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// The newest donations first.
pub fn donations(conn: &Connection, limit: i64) -> AppResult<Vec<Donation>> {
    Ok(conn
        .prepare(
            "SELECT d.id, f.display_name, t.display_name,
                    d.amount_cents, d.message, d.created_at
               FROM donations d
               JOIN users f ON f.id = d.from_user
               JOIN users t ON t.id = d.to_user
              ORDER BY d.id DESC LIMIT ?1",
        )?
        .query_map([limit], |r| {
            Ok(Donation {
                id: r.get(0)?,
                from_name: r.get(1)?,
                to_name: r.get(2)?,
                cents: r.get(3)?,
                message: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// Who received (`by` = `to_user`) or gave (`by` = `from_user`) the most.
fn tallies(conn: &Connection, by: &str, limit: i64) -> AppResult<Vec<Tally>> {
    // `by` is one of two constant column names, never user input.
    Ok(conn
        .prepare(&format!(
            "SELECT u.id, u.display_name, SUM(d.amount_cents), COUNT(*)
               FROM donations d JOIN users u ON u.id = d.{by}
              GROUP BY u.id
              ORDER BY SUM(d.amount_cents) DESC, u.display_name COLLATE NOCASE
              LIMIT ?1"
        ))?
        .query_map([limit], |r| {
            Ok(Tally {
                user_id: r.get(0)?,
                name: r.get(1)?,
                cents: r.get(2)?,
                count: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn top_receivers(conn: &Connection, limit: i64) -> AppResult<Vec<Tally>> {
    tallies(conn, "to_user", limit)
}

pub fn top_donors(conn: &Connection, limit: i64) -> AppResult<Vec<Tally>> {
    tallies(conn, "from_user", limit)
}

/// Records a donation from `from` to someone else.
pub fn donate(
    conn: &Connection,
    from: &User,
    to: i64,
    cents: i64,
    message: &str,
) -> AppResult<String> {
    if to == from.id {
        return Err(AppError::bad_request("You cannot donate to yourself"));
    }
    let name: String = conn
        .query_row("SELECT display_name FROM users WHERE id = ?1", [to], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or_else(|| AppError::not_found("That person does not exist (any more)"))?;
    conn.execute(
        "INSERT INTO donations (from_user, to_user, amount_cents, message, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![from.id, to, cents, message, now_ms()],
    )?;
    Ok(name)
}

pub fn delete_donation(conn: &Connection, id: i64) -> AppResult<()> {
    conn.execute("DELETE FROM donations WHERE id = ?1", [id])?;
    Ok(())
}

pub fn clear_donations(conn: &Connection) -> AppResult<()> {
    conn.execute("DELETE FROM donations", [])?;
    Ok(())
}
