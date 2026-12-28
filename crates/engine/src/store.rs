use crate::models::DownloadTask;
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct DownloadStore {
    conn: Arc<Mutex<Connection>>,
}

impl DownloadStore {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA busy_timeout = 5000;
            CREATE TABLE IF NOT EXISTS downloads (
                id TEXT PRIMARY KEY,
                payload TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS host_profiles (
                host TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                limit_conns INTEGER NOT NULL,
                updated_at TEXT NOT NULL
            );
            ",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS downloads (
                id TEXT PRIMARY KEY,
                payload TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS host_profiles (
                host TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                limit_conns INTEGER NOT NULL,
                updated_at TEXT NOT NULL
            );
            ",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn upsert(&self, task: &DownloadTask) -> rusqlite::Result<()> {
        let payload = serde_json::to_string(task).unwrap_or_default();
        let conn = self.conn.lock().expect("sqlite lock poisoned");
        conn.execute(
            "INSERT INTO downloads (id, payload, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET payload = excluded.payload, updated_at = excluded.updated_at",
            params![task.id, payload, task.updated_at.to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn delete(&self, id: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("sqlite lock poisoned");
        conn.execute("DELETE FROM downloads WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// What we learned about a host's connection behaviour, if anything. `kind`
    /// is `shared` (one bandwidth bucket for the address) or `per_conn` (each
    /// connection metered on its own); `limit` is where the pool settled.
    pub fn save_host_profile(
        &self,
        host: &str,
        kind: &str,
        limit: u32,
        updated_at: &str,
    ) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("sqlite lock poisoned");
        conn.execute(
            "INSERT INTO host_profiles (host, kind, limit_conns, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(host) DO UPDATE SET
                kind = excluded.kind,
                limit_conns = excluded.limit_conns,
                updated_at = excluded.updated_at",
            params![host, kind, limit, updated_at],
        )?;
        Ok(())
    }

    /// Every learned host profile, with the age in seconds of the observation.
    pub fn load_host_profiles(&self) -> rusqlite::Result<HashMap<String, HostProfileRow>> {
        let conn = self.conn.lock().expect("sqlite lock poisoned");
        let mut stmt =
            conn.prepare("SELECT host, kind, limit_conns, updated_at FROM host_profiles")?;
        let rows = stmt.query_map([], |row| {
            Ok(HostProfileRow {
                host: row.get(0)?,
                kind: row.get(1)?,
                limit: row.get(2)?,
                updated_at: row.get(3)?,
            })
        })?;
        let mut out = HashMap::new();
        for row in rows.flatten() {
            out.insert(row.host.clone(), row);
        }
        Ok(out)
    }

    pub fn load_all(&self) -> rusqlite::Result<Vec<DownloadTask>> {
        let conn = self.conn.lock().expect("sqlite lock poisoned");
        let mut stmt =
            conn.prepare("SELECT payload FROM downloads ORDER BY updated_at DESC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut items = Vec::new();
        for row in rows {
            if let Ok(json) = row {
                if let Ok(task) = serde_json::from_str::<DownloadTask>(&json) {
                    items.push(task);
                }
            }
        }
        Ok(items)
    }
}

/// One row of `host_profiles`.
#[derive(Debug, Clone)]
pub struct HostProfileRow {
    pub host: String,
    /// `shared` or `per_conn`.
    pub kind: String,
    pub limit: u32,
    pub updated_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};

    #[test]
    fn a_host_profile_survives_a_reopen() {
        let dir = std::env::temp_dir().join(format!("kdm-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("db.sqlite");
        {
            let store = DownloadStore::open(&path).unwrap();
            store
                .save_host_profile("cdn.example.com", "shared", 4, &Utc::now().to_rfc3339())
                .unwrap();
        }
        let store = DownloadStore::open(&path).unwrap();
        let profiles = store.load_host_profiles().unwrap();
        let row = profiles.get("cdn.example.com").expect("profile lost");
        assert_eq!(row.kind, "shared");
        assert_eq!(row.limit, 4);
        assert!(!row.updated_at.is_empty());

        // A second save for the same host replaces it rather than duplicating.
        store
            .save_host_profile(
                "cdn.example.com",
                "per_conn",
                16,
                &(Utc::now() + Duration::seconds(5)).to_rfc3339(),
            )
            .unwrap();
        assert_eq!(store.load_host_profiles().unwrap().len(), 1);
        assert_eq!(
            store.load_host_profiles().unwrap()["cdn.example.com"].kind,
            "per_conn"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
