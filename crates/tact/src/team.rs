//! Multi-agent team coordination.
//!
//! Teammates are named agents with a role and status.  They communicate
//! via an inbox that supports point-to-point messages, broadcasts, and
//! structured protocol requests (plan approval, shutdown).
//!
//! - [`TeammateManager`] is the async facade over [`TeamStore`].
//! - [`SharedTeammateManager`] wraps it with `Arc<…>` for concurrent access.
//! - [`InboxMessage`] includes sender, recipient, body, kind, and timestamp.
//! - [`TeammateRecord`] is the roster entry, persisted in `tact.db`.

use std::{path::Path, sync::Arc};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::store::team_store::{SqliteTeamStore, TeamStore};

/// The persisted lifecycle state of a teammate.
///
/// Spawning is the only transition implemented today, so `Idle` is the only
/// state. Making it an enum keeps the `teammates.status` column from accepting
/// arbitrary strings and leaves a home for future states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeammateStatus {
    Idle,
}

impl TeammateStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
        }
    }
}

impl std::str::FromStr for TeammateStatus {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "idle" => Ok(Self::Idle),
            other => anyhow::bail!("unknown teammate status {other:?}"),
        }
    }
}

/// The closed set of inbox message kinds written by the team tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxMessageKind {
    Message,
    PlanApproval,
    ShutdownRequest,
    ShutdownResponse,
}

impl InboxMessageKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::PlanApproval => "plan_approval",
            Self::ShutdownRequest => "shutdown_request",
            Self::ShutdownResponse => "shutdown_response",
        }
    }
}

impl std::str::FromStr for InboxMessageKind {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "message" => Ok(Self::Message),
            "plan_approval" => Ok(Self::PlanApproval),
            "shutdown_request" => Ok(Self::ShutdownRequest),
            "shutdown_response" => Ok(Self::ShutdownResponse),
            other => anyhow::bail!("unknown inbox message kind {other:?}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeammateRecord {
    pub name: String,
    pub role: String,
    pub status: TeammateStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxMessage {
    pub from: String,
    pub to: String,
    pub body: String,
    pub kind: InboxMessageKind,
    pub created_at: DateTime<Utc>,
}

pub struct TeammateManager {
    store: Box<dyn TeamStore>,
}

impl std::fmt::Debug for TeammateManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TeammateManager").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct SharedTeammateManager {
    inner: Arc<TeammateManager>,
}

impl TeammateManager {
    /// Creates a manager backed by the given SQLite database file.
    pub async fn new(db_path: &Path) -> Result<Self> {
        Ok(Self {
            store: Box::new(SqliteTeamStore::new(db_path).await?),
        })
    }

    pub async fn spawn_teammate(&self, name: String, role: String) -> Result<String> {
        self.store
            .create_teammate(name.clone(), role.clone())
            .await?;
        let record = TeammateRecord {
            name,
            role,
            status: TeammateStatus::Idle,
        };
        serde_json::to_string_pretty(&record).context("failed to serialize teammate")
    }

    pub async fn list_teammates(&self) -> Result<String> {
        let mut teammates = self.store.list_teammates().await?;
        if teammates.is_empty() {
            return Ok("No teammates.".to_string());
        }
        teammates.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(teammates
            .into_iter()
            .map(|teammate| {
                format!(
                    "{} [{}] {}",
                    teammate.name,
                    teammate.role,
                    teammate.status.as_str()
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    pub async fn send_message(&self, from: String, to: String, body: String) -> Result<String> {
        self.deliver(from, &to, InboxMessageKind::Message, body)
            .await?;
        Ok(format!("sent message to {to}"))
    }

    pub async fn broadcast(&self, from: String, body: String) -> Result<String> {
        let teammates = self.store.list_teammates().await?;
        for teammate in &teammates {
            self.deliver(
                from.clone(),
                &teammate.name,
                InboxMessageKind::Message,
                body.clone(),
            )
            .await?;
        }
        Ok(format!("broadcast to {} teammates", teammates.len()))
    }

    pub async fn read_inbox(&self, owner: &str) -> Result<String> {
        let messages = self.store.read_inbox(owner).await?;
        if messages.is_empty() {
            return Ok("Inbox is empty.".to_string());
        }
        serde_json::to_string_pretty(&messages).context("failed to serialize inbox")
    }

    pub async fn protocol_request(
        &self,
        from: String,
        to: String,
        kind: InboxMessageKind,
        body: String,
    ) -> Result<String> {
        self.deliver(from, &to, kind, body).await?;
        Ok(format!("sent protocol request to {to}"))
    }

    /// Builds an inbox message and appends it to the recipient's inbox.
    async fn deliver(
        &self,
        from: String,
        to: &str,
        kind: InboxMessageKind,
        body: String,
    ) -> Result<()> {
        let message = InboxMessage {
            from,
            to: to.to_string(),
            body,
            kind,
            created_at: Utc::now(),
        };
        self.store.append_message(to, &message).await
    }
}

impl SharedTeammateManager {
    pub fn new(manager: TeammateManager) -> Self {
        Self {
            inner: Arc::new(manager),
        }
    }

    pub async fn spawn_teammate(&self, name: String, role: String) -> Result<String> {
        self.inner.spawn_teammate(name, role).await
    }

    pub async fn list_teammates(&self) -> Result<String> {
        self.inner.list_teammates().await
    }

    pub async fn send_message(&self, from: String, to: String, body: String) -> Result<String> {
        self.inner.send_message(from, to, body).await
    }

    pub async fn broadcast(&self, from: String, body: String) -> Result<String> {
        self.inner.broadcast(from, body).await
    }

    pub async fn read_inbox(&self, owner: &str) -> Result<String> {
        self.inner.read_inbox(owner).await
    }

    pub async fn protocol_request(
        &self,
        from: String,
        to: String,
        kind: InboxMessageKind,
        body: String,
    ) -> Result<String> {
        self.inner.protocol_request(from, to, kind, body).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_enums_keep_their_wire_strings() {
        assert_eq!(
            serde_json::to_string(&TeammateStatus::Idle).unwrap(),
            "\"idle\""
        );
        for (kind, wire) in [
            (InboxMessageKind::Message, "message"),
            (InboxMessageKind::PlanApproval, "plan_approval"),
            (InboxMessageKind::ShutdownRequest, "shutdown_request"),
            (InboxMessageKind::ShutdownResponse, "shutdown_response"),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{wire}\""));
            assert_eq!(wire.parse::<InboxMessageKind>().unwrap(), kind);
        }
    }
}
