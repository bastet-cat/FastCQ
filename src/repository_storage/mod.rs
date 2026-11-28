//! Persistence adapter for repository identity and its aliases.
//!
//! The domain owns repository identity; this module owns its durable mapping
//! to checkout paths and canonical remote aliases. A remote is never used as
//! the primary key, so attaching a provider later cannot replace local data.

use anyhow::{Context, Result};
use std::future::Future;
use turso::{BatchStatement, Builder, Connection, params, transaction::TransactionBehavior};

use crate::repository_domain::{CheckoutPath, RemoteAlias, RepositoryId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRecord {
    pub path: CheckoutPath,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRecord {
    pub id: RepositoryId,
    pub worktrees: Vec<WorktreeRecord>,
    pub remotes: Vec<RemoteAlias>,
}

/// Domain-facing persistence port. Implementations preserve the caller's
/// repository ID when aliases are added; aliases are lookup metadata only.
pub trait RepositoryIdentityStore: Send + Sync {
    fn register(&self, id: &RepositoryId) -> impl Future<Output = Result<()>> + Send;
    fn register_worktree(
        &self,
        id: &RepositoryId,
        worktree: &WorktreeRecord,
    ) -> impl Future<Output = Result<()>> + Send;
    /// Atomically replaces a previously registered checkout path after the
    /// caller has established identity from a persisted marker or explicit
    /// repository selection. A remote alias is not sufficient evidence.
    fn reconnect_worktree(
        &self,
        id: &RepositoryId,
        previous_path: Option<&CheckoutPath>,
        worktree: &WorktreeRecord,
    ) -> impl Future<Output = Result<()>> + Send;
    fn associate_remote(
        &self,
        id: &RepositoryId,
        url: &str,
    ) -> impl Future<Output = Result<RemoteAlias>> + Send;
    fn load(
        &self,
        id: &RepositoryId,
    ) -> impl Future<Output = Result<Option<RepositoryRecord>>> + Send;
}

/// Turso-backed adapter for the repository identity persistence port.
pub struct TursoRepositoryStore {
    connection: Connection,
}

impl TursoRepositoryStore {
    pub async fn open(path: &str) -> Result<Self> {
        let db = Builder::new_local(path)
            .build()
            .await
            .with_context(|| format!("opening repository database at {path}"))?;
        let connection = db.connect().context("connecting to repository database")?;
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 CREATE TABLE IF NOT EXISTS repositories (
                    repository_id TEXT PRIMARY KEY NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS repository_worktrees (
                    repository_id TEXT NOT NULL REFERENCES repositories(repository_id) ON DELETE CASCADE,
                    checkout_path TEXT NOT NULL,
                    branch TEXT,
                    head TEXT,
                    dirty INTEGER NOT NULL CHECK (dirty IN (0, 1)),
                    PRIMARY KEY (repository_id, checkout_path)
                 );
                 CREATE TABLE IF NOT EXISTS repository_remotes (
                    repository_id TEXT NOT NULL REFERENCES repositories(repository_id) ON DELETE CASCADE,
                    canonical_remote TEXT NOT NULL,
                    provider TEXT NOT NULL,
                    owner TEXT,
                    repository_name TEXT NOT NULL,
                    PRIMARY KEY (repository_id, canonical_remote)
                 );",
            )
            .await
            .context("creating repository identity schema")?;
        Ok(Self { connection })
    }

    async fn require_repository(&self, id: &RepositoryId) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO repositories(repository_id) VALUES (?1) ON CONFLICT(repository_id) DO NOTHING",
                [id.as_str()],
            )
            .await
            .with_context(|| format!("registering repository {id}"))?;
        Ok(())
    }
}

impl RepositoryIdentityStore for TursoRepositoryStore {
    async fn register(&self, id: &RepositoryId) -> Result<()> {
        self.require_repository(id).await
    }

    async fn register_worktree(&self, id: &RepositoryId, worktree: &WorktreeRecord) -> Result<()> {
        self.require_repository(id).await?;
        self.connection
            .execute(
                "INSERT INTO repository_worktrees(repository_id, checkout_path, branch, head, dirty)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(repository_id, checkout_path) DO UPDATE SET
                    branch = excluded.branch, head = excluded.head, dirty = excluded.dirty",
                params![
                    id.as_str(),
                    worktree.path.as_str(),
                    worktree.branch.as_deref(),
                    worktree.head.as_deref(),
                    i64::from(worktree.dirty)
                ],
            )
            .await
            .with_context(|| format!("persisting worktree for repository {id}"))?;
        Ok(())
    }

    async fn reconnect_worktree(
        &self,
        id: &RepositoryId,
        previous_path: Option<&CheckoutPath>,
        worktree: &WorktreeRecord,
    ) -> Result<()> {
        self.require_repository(id).await?;
        let mut statements = Vec::with_capacity(2);
        if let Some(previous_path) = previous_path
            && previous_path != &worktree.path
        {
            statements.push(BatchStatement::new(
                "DELETE FROM repository_worktrees WHERE repository_id = ?1 AND checkout_path = ?2",
                (id.as_str(), previous_path.as_str()),
            )?);
        }
        statements.push(BatchStatement::new(
            "INSERT INTO repository_worktrees(repository_id, checkout_path, branch, head, dirty)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(repository_id, checkout_path) DO UPDATE SET
                branch = excluded.branch, head = excluded.head, dirty = excluded.dirty",
            params![
                id.as_str(),
                worktree.path.as_str(),
                worktree.branch.as_deref(),
                worktree.head.as_deref(),
                i64::from(worktree.dirty)
            ],
        )?);
        self.connection
            .transactional_batch(statements, TransactionBehavior::Deferred)
            .await
            .with_context(|| format!("reconnecting worktree for repository {id}"))?;
        Ok(())
    }

