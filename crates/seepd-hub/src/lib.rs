//! The hub role: runs source modules, transforms content into small
//! artifacts, and publishes them for edges to seep.
//!
//! Milestone M0 only prepares storage and waits for shutdown; the task queue,
//! module host, and link listener arrive in later milestones.

use std::future::Future;
use std::path::PathBuf;

use seepd_core::Config;

/// Database migrations, oldest first. Append only.
const MIGRATIONS: &[&str] = &[include_str!("../migrations/0001_init.sql")];

/// File name of the hub database inside the data directory.
pub const DB_FILE: &str = "hub.db";

/// Errors that stop the hub.
#[derive(Debug, thiserror::Error)]
pub enum HubError {
    /// The data directory could not be created.
    #[error("cannot create data directory {path}")]
    DataDir {
        /// Directory that failed.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The database could not be opened or migrated.
    #[error("hub database")]
    Db(#[from] seepd_db::DbError),
}

/// Runs the hub until `shutdown` completes.
pub async fn run(config: &Config, shutdown: impl Future<Output = ()>) -> Result<(), HubError> {
    let data_dir = &config.general.data_dir;
    std::fs::create_dir_all(data_dir).map_err(|source| HubError::DataDir {
        path: data_dir.clone(),
        source,
    })?;

    let db_path = data_dir.join(DB_FILE);
    let _db = seepd_db::open(&db_path, MIGRATIONS)?;
    tracing::info!(db = %db_path.display(), "hub ready");

    shutdown.await;
    tracing::info!("hub stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creates_data_dir_and_schema() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.general.data_dir = dir.path().join("nested").join("data");

        run(&config, async {}).await.unwrap();

        let conn = seepd_db::open(&config.general.data_dir.join(DB_FILE), MIGRATIONS).unwrap();
        assert_eq!(seepd_db::schema_version(&conn).unwrap(), MIGRATIONS.len());
        conn.execute(
            "INSERT INTO tasks (module, priority) VALUES ('folder', 5)",
            [],
        )
        .unwrap();
        let bad = conn.execute(
            "INSERT INTO tasks (module, priority) VALUES ('folder', 12)",
            [],
        );
        assert!(bad.is_err(), "priority CHECK constraint must hold");
    }
}
