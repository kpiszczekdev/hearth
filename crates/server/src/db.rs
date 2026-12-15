//! SQLite storage. Every call is short, so a single mutex-guarded connection is enough
//! for a server with a few thousand people on it.

use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use hearth_proto::{
    Channel, ChannelId, ChannelKind, DirectMessage, Message, Space, SpaceId, UserId,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::util::new_invite;

/// A sign-in not used for this long stops working.
const SESSION_LIFE_MS: i64 = 30 * 24 * 3600 * 1000;

/// Daily copies of the database kept.
const BACKUPS_KEPT: usize = 14;

pub struct Db {
    conn: Mutex<Connection>,
}

pub struct UserRow {
    pub id: UserId,
    pub name: String,
    pub hash: String,
}

pub struct SpaceRow {
    pub id: SpaceId,
    pub name: String,
    pub owner_id: UserId,
    pub invite: String,
}

/// Writes today's copy of the database to `dir` unless it is there already, and drops
/// the oldest copies. Safe while the server runs: SQLite copies one consistent state.
pub fn backup(db: &Path, dir: &Path, now: i64) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let conn = Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    let day: String = conn.query_row("SELECT date(?1 / 1000, 'unixepoch')", [now], |r| r.get(0))?;
    let file = dir.join(format!("hearth-{day}.db"));
    if !file.exists() {
        // Under another name until complete, so a copy with the right name is whole.
        let part = dir.join("unfinished");
        let _ = std::fs::remove_file(&part);
        conn.execute("VACUUM INTO ?1", [part.to_string_lossy()])?;
        std::fs::rename(&part, &file)?;
    }
    let mut copies: Vec<_> = std::fs::read_dir(dir)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("hearth-") && n.ends_with(".db"))
        })
        .collect();
    copies.sort();
    let extra = copies.len().saturating_sub(BACKUPS_KEPT);
    for old in &copies[..extra] {
        std::fs::remove_file(old)?;
    }
    Ok(())
}

fn kind_str(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Text => "text",
        ChannelKind::Voice => "voice",
    }
}

fn kind_from(s: &str) -> ChannelKind {
    if s == "voice" {
        ChannelKind::Voice
    } else {
        ChannelKind::Text
    }
}

fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if f.code == rusqlite::ErrorCode::ConstraintViolation)
}

fn channel_row(r: &rusqlite::Row) -> rusqlite::Result<Channel> {
    Ok(Channel {
        id: r.get(0)?,
        space_id: r.get(1)?,
        name: r.get(2)?,
        kind: kind_from(&r.get::<_, String>(3)?),
    })
}

fn user_row(r: &rusqlite::Row) -> rusqlite::Result<UserRow> {
    Ok(UserRow {
        id: r.get(0)?,
        name: r.get(1)?,
        hash: r.get(2)?,
    })
}

fn space_row(r: &rusqlite::Row) -> rusqlite::Result<SpaceRow> {
    Ok(SpaceRow {
        id: r.get(0)?,
        name: r.get(1)?,
        owner_id: r.get(2)?,
        invite: r.get(3)?,
    })
}

/// Inserts a space with a unique invite code and its owner as first member. Runs
/// inside the caller's transaction.
fn insert_space(c: &Connection, owner: UserId, name: &str, now: i64) -> Result<SpaceId> {
    let id = loop {
        match c.execute(
            "INSERT INTO spaces (name, owner_id, invite, created) VALUES (?1, ?2, ?3, ?4)",
            params![name, owner, new_invite(), now],
        ) {
            Ok(_) => break c.last_insert_rowid(),
            Err(e) if is_unique_violation(&e) => continue,
            Err(e) => return Err(e.into()),
        }
    };
    c.execute(
        "INSERT INTO members (space_id, user_id, joined) VALUES (?1, ?2, ?3)",
        params![id, owner, now],
    )?;
    Ok(id)
}