    async fn associate_remote(&self, id: &RepositoryId, url: &str) -> Result<RemoteAlias> {
        let alias = RemoteAlias::parse(url).context("parsing repository remote")?;
        self.require_repository(id).await?;
        self.connection
            .execute(
                "INSERT INTO repository_remotes(repository_id, canonical_remote, provider, owner, repository_name)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(repository_id, canonical_remote) DO NOTHING",
                params![
                    id.as_str(),
                    alias.canonical(),
                    alias.provider(),
                    alias.owner(),
                    alias.repository()
                ],
            )
            .await
            .with_context(|| format!("associating remote with repository {id}"))?;
        Ok(alias)
    }

    async fn load(&self, id: &RepositoryId) -> Result<Option<RepositoryRecord>> {
        let mut repositories = self
            .connection
            .query(
                "SELECT repository_id FROM repositories WHERE repository_id = ?1",
                [id.as_str()],
            )
            .await
            .with_context(|| format!("loading repository {id}"))?;
        if repositories.next().await?.is_none() {
            return Ok(None);
        }

        let mut worktrees = self
            .connection
            .query(
                "SELECT checkout_path, branch, head, dirty FROM repository_worktrees
                 WHERE repository_id = ?1 ORDER BY checkout_path",
                [id.as_str()],
            )
            .await?;
        let mut persisted_worktrees = Vec::new();
        while let Some(row) = worktrees.next().await? {
            let path: String = row.get(0)?;
            let branch: Option<String> = row.get(1)?;
            let head: Option<String> = row.get(2)?;
            let dirty: i64 = row.get(3)?;
            persisted_worktrees.push(WorktreeRecord {
                path: CheckoutPath::new(path)?,
                branch,
                head,
                dirty: dirty != 0,
            });
        }

        let mut remotes = self
            .connection
            .query(
                "SELECT canonical_remote FROM repository_remotes
                 WHERE repository_id = ?1 ORDER BY canonical_remote",
                [id.as_str()],
            )
            .await?;
        let mut persisted_remotes = Vec::new();
        while let Some(row) = remotes.next().await? {
            let canonical: String = row.get(0)?;
            persisted_remotes.push(
                RemoteAlias::parse(&format!("https://{canonical}"))
                    .context("decoding canonical remote alias")?,
            );
        }

        Ok(Some(RepositoryRecord {
            id: id.clone(),
            worktrees: persisted_worktrees,
            remotes: persisted_remotes,
        }))
    }
}

#[cfg(test)]
#[path = "tests/reconnection.rs"]
mod reconnection_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn identity_worktree_and_subgroup_remote_survive_database_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("repository.db");
        let path = path.to_str().unwrap();
        let id = RepositoryId::new("local-repository-42").unwrap();

        {
            let store = TursoRepositoryStore::open(path).await.unwrap();
            store.register(&id).await.unwrap();
            store
                .register_worktree(
                    &id,
                    &WorktreeRecord {
                        path: CheckoutPath::new("/work/api").unwrap(),
                        branch: Some("feature/search".into()),
                        head: Some("abc123".into()),
                        dirty: true,
                    },
                )
                .await
                .unwrap();
            let alias = store
                .associate_remote(&id, "git@github.com:acme/platform/api.git")
                .await
                .unwrap();
            assert_eq!(alias.canonical(), "github.com/acme/platform/api");
        }

        let store = TursoRepositoryStore::open(path).await.unwrap();
        let loaded = store.load(&id).await.unwrap().unwrap();
        assert_eq!(loaded.id, id);
        assert_eq!(loaded.worktrees.len(), 1);
        assert_eq!(
            loaded.worktrees[0].branch.as_deref(),
            Some("feature/search")
        );
        assert_eq!(loaded.worktrees[0].head.as_deref(), Some("abc123"));
        assert!(loaded.worktrees[0].dirty);
        assert_eq!(loaded.remotes.len(), 1);
        assert_eq!(
            loaded.remotes[0].canonical(),
            "github.com/acme/platform/api"
        );
    }

    #[tokio::test]
    async fn same_remote_keeps_distinct_local_repository_identities() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("repository.db");
        let store = TursoRepositoryStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        let first = RepositoryId::new("local-a").unwrap();
        let second = RepositoryId::new("local-b").unwrap();
        for id in [&first, &second] {
            store.register(id).await.unwrap();
            store
                .associate_remote(id, "https://github.com/acme/api.git")
                .await
                .unwrap();
        }
        assert_eq!(store.load(&first).await.unwrap().unwrap().id, first);
        assert_eq!(store.load(&second).await.unwrap().unwrap().id, second);
    }
}
