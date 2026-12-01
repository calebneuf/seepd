//! SQLite helpers: open a database with sane settings and apply ordered
//! migrations.
//!
//! Migrations are plain SQL strings. Migration `n` (0-based) moves the schema
//! from version `n` to `n + 1`; the current version is kept in SQLite's
//! `user_version` pragma. Migrations are append-only: never edit one that has
//! shipped, add a new one instead.

use std::path::Path;
use std::time::Duration;

pub use rusqlite;
pub use rusqlite::Connection;

/// Errors from opening or migrating a database.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// An SQLite call failed.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    /// The database was written by a newer seepd than this one.
    #[error("database schema version {found} is newer than this build supports ({supported})")]
    TooNew {
        /// Version stored in the database.
        found: usize,
        /// Highest version this build knows.
        supported: usize,
    },
}

/// Opens (or creates) the database at `path` and brings it up to date.
pub fn open(path: &Path, migrations: &[&str]) -> Result<Connection, DbError> {
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // journal_mode returns a row, so it must be queried rather than executed.
    let _mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    migrate(&mut conn, migrations)?;
    Ok(conn)
}

/// Applies any migrations newer than the database's current version.
///
/// Each migration runs in its own transaction together with the version bump,
/// so a crash never leaves a half-applied step.
pub fn migrate(conn: &mut Connection, migrations: &[&str]) -> Result<(), DbError> {
    let current = schema_version(conn)?;
    if current > migrations.len() {
        return Err(DbError::TooNew {
            found: current,
            supported: migrations.len(),
        });
    }
    for (version, sql) in (1_i64..).zip(migrations).skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

/// Returns the schema version stored in the database.
pub fn schema_version(conn: &Connection) -> Result<usize, DbError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(usize::try_from(version).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = "CREATE TABLE a (id INTEGER PRIMARY KEY);";
    const V2: &str = "CREATE TABLE b (id INTEGER PRIMARY KEY);";

    #[test]
    fn applies_migrations_in_order_and_is_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &[V1]).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 1);

        migrate(&mut conn, &[V1, V2]).unwrap();
        migrate(&mut conn, &[V1, V2]).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 2);
        conn.execute("INSERT INTO b (id) VALUES (1)", []).unwrap();
    }

    #[test]
    fn failed_migration_rolls_back() {
        let mut conn = Connection::open_in_memory().unwrap();
        let broken = "CREATE TABLE c (id INTEGER); THIS IS NOT SQL;";
        assert!(migrate(&mut conn, &[V1, broken]).is_err());
        assert_eq!(schema_version(&conn).unwrap(), 1);
        let c_exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'c'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(c_exists, 0);
    }

    #[test]
    fn refuses_newer_schema() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &[V1, V2]).unwrap();
        assert!(matches!(
            migrate(&mut conn, &[V1]),
            Err(DbError::TooNew {
                found: 2,
                supported: 1
            })
        ));
    }

    #[test]
    fn open_creates_file_with_wal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let conn = open(&path, &[V1]).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        assert!(path.exists());
    }
}