impl Db {
    /// Opens or creates the database. A database from before spaces existed has its
    /// channels and every account moved into one space called `legacy_space_name`.
    pub fn open(path: &Path, legacy_space_name: &str) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS users (
                 id INTEGER PRIMARY KEY,
                 name TEXT NOT NULL UNIQUE COLLATE NOCASE,
                 hash TEXT NOT NULL,
                 admin INTEGER NOT NULL DEFAULT 0,
                 created INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sessions (
                 token_hash TEXT PRIMARY KEY,
                 user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 created INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS spaces (
                 id INTEGER PRIMARY KEY,
                 name TEXT NOT NULL,
                 owner_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 invite TEXT NOT NULL UNIQUE,
                 created INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS members (
                 space_id INTEGER NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
                 user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 joined INTEGER NOT NULL,
                 PRIMARY KEY (space_id, user_id)
             );
             CREATE INDEX IF NOT EXISTS members_user ON members(user_id);
             CREATE TABLE IF NOT EXISTS channels (
                 id INTEGER PRIMARY KEY,
                 name TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 space_id INTEGER REFERENCES spaces(id) ON DELETE CASCADE
             );
             CREATE TABLE IF NOT EXISTS messages (
                 id INTEGER PRIMARY KEY,
                 channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
                 author_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 content TEXT NOT NULL,
                 ts INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS messages_channel ON messages(channel_id, id);
             CREATE TABLE IF NOT EXISTS dms (
                 id INTEGER PRIMARY KEY,
                 from_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 to_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 content TEXT NOT NULL,
                 ts INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS dms_pair ON dms(from_id, to_id, id);",
        )?;

        // Version 1 had one community per server and channels without a space.
        let has_space_col = conn
            .prepare("SELECT 1 FROM pragma_table_info('channels') WHERE name = 'space_id'")?
            .exists([])?;
        if !has_space_col {
            conn.execute_batch(
                "ALTER TABLE channels ADD COLUMN space_id INTEGER REFERENCES spaces(id) ON DELETE CASCADE",
            )?;
        }
        let orphans: i64 = conn.query_row(
            "SELECT COUNT(*) FROM channels WHERE space_id IS NULL",
            [],
            |r| r.get(0),
        )?;
        if orphans > 0 {
            let tx = conn.transaction()?;
            let owner: Option<UserId> = tx
                .query_row("SELECT id FROM users ORDER BY id LIMIT 1", [], |r| r.get(0))
                .optional()?;
            match owner {
                Some(owner) => {
                    let now = crate::util::now_ms();
                    let space = insert_space(&tx, owner, legacy_space_name, now)?;
                    tx.execute(
                        "UPDATE channels SET space_id = ?1 WHERE space_id IS NULL",
                        [space],
                    )?;
                    tx.execute(
                        "INSERT OR IGNORE INTO members (space_id, user_id, joined)
                         SELECT ?1, id, ?2 FROM users",
                        params![space, now],
                    )?;
                }
                // Only the seeded starter channels of an unused server.
                None => {
                    tx.execute("DELETE FROM channels WHERE space_id IS NULL", [])?;
                }
            }
            tx.commit()?;
        }
        conn.execute_batch("CREATE INDEX IF NOT EXISTS channels_space ON channels(space_id);")?;

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ── Accounts ──

    pub fn user_count(&self) -> Result<i64> {
        Ok(self
            .c()
            .query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?)
    }

    /// Returns `None` when the name is taken.
    pub fn create_user(&self, name: &str, hash: &str, now: i64) -> Result<Option<UserRow>> {
        let c = self.c();
        match c.execute(
            "INSERT INTO users (name, hash, created) VALUES (?1, ?2, ?3)",
            params![name, hash, now],
        ) {
            Ok(_) => Ok(Some(UserRow {
                id: c.last_insert_rowid(),
                name: name.to_string(),
                hash: hash.to_string(),
            })),
            Err(e) if is_unique_violation(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Gives an account a new password and signs it out everywhere. False when there
    /// is no account by that name.
    pub fn set_password(&self, name: &str, hash: &str) -> Result<bool> {
        let c = self.c();
        let id: Option<i64> = c
            .query_row("SELECT id FROM users WHERE name = ?1", [name], |r| r.get(0))
            .optional()?;
        let Some(id) = id else {
            return Ok(false);
        };
        c.execute(
            "UPDATE users SET hash = ?1 WHERE id = ?2",
            params![hash, id],
        )?;
        c.execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
        Ok(true)
    }

    pub fn user_by_name(&self, name: &str) -> Result<Option<UserRow>> {
        Ok(self
            .c()
            .query_row(
                "SELECT id, name, hash FROM users WHERE name = ?1",
                [name],
                user_row,
            )
            .optional()?)
    }

    pub fn user_by_id(&self, id: UserId) -> Result<Option<UserRow>> {
        Ok(self
            .c()
            .query_row(
                "SELECT id, name, hash FROM users WHERE id = ?1",
                [id],
                user_row,
            )
            .optional()?)
    }

    /// The user, everyone who shares a space with them, and everyone they have
    /// exchanged direct messages with.
    pub fn visible_users(&self, user: UserId) -> Result<Vec<UserRow>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, name, hash FROM users WHERE id = ?1
                OR id IN (SELECT m2.user_id FROM members m1
                          JOIN members m2 ON m1.space_id = m2.space_id
                          WHERE m1.user_id = ?1)
                OR id IN (SELECT to_id FROM dms WHERE from_id = ?1)
                OR id IN (SELECT from_id FROM dms WHERE to_id = ?1)
             ORDER BY name COLLATE NOCASE",
        )?;
        let rows = st
            .query_map([user], user_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Ids of [`Db::visible_users`] minus the user: who hears about their presence.
    pub fn audience(&self, user: UserId) -> Result<Vec<UserId>> {
        Ok(self
            .visible_users(user)?
            .into_iter()
            .map(|u| u.id)
            .filter(|id| *id != user)
            .collect())
    }

    pub fn create_session(&self, token_hash: &str, user: UserId, now: i64) -> Result<()> {
        self.c().execute(
            "INSERT INTO sessions (token_hash, user_id, created) VALUES (?1, ?2, ?3)",
            params![token_hash, user, now],
        )?;
        Ok(())
    }

    /// Whose sign-in this is, if it was used in the last 30 days; using it starts the
    /// 30 days again (`created` holds the last use).
    pub fn resume_session(&self, token_hash: &str, now: i64) -> Result<Option<UserId>> {
        Ok(self
            .c()
            .query_row(
                "UPDATE sessions SET created = ?2 WHERE token_hash = ?1 AND created > ?3
                 RETURNING user_id",
                params![token_hash, now, now - SESSION_LIFE_MS],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Forgets sign-ins that ran out.
    pub fn purge_sessions(&self, now: i64) -> Result<()> {
        self.c().execute(
            "DELETE FROM sessions WHERE created <= ?1",
            [now - SESSION_LIFE_MS],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.c()
            .execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash])?;
        Ok(())
    }

    // ── Spaces ──

    /// Creates a space with `general` and `Lounge`, owned by `owner`.
    pub fn create_space(&self, owner: UserId, name: &str, now: i64) -> Result<SpaceId> {
        let mut c = self.c();
        let tx = c.transaction()?;
        let id = insert_space(&tx, owner, name, now)?;
        tx.execute(
            "INSERT INTO channels (space_id, name, kind) VALUES (?1, 'general', 'text'), (?1, 'Lounge', 'voice')",
            [id],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn space(&self, id: SpaceId) -> Result<Option<SpaceRow>> {
        Ok(self
            .c()
            .query_row(
                "SELECT id, name, owner_id, invite FROM spaces WHERE id = ?1",
                [id],
                space_row,
            )
            .optional()?)
    }

    pub fn space_by_invite(&self, code: &str) -> Result<Option<SpaceRow>> {
        Ok(self
            .c()
            .query_row(
                "SELECT id, name, owner_id, invite FROM spaces WHERE invite = ?1",
                [code],
                space_row,
            )
            .optional()?)
    }

    /// The space with its member list, as clients see it.
    pub fn space_full(&self, id: SpaceId) -> Result<Option<Space>> {
        let Some(row) = self.space(id)? else {
            return Ok(None);
        };
        Ok(Some(Space {
            id: row.id,
            name: row.name,
            owner_id: row.owner_id,
            invite: row.invite,
            members: self.members(id)?,
        }))
    }

    /// Spaces the user belongs to, oldest membership first.
    pub fn spaces_of(&self, user: UserId) -> Result<Vec<Space>> {
        let ids: Vec<SpaceId> = {
            let c = self.c();
            let mut st = c.prepare(
                "SELECT space_id FROM members WHERE user_id = ?1 ORDER BY joined, space_id",
            )?;
            st.query_map([user], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(s) = self.space_full(id)? {
                out.push(s);
            }
        }
        Ok(out)
    }

    pub fn members(&self, space: SpaceId) -> Result<Vec<UserId>> {
        let c = self.c();
        let mut st =
            c.prepare("SELECT user_id FROM members WHERE space_id = ?1 ORDER BY joined")?;
        let rows = st
            .query_map([space], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn is_member(&self, space: SpaceId, user: UserId) -> Result<bool> {
        Ok(self
            .c()
            .prepare("SELECT 1 FROM members WHERE space_id = ?1 AND user_id = ?2")?
            .exists(params![space, user])?)
    }

    /// Returns `false` if the user was already a member.
    pub fn add_member(&self, space: SpaceId, user: UserId, now: i64) -> Result<bool> {
        Ok(self.c().execute(
            "INSERT OR IGNORE INTO members (space_id, user_id, joined) VALUES (?1, ?2, ?3)",
            params![space, user, now],
        )? > 0)
    }

    pub fn remove_member(&self, space: SpaceId, user: UserId) -> Result<bool> {
        Ok(self.c().execute(
            "DELETE FROM members WHERE space_id = ?1 AND user_id = ?2",
            params![space, user],
        )? > 0)
    }

    pub fn delete_space(&self, id: SpaceId) -> Result<bool> {
        Ok(self.c().execute("DELETE FROM spaces WHERE id = ?1", [id])? > 0)
    }

    pub fn reset_invite(&self, id: SpaceId) -> Result<()> {
        let c = self.c();
        loop {
            match c.execute(
                "UPDATE spaces SET invite = ?1 WHERE id = ?2",
                params![new_invite(), id],
            ) {
                Ok(_) => return Ok(()),
                Err(e) if is_unique_violation(&e) => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    pub fn owned_count(&self, user: UserId) -> Result<i64> {
        Ok(self.c().query_row(
            "SELECT COUNT(*) FROM spaces WHERE owner_id = ?1",
            [user],
            |r| r.get(0),
        )?)
    }

    pub fn joined_count(&self, user: UserId) -> Result<i64> {
        Ok(self.c().query_row(
            "SELECT COUNT(*) FROM members WHERE user_id = ?1",
            [user],
            |r| r.get(0),
        )?)
    }

    pub fn shares_space(&self, a: UserId, b: UserId) -> Result<bool> {
        Ok(self
            .c()
            .prepare(
                "SELECT 1 FROM members m1 JOIN members m2 ON m1.space_id = m2.space_id
                 WHERE m1.user_id = ?1 AND m2.user_id = ?2",
            )?
            .exists(params![a, b])?)
    }

    // ── Channels ──

    pub fn channels_of_space(&self, space: SpaceId) -> Result<Vec<Channel>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, space_id, name, kind FROM channels WHERE space_id = ?1 ORDER BY id",
        )?;
        let rows = st
            .query_map([space], channel_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Channels of every space the user belongs to.
    pub fn channels_of_user(&self, user: UserId) -> Result<Vec<Channel>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, space_id, name, kind FROM channels
             WHERE space_id IN (SELECT space_id FROM members WHERE user_id = ?1) ORDER BY id",
        )?;
        let rows = st
            .query_map([user], channel_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn channel(&self, id: ChannelId) -> Result<Option<Channel>> {
        Ok(self
            .c()
            .query_row(
                "SELECT id, space_id, name, kind FROM channels WHERE id = ?1",
                [id],
                channel_row,
            )
            .optional()?)
    }

    pub fn channel_count(&self, space: SpaceId) -> Result<i64> {
        Ok(self.c().query_row(
            "SELECT COUNT(*) FROM channels WHERE space_id = ?1",
            [space],
            |r| r.get(0),
        )?)
    }

    pub fn create_channel(&self, space: SpaceId, name: &str, kind: ChannelKind) -> Result<Channel> {
        let c = self.c();
        c.execute(
            "INSERT INTO channels (space_id, name, kind) VALUES (?1, ?2, ?3)",
            params![space, name, kind_str(kind)],
        )?;
        Ok(Channel {
            id: c.last_insert_rowid(),
            space_id: space,
            name: name.to_string(),
            kind,
        })
    }

    pub fn delete_channel(&self, id: ChannelId) -> Result<bool> {
        Ok(self
            .c()
            .execute("DELETE FROM channels WHERE id = ?1", [id])?
            > 0)
    }

    // ── Messages ──

    pub fn insert_message(
        &self,
        channel: ChannelId,
        author: UserId,
        content: &str,
        ts: i64,
    ) -> Result<Message> {
        let c = self.c();
        c.execute(
            "INSERT INTO messages (channel_id, author_id, content, ts) VALUES (?1, ?2, ?3, ?4)",
            params![channel, author, content, ts],
        )?;
        Ok(Message {
            id: c.last_insert_rowid(),
            channel_id: channel,
            author_id: author,
            content: content.into(),
            ts,
        })
    }

    /// Returns up to `limit` messages older than `before`, oldest first, and whether more exist.
    pub fn history(
        &self,
        channel: ChannelId,
        before: Option<i64>,
        limit: usize,
    ) -> Result<(Vec<Message>, bool)> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, channel_id, author_id, content, ts FROM messages
             WHERE channel_id = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3",
        )?;
        let mut rows = st
            .query_map(
                params![channel, before.unwrap_or(i64::MAX), limit as i64 + 1],
                |r| {
                    Ok(Message {
                        id: r.get(0)?,
                        channel_id: r.get(1)?,
                        author_id: r.get(2)?,
                        content: r.get(3)?,
                        ts: r.get(4)?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        rows.reverse();
        Ok((rows, more))
    }

    pub fn insert_dm(
        &self,
        from: UserId,
        to: UserId,
        content: &str,
        ts: i64,
    ) -> Result<DirectMessage> {
        let c = self.c();
        c.execute(
            "INSERT INTO dms (from_id, to_id, content, ts) VALUES (?1, ?2, ?3, ?4)",
            params![from, to, content, ts],
        )?;
        Ok(DirectMessage {
            id: c.last_insert_rowid(),
            from,
            to,
            content: content.into(),
            ts,
        })
    }

    pub fn dm_history(
        &self,
        a: UserId,
        b: UserId,
        before: Option<i64>,
        limit: usize,
    ) -> Result<(Vec<DirectMessage>, bool)> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, from_id, to_id, content, ts FROM dms
             WHERE ((from_id = ?1 AND to_id = ?2) OR (from_id = ?2 AND to_id = ?1)) AND id < ?3
             ORDER BY id DESC LIMIT ?4",
        )?;
        let mut rows = st
            .query_map(
                params![a, b, before.unwrap_or(i64::MAX), limit as i64 + 1],
                |r| {
                    Ok(DirectMessage {
                        id: r.get(0)?,
                        from: r.get(1)?,
                        to: r.get(2)?,
                        content: r.get(3)?,
                        ts: r.get(4)?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        rows.reverse();
        Ok((rows, more))
    }

    pub fn has_dms(&self, a: UserId, b: UserId) -> Result<bool> {
        Ok(self
            .c()
            .prepare(
                "SELECT 1 FROM dms WHERE (from_id = ?1 AND to_id = ?2) OR (from_id = ?2 AND to_id = ?1)",
            )?
            .exists(params![a, b])?)
    }

    /// Users this user has exchanged DMs with, most recent conversation first.
    pub fn dm_peers(&self, user: UserId) -> Result<Vec<UserId>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT peer FROM (
                 SELECT CASE WHEN from_id = ?1 THEN to_id ELSE from_id END AS peer, MAX(id) AS last
                 FROM dms WHERE from_id = ?1 OR to_id = ?1 GROUP BY peer
             ) ORDER BY last DESC",
        )?;
        let rows = st
            .query_map([user], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("hearth-db-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.db");
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn password_reset_ends_sessions() {
        let db = Db::open(&temp_path("reset"), "Hearth").unwrap();
        let a = db.create_user("alice", "old", 0).unwrap().unwrap();
        db.create_session("tok", a.id, 0).unwrap();
        assert!(db.set_password("alice", "new").unwrap());
        assert_eq!(db.user_by_name("alice").unwrap().unwrap().hash, "new");
        assert_eq!(db.resume_session("tok", 1).unwrap(), None);
        assert!(!db.set_password("nobody", "x").unwrap());
    }

    #[test]
    fn unused_sessions_expire() {
        let db = Db::open(&temp_path("expire"), "Hearth").unwrap();
        let a = db.create_user("alice", "h", 0).unwrap().unwrap();
        db.create_session("tok", a.id, 0).unwrap();
        let day = 24 * 3600 * 1000;
        // Each use starts the 30 days again.
        assert_eq!(db.resume_session("tok", 29 * day).unwrap(), Some(a.id));
        assert_eq!(db.resume_session("tok", 58 * day).unwrap(), Some(a.id));
        db.purge_sessions(87 * day).unwrap();
        assert_eq!(db.resume_session("tok", 88 * day).unwrap(), None);
    }

    #[test]
    fn backups_restore_and_rotate() {
        let path = temp_path("backup");
        let db = Db::open(&path, "Hearth").unwrap();
        db.create_user("alice", "h", 0).unwrap().unwrap();
        let dir = path.with_file_name("backups");
        let _ = std::fs::remove_dir_all(&dir);
        let day = 24 * 3600 * 1000;
        for d in 0..20 {
            backup(&path, &dir, d * day).unwrap();
        }
        backup(&path, &dir, 19 * day).unwrap(); // the same day again changes nothing
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names.len(), BACKUPS_KEPT);
        assert_eq!(names.last().unwrap(), "hearth-1970-01-20.db");
        let copy = Db::open(&dir.join("hearth-1970-01-20.db"), "Hearth").unwrap();
        assert!(copy.user_by_name("alice").unwrap().is_some());
    }

    #[test]
    fn spaces_and_history() {
        let db = Db::open(&temp_path("basics"), "Hearth").unwrap();
        let a = db.create_user("alice", "h", 0).unwrap().unwrap();
        let b = db.create_user("bob", "h", 0).unwrap().unwrap();
        let c = db.create_user("carol", "h", 0).unwrap().unwrap();
        assert!(db.create_user("ALICE", "h", 0).unwrap().is_none());

        let s = db.create_space(a.id, "Friends", 1).unwrap();
        let full = db.space_full(s).unwrap().unwrap();
        assert_eq!(full.members, vec![a.id]);
        assert_eq!(db.space_by_invite(&full.invite).unwrap().unwrap().id, s);
        assert!(db.add_member(s, b.id, 2).unwrap());
        assert!(!db.add_member(s, b.id, 3).unwrap());
        assert!(db.shares_space(a.id, b.id).unwrap());
        assert!(!db.shares_space(a.id, c.id).unwrap());

        // Carol sees only herself until she shares a space or a conversation.
        assert_eq!(db.visible_users(c.id).unwrap().len(), 1);
        assert_eq!(db.audience(a.id).unwrap(), vec![b.id]);

        let channels = db.channels_of_user(b.id).unwrap();
        assert_eq!(channels.len(), 2);
        assert!(db.channels_of_user(c.id).unwrap().is_empty());
        let ch = channels[0].id;
        for i in 0..5 {
            db.insert_message(ch, a.id, &format!("m{i}"), i).unwrap();
        }
        let (page, more) = db.history(ch, None, 3).unwrap();
        assert_eq!(
            page.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            ["m2", "m3", "m4"]
        );
        assert!(more);
        let (older, more) = db.history(ch, Some(page[0].id), 3).unwrap();
        assert_eq!(older.len(), 2);
        assert!(!more);

        db.insert_dm(a.id, c.id, "hi", 1).unwrap();
        assert!(db.has_dms(c.id, a.id).unwrap());
        assert_eq!(db.dm_peers(c.id).unwrap(), vec![a.id]);
        assert_eq!(db.visible_users(c.id).unwrap().len(), 2);

        let old = full.invite;
        db.reset_invite(s).unwrap();
        assert!(db.space_by_invite(&old).unwrap().is_none());

        assert!(db.remove_member(s, b.id).unwrap());
        assert!(db.channels_of_user(b.id).unwrap().is_empty());
        assert!(db.delete_space(s).unwrap());
        assert!(
            db.channel(ch).unwrap().is_none(),
            "channels go with the space"
        );
    }

    #[test]
    fn migrates_single_community_database() {
        let path = temp_path("migrate");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE,
                     hash TEXT NOT NULL, admin INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL);
                 CREATE TABLE channels (id INTEGER PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL);
                 INSERT INTO users (name, hash, admin, created) VALUES ('kacper', 'h', 1, 0), ('ania', 'h', 0, 0);
                 INSERT INTO channels (name, kind) VALUES ('general', 'text'), ('Lounge', 'voice');",
            )
            .unwrap();
        }
        let db = Db::open(&path, "Friends").unwrap();
        let spaces = db.spaces_of(2).unwrap();
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0].name, "Friends");
        assert_eq!(spaces[0].owner_id, 1);
        assert_eq!(spaces[0].members.len(), 2);
        assert_eq!(db.channels_of_space(spaces[0].id).unwrap().len(), 2);
        drop(db);
        // Opening again changes nothing.
        let db = Db::open(&path, "Friends").unwrap();
        assert_eq!(db.spaces_of(1).unwrap().len(), 1);
    }
}
