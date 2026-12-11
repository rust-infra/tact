use std::path::Path;

use anyhow::{Context, Result};
use async_trait::async_trait;
use sqlx::Row;

use crate::store::sqlite::{PoolRef, from_millis, open_pool};
use crate::team::{InboxMessage, TeammateRecord};

use super::TeamStore;

/// SQLite-backed [`TeamStore`] implementation.
///
/// Shares `tact.db` with the session / task / background stores.
/// Schema:
///
/// - `teammates(name, role, status)` — `name` is the PRIMARY KEY; spawning
///   a duplicate name fails with a UNIQUE constraint.
/// - `inbox_messages(id, owner, from_name, to_name, body, kind,
///   created_at)` — one row per inbox entry, autoincrement `id` preserves
///   insertion order (the legacy JSONL append semantics).
pub struct SqliteTeamStore {
    pool: PoolRef,
}

impl SqliteTeamStore {
    pub async fn new(path: &Path) -> Result<Self> {
        let pool = open_pool(path).await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS teammates (
                name   TEXT PRIMARY KEY NOT NULL,
                role   TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'idle'
            );
            "#,
        )
        .execute(&*pool)
        .await
        .context("failed to create teammates table")?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS inbox_messages (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                owner      TEXT NOT NULL,
                from_name  TEXT NOT NULL,
                to_name    TEXT NOT NULL,
                body       TEXT NOT NULL,
                kind       TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            "#,
        )
        .execute(&*pool)
        .await
        .context("failed to create inbox_messages table")?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_inbox_messages_owner ON inbox_messages(owner);",
        )
        .execute(&*pool)
        .await
        .context("failed to create inbox_messages owner index")?;

        Ok(Self { pool })
    }
}

fn row_to_message(row: &sqlx::sqlite::SqliteRow) -> Result<InboxMessage> {
    let kind: String = row.try_get("kind")?;
    Ok(InboxMessage {
        from: row.try_get("from_name")?,
        to: row.try_get("to_name")?,
        body: row.try_get("body")?,
        kind: kind
            .parse()
            .with_context(|| format!("invalid inbox message kind {kind:?}"))?,
        created_at: from_millis(row.try_get("created_at")?),
    })
}

#[async_trait]
impl TeamStore for SqliteTeamStore {
    async fn create_teammate(&self, name: String, role: String) -> Result<()> {
        // INSERT OR IGNORE + rows_affected: a duplicate name (including a
        // concurrent one) reports zero rows instead of surfacing the raw
        // UNIQUE-constraint error.
        let affected = sqlx::query("INSERT OR IGNORE INTO teammates (name, role) VALUES (?, ?)")
            .bind(&name)
            .bind(&role)
            .execute(&*self.pool)
            .await?
            .rows_affected();
        if affected == 0 {
            anyhow::bail!("teammate {name} already exists");
        }
        Ok(())
    }

    async fn list_teammates(&self) -> Result<Vec<TeammateRecord>> {
        let rows = sqlx::query("SELECT name, role, status FROM teammates")
            .fetch_all(&*self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                Ok(TeammateRecord {
                    name: row.try_get("name")?,
                    role: row.try_get("role")?,
                    status: row
                        .try_get::<String, _>("status")?
                        .parse()
                        .context("invalid teammate status")?,
                })
            })
            .collect()
    }

    async fn append_message(&self, owner: &str, message: &InboxMessage) -> Result<()> {
        sqlx::query(
            "INSERT INTO inbox_messages (owner, from_name, to_name, body, kind, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(owner)
        .bind(&message.from)
        .bind(&message.to)
        .bind(&message.body)
        .bind(message.kind.as_str())
        .bind(message.created_at.timestamp_millis())
        .execute(&*self.pool)
        .await
        .context("failed to append inbox message")?;
        Ok(())
    }

    async fn read_inbox(&self, owner: &str) -> Result<Vec<InboxMessage>> {
        let rows = sqlx::query(
            "SELECT from_name, to_name, body, kind, created_at
             FROM inbox_messages WHERE owner = ? ORDER BY id",
        )
        .bind(owner)
        .fetch_all(&*self.pool)
        .await?;
        rows.iter().map(row_to_message).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::{InboxMessageKind, TeammateStatus};
    use chrono::Utc;

    fn temp_db(name: &str) -> std::path::PathBuf {
        crate::store::test_support::temp_db("tact-teamstore-test", name)
    }

    fn message(body: &str) -> InboxMessage {
        InboxMessage {
            from: "lead".to_string(),
            to: "alice".to_string(),
            body: body.to_string(),
            kind: InboxMessageKind::Message,
            created_at: Utc::now(),
        }
    }

    #[tokio::test]
    async fn create_teammate_round_trips() {
        let db = temp_db("round_trip");
        let store = SqliteTeamStore::new(&db).await.unwrap();
        store
            .create_teammate("alice".into(), "reviewer".into())
            .await
            .unwrap();
        let teammates = store.list_teammates().await.unwrap();
        assert_eq!(teammates.len(), 1);
        assert_eq!(teammates[0].name, "alice");
        assert_eq!(teammates[0].role, "reviewer");
        assert_eq!(teammates[0].status, TeammateStatus::Idle);
    }

    #[tokio::test]
    async fn duplicate_teammate_name_is_rejected() {
        let db = temp_db("duplicate");
        let store = SqliteTeamStore::new(&db).await.unwrap();
        store
            .create_teammate("alice".into(), "reviewer".into())
            .await
            .unwrap();
        let err = store
            .create_teammate("alice".into(), "other".into())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
    }

    #[tokio::test]
    async fn inbox_appends_in_insertion_order() {
        let db = temp_db("inbox_order");
        let store = SqliteTeamStore::new(&db).await.unwrap();
        store
            .append_message("alice", &message("first"))
            .await
            .unwrap();
        store
            .append_message("alice", &message("second"))
            .await
            .unwrap();
        store
            .append_message("bob", &message("bob-only"))
            .await
            .unwrap();

        let inbox = store.read_inbox("alice").await.unwrap();
        assert_eq!(inbox.len(), 2);
        assert_eq!(inbox[0].body, "first");
        assert_eq!(inbox[1].body, "second");
        assert_eq!(inbox[0].from, "lead");
        assert_eq!(inbox[0].kind, InboxMessageKind::Message);
        assert_eq!(inbox[0].to, "alice");

        // Unknown owner reads empty.
        assert!(store.read_inbox("nobody").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn store_is_persistent_across_reopen() {
        let db = temp_db("persistent");
        {
            let store = SqliteTeamStore::new(&db).await.unwrap();
            store
                .create_teammate("alice".into(), "reviewer".into())
                .await
                .unwrap();
            store
                .append_message("alice", &message("hello"))
                .await
                .unwrap();
        }
        let store = SqliteTeamStore::new(&db).await.unwrap();
        let teammates = store.list_teammates().await.unwrap();
        assert_eq!(teammates.len(), 1);
        let inbox = store.read_inbox("alice").await.unwrap();
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].body, "hello");
    }
}
