//! The edge role: seeps content from the hub over a slow link and serves it
//! on the local network.
//!
//! Milestone M0 only prepares storage and waits for shutdown; the seeper,
//! library, and web UI arrive in later milestones.

use std::future::Future;
use std::path::PathBuf;

use seepd_core::Config;

/// Database migrations, oldest first. Append only.
const MIGRATIONS: &[&str] = &[include_str!("../migrations/0001_init.sql")];

/// File name of the edge database inside the data directory.
pub const DB_FILE: &str = "edge.db";

/// Errors that stop the edge.
#[derive(Debug, thiserror::Error)]
pub enum EdgeError {
    /// The data directory could not be created.
    #[error("cannot create data directory {path}")]
    DataDir {
        /// Directory that failed.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The database could not be opened or migrated.
    #[error("edge database")]
    Db(#[from] seepd_db::DbError),
}

/// Runs the edge until `shutdown` completes.
pub async fn run(config: &Config, shutdown: impl Future<Output = ()>) -> Result<(), EdgeError> {
    let data_dir = &config.general.data_dir;
    std::fs::create_dir_all(data_dir).map_err(|source| EdgeError::DataDir {
        path: data_dir.clone(),
        source,
    })?;

    let db_path = data_dir.join(DB_FILE);
    let _db = seepd_db::open(&db_path, MIGRATIONS)?;
    tracing::info!(
        db = %db_path.display(),
        max_rate = %config.edge.max_rate,
        quota = %config.edge.quota,
        "edge ready"
    );

    shutdown.await;
    tracing::info!("edge stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creates_schema_with_constraints() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.general.data_dir = dir.path().to_path_buf();

        run(&config, async {}).await.unwrap();

        let conn = seepd_db::open(&dir.path().join(DB_FILE), MIGRATIONS).unwrap();
        conn.execute(
            "INSERT INTO items (id, hub_item_id, title, kind) VALUES (1, 42, 't', 'video')",
            [],
        )
        .unwrap();
        let over = conn.execute(
            "INSERT INTO item_blobs (item_id, position, role, hash, size, have_bytes) \
             VALUES (1, 0, 'media', 'h', 10, 11)",
            [],
        );
        assert!(over.is_err(), "have_bytes may not exceed size");
    }
}
