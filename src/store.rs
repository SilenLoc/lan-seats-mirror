//! Reads and writes on the database. Every rule about who may do what with a
//! seat lives here, so handlers cannot bypass it.

use std::collections::{BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{
    auth::{User, random_token},
    error::{AppError, AppResult},
    state::now_ms,
};

pub const MAX_GRID: i64 = 30;

pub type Cell = (i64, i64);

pub struct Occupant {
    pub user_id: i64,
    pub name: String,
}

pub struct Room {
    pub id: i64,
    pub name: String,
    pub rows: i64,
    pub cols: i64,
    /// Cells that are not seats: aisles, tables, pillars.
    pub gaps: BTreeSet<Cell>,
    pub seats: HashMap<Cell, Occupant>,
}

impl Room {
    pub fn seat_count(&self) -> i64 {
        self.rows * self.cols - i64::try_from(self.gaps.len()).unwrap_or(0)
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
    /// Room id, room name and cell.
    pub seat: Option<(i64, String, Cell)>,
}

pub struct Invite {
    pub code: String,
    pub note: String,
    pub created_at: i64,
    pub used_at: Option<i64>,
    pub used_by: Option<String>,
}

// ---------- Gaps are stored as a JSON list of "row:col" ----------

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

fn gaps_json(gaps: &BTreeSet<Cell>) -> String {
    let keys: Vec<String> = gaps.iter().map(|(r, c)| format!("{r}:{c}")).collect();
    serde_json::Value::from(keys).to_string()
}

// ---------- Reads ----------

pub fn rooms(conn: &Connection) -> AppResult<Vec<Room>> {
    let mut rooms = conn
        .prepare("SELECT id, name, rows, cols, blocked FROM rooms ORDER BY id")?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .map(|row| {
            let (id, name, rows, cols, gaps) = row?;
            Ok(Room {
                id,
                name,
                rows,
                cols,
                gaps: parse_gaps(&gaps)?,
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
    Ok(conn
        .prepare(
            "SELECT u.id, u.username, u.display_name, u.is_admin, u.created_at,
                    s.room_id, r.name, s.row, s.col
               FROM users u
               LEFT JOIN seats s ON s.user_id = u.id
               LEFT JOIN rooms r ON r.id = s.room_id
              ORDER BY u.id",
        )?
        .query_map([], |r| {
            let room_id: Option<i64> = r.get(5)?;
            let seat = match room_id {
                Some(id) => Some((id, r.get(6)?, (r.get(7)?, r.get(8)?))),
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
            "SELECT i.code, i.note, i.created_at, i.used_at, u.display_name
               FROM invites i LEFT JOIN users u ON u.id = i.used_by
              ORDER BY (i.used_at IS NOT NULL), i.created_at DESC",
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
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn user_count(conn: &Connection) -> AppResult<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?)
}

pub fn invite_is_unused(conn: &Connection, code: &str) -> AppResult<bool> {
    Ok(conn
        .query_row(
            "SELECT used_at IS NULL FROM invites WHERE code = ?1",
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
/// needs an unused invite, which this marks as used.
pub fn create_user(
    conn: &mut Connection,
    display_name: &str,
    username: &str,
    pw_hash: &str,
    invite: &str,
) -> AppResult<User> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let first = user_count(&tx)? == 0;
    if !first && (invite.is_empty() || !invite_is_unused(&tx, invite)?) {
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
            "UPDATE invites SET used_at = ?1, used_by = ?2 WHERE code = ?3",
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

pub fn create_invite(conn: &Connection, note: &str) -> AppResult<String> {
    let code = random_token(12);
    conn.execute(
        "INSERT INTO invites (code, note, created_at) VALUES (?1, ?2, ?3)",
        params![code, note, now_ms()],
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
    if !(0..room.rows).contains(&row) || !(0..room.cols).contains(&col) || room.gaps.contains(&cell)
    {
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

pub fn create_room(conn: &Connection, name: &str, rows: i64, cols: i64) -> AppResult<i64> {
    conn.execute(
        "INSERT INTO rooms (name, rows, cols, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![name, rows, cols, now_ms()],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Renames or resizes a room. Returns how many people lost their seat because
/// it is now outside the room.
pub fn update_room(
    conn: &mut Connection,
    id: i64,
    name: &str,
    rows: i64,
    cols: i64,
) -> AppResult<usize> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let room = room(&tx, id)?;
    let gaps: BTreeSet<Cell> = room
        .gaps
        .into_iter()
        .filter(|(r, c)| *r < rows && *c < cols)
        .collect();
    tx.execute(
        "UPDATE rooms SET name = ?1, rows = ?2, cols = ?3, blocked = ?4 WHERE id = ?5",
        params![name, rows, cols, gaps_json(&gaps), id],
    )?;
    let evicted = tx.execute(
        "DELETE FROM seats WHERE room_id = ?1 AND (row >= ?2 OR col >= ?3)",
        params![id, rows, cols],
    )?;
    tx.commit()?;
    Ok(evicted)
}

/// Turns a free seat into a gap, or a gap back into a seat. An occupied seat
/// must be cleared first.
pub fn toggle_gap(conn: &mut Connection, id: i64, cell: Cell) -> AppResult<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut room = room(&tx, id)?;
    if !(0..room.rows).contains(&cell.0) || !(0..room.cols).contains(&cell.1) {
        return Err(AppError::bad_request("That cell is outside the room"));
    }
    if room.seats.contains_key(&cell) {
        return Err(AppError::conflict(
            "Someone sits there. Remove them from the seat first.",
        ));
    }
    if !room.gaps.remove(&cell) {
        room.gaps.insert(cell);
    }
    tx.execute(
        "UPDATE rooms SET blocked = ?1 WHERE id = ?2",
        params![gaps_json(&room.gaps), id],
    )?;
    tx.commit()?;
    Ok(())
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
