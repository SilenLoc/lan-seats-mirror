use std::path::Path;

use rusqlite::Connection;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users (
  id INTEGER PRIMARY KEY,
  username TEXT NOT NULL UNIQUE,
  display_name TEXT NOT NULL,
  pw_hash TEXT NOT NULL,
  is_admin INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
  token_hash TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS invites (
  code TEXT PRIMARY KEY,
  note TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  used_at INTEGER,
  used_by INTEGER REFERENCES users(id) ON DELETE SET NULL,
  reusable INTEGER NOT NULL DEFAULT 0,
  uses INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS rooms (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  rows INTEGER NOT NULL,
  cols INTEGER NOT NULL,
  blocked TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL,
  layout TEXT
);
CREATE TABLE IF NOT EXISTS seats (
  room_id INTEGER NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
  row INTEGER NOT NULL,
  col INTEGER NOT NULL,
  user_id INTEGER NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
  since INTEGER NOT NULL,
  PRIMARY KEY (room_id, row, col)
);
CREATE TABLE IF NOT EXISTS cam_rooms (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  created_by INTEGER REFERENCES users(id) ON DELETE SET NULL,
  created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS donations (
  id INTEGER PRIMARY KEY,
  from_user INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  to_user INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  amount_cents INTEGER NOT NULL CHECK (amount_cents > 0),
  message TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS donations_to ON donations(to_user);
CREATE INDEX IF NOT EXISTS donations_from ON donations(from_user);
CREATE TABLE IF NOT EXISTS messages (
  id INTEGER PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  body TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
";

fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")?;
    conn.execute_batch(SCHEMA)?;
    migrate(conn)
}

/// Brings databases made by older versions up to date.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    // 0.3: rooms get a free-form plan (JSON). Without one, a room is the old
    // grid of `rows` × `cols` seats minus the `blocked` cells.
    add_column(conn, "rooms", "layout", "TEXT")?;
    // Reusable invite links sign up any number of people until deleted.
    add_column(conn, "invites", "reusable", "INTEGER NOT NULL DEFAULT 0")?;
    add_column(conn, "invites", "uses", "INTEGER NOT NULL DEFAULT 0")
}

/// Adds `column` to `table` unless it is there already. Only called with
/// constant names, never with user input.
fn add_column(conn: &Connection, table: &str, column: &str, decl: &str) -> rusqlite::Result<()> {
    let exists = conn
        .prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?
        .exists([table, column])?;
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
    }
    Ok(())
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA journal_mode = WAL;")?;
    init(&conn)?;
    Ok(conn)
}

#[cfg(test)]
pub fn open_in_memory() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    init(&conn)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    #[test]
    fn old_invite_tables_gain_the_new_columns() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE invites (code TEXT PRIMARY KEY, note TEXT NOT NULL DEFAULT '',
               created_at INTEGER NOT NULL, used_at INTEGER, used_by INTEGER);
             INSERT INTO invites (code, created_at) VALUES ('old', 1);",
        )
        .unwrap();
        super::init(&conn).unwrap();
        super::init(&conn).unwrap();
        let (reusable, uses): (bool, i64) = conn
            .query_row("SELECT reusable, uses FROM invites", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert!(!reusable);
        assert_eq!(uses, 0);
    }
}
