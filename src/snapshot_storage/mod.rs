//! Turso persistence for immutable snapshot generations and the live pointer.

use anyhow::{Context, Result, anyhow};
use std::path::{Path, PathBuf};
use turso::{
    Builder, Connection, params,
    transaction::{Transaction, TransactionBehavior},
};

use crate::snapshot_domain::{IndexedFile, RelativePath, SnapshotCandidate, SnapshotError};

pub struct TursoSnapshotStore {
    connection: Connection,
    path: PathBuf,
}

impl TursoSnapshotStore {
    pub async fn open(path: &str) -> Result<Self> {
        let db = Builder::new_local(path)
            .build()
            .await
            .with_context(|| format!("opening snapshot database at {path}"))?;
        let connection = db.connect().context("connecting to snapshot database")?;
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS fastcq_schema (
               singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
               schema_version INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS snapshot_generations (
               generation INTEGER PRIMARY KEY,
               base_revision TEXT NOT NULL,
               complete INTEGER NOT NULL CHECK (complete = 1)
             );
             CREATE TABLE IF NOT EXISTS snapshot_files (
               generation INTEGER NOT NULL REFERENCES snapshot_generations(generation) ON DELETE CASCADE,
               path TEXT NOT NULL,
               source_hash BLOB NOT NULL CHECK (length(source_hash) = 32),
               structural_hash BLOB NOT NULL CHECK (length(structural_hash) = 32),
               ast_payload BLOB NOT NULL,
               source_bytes INTEGER NOT NULL,
               node_count INTEGER NOT NULL,
               parser_identity TEXT NOT NULL,
               PRIMARY KEY (generation, path)
             );
             CREATE TABLE IF NOT EXISTS snapshot_exclusions (
               generation INTEGER NOT NULL REFERENCES snapshot_generations(generation) ON DELETE CASCADE,
               path TEXT NOT NULL,
               PRIMARY KEY (generation, path)
             );
             CREATE TABLE IF NOT EXISTS snapshot_publication (
               singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
               generation INTEGER NOT NULL REFERENCES snapshot_generations(generation)
             );",
        ).await.context("creating snapshot schema")?;
        connection
            .execute(
                "INSERT INTO fastcq_schema(singleton, schema_version) VALUES (1, 1)
                 ON CONFLICT(singleton) DO NOTHING",
                (),
            )
            .await
            .context("initializing snapshot schema version")?;
        let mut version_rows = connection
            .query(
                "SELECT schema_version FROM fastcq_schema WHERE singleton = 1",
                (),
            )
            .await
            .context("reading snapshot schema version")?;
        let schema_version: i64 = version_rows
            .next()
            .await?
            .context("snapshot schema version is missing")?
            .get(0)?;
        if schema_version != 1 {
            anyhow::bail!(
                "unsupported FastCQ snapshot schema version {schema_version}; supported version is 1"
            );
        }
        let path = Path::new(path)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(path));
        Ok(Self { connection, path })
    }

    pub fn database_path(&self) -> &Path {
        &self.path
    }

    /// Atomically adds the candidate and moves the current pointer if its base
    /// generation still matches. A losing writer leaves no partial generation.
    pub async fn publish(
        &self,
        expected_generation: Option<u64>,
        candidate: &SnapshotCandidate,
    ) -> Result<()> {
        candidate.validate()?;
        let tx = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
            .await
            .context("beginning snapshot publication")?;
        let mut query = tx
            .query(
                "SELECT generation FROM snapshot_publication WHERE singleton = 1",
                (),
            )
            .await?;
        let actual = match query.next().await? {
            Some(row) => Some(row.get::<i64>(0)? as u64),
            None => None,
        };
        if actual != expected_generation {
            tx.rollback().await?;
            return Err(SnapshotError::StaleCandidate {
                expected: expected_generation,
                actual,
            }
            .into());
        }
        if let Some(current) = actual
            && candidate.generation <= current
        {
            tx.rollback().await?;
            return Err(SnapshotError::NonMonotonicGeneration {
                current,
                candidate: candidate.generation,
            }
            .into());
        }

        tx.execute(
            "INSERT INTO snapshot_generations(generation, base_revision, complete) VALUES (?1, ?2, 1)",
            params![candidate.generation as i64, candidate.base_revision.as_str()],
        ).await.context("inserting snapshot generation")?;
        for file in &candidate.files {
            tx.execute(
                "INSERT INTO snapshot_files(generation, path, source_hash, structural_hash, ast_payload, source_bytes, node_count, parser_identity)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    candidate.generation as i64,
                    file.path.as_str(),
                    &file.source_hash[..],
                    &file.structural_hash[..],
                    &file.ast_payload[..],
                    file.source_bytes as i64,
                    file.node_count as i64,
                    file.parser_identity.as_str()
                ],
            ).await.context("inserting snapshot file")?;
        }
        for path in &candidate.excluded_paths {
            tx.execute(
                "INSERT INTO snapshot_exclusions(generation, path) VALUES (?1, ?2)",
                params![candidate.generation as i64, path.as_str()],
            )
            .await
            .context("inserting excluded path")?;
        }
        tx.execute(
            "INSERT INTO snapshot_publication(singleton, generation) VALUES (1, ?1)
             ON CONFLICT(singleton) DO UPDATE SET generation = excluded.generation",
            [candidate.generation as i64],
        )
        .await
        .context("publishing snapshot generation")?;
        tx.commit()
            .await
            .context("committing snapshot publication")?;
        Ok(())
    }

    pub async fn current_generation(&self) -> Result<Option<u64>> {
        let mut rows = self
            .connection
            .query(
                "SELECT generation FROM snapshot_publication WHERE singleton = 1",
                (),
            )
            .await?;
        rows.next()
            .await?
            .map(|row| row.get::<i64>(0).map(|generation| generation as u64))
            .transpose()
            .map_err(Into::into)
    }

    pub async fn integrity_check(&self) -> Result<()> {
        let mut rows = self
            .connection
            .query("PRAGMA integrity_check", ())
            .await
            .context("running Turso integrity check")?;
        let row = rows
            .next()
            .await?
            .context("integrity check returned no rows")?;
        let result: String = row.get(0)?;
        if result.eq_ignore_ascii_case("ok") {
            Ok(())
        } else {
            Err(anyhow!("Turso integrity check reported corruption"))
        }
    }

    pub async fn current_base_revision(&self) -> Result<Option<String>> {
        let mut rows = self
            .connection
            .query(
                "SELECT g.base_revision FROM snapshot_generations g
             JOIN snapshot_publication p ON p.generation = g.generation WHERE p.singleton = 1",
                (),
            )
            .await?;
        rows.next()
            .await?
            .map(|row| row.get(0))
            .transpose()
            .map_err(Into::into)
    }

    pub async fn current_excluded_paths(&self) -> Result<Vec<String>> {
        let mut rows = self
            .connection
            .query(
                "SELECT e.path FROM snapshot_exclusions e
             JOIN snapshot_publication p ON p.generation = e.generation
             WHERE p.singleton = 1 ORDER BY e.path",
                (),
            )
            .await?;
        let mut paths = Vec::new();
        while let Some(row) = rows.next().await? {
            paths.push(row.get(0)?);
        }
        Ok(paths)
    }

    pub async fn file_hash(&self, generation: u64, path: &str) -> Result<Option<[u8; 32]>> {
        let mut rows = self
            .connection
            .query(
                "SELECT structural_hash FROM snapshot_files WHERE generation = ?1 AND path = ?2",
                params![generation as i64, path],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let bytes: Vec<u8> = row.get(0)?;
        let hash = bytes
            .try_into()
            .map_err(|_| anyhow!("invalid persisted structural hash length"))?;
        Ok(Some(hash))
    }

    pub async fn current_file_sources(
        &self,
    ) -> Result<std::collections::BTreeMap<String, [u8; 32]>> {
        let mut rows = self
            .connection
            .query(
                "SELECT f.path, f.source_hash FROM snapshot_files f
             JOIN snapshot_publication p ON p.generation = f.generation
             WHERE p.singleton = 1 ORDER BY f.path",
                (),
            )
            .await?;
        let mut files = std::collections::BTreeMap::new();
        while let Some(row) = rows.next().await? {
            let path: String = row.get(0)?;
            let bytes: Vec<u8> = row.get(1)?;
            let hash = bytes
                .try_into()
                .map_err(|_| anyhow!("invalid persisted source hash length"))?;
            files.insert(path, hash);
        }
        Ok(files)
    }

    pub async fn current_files(&self) -> Result<std::collections::BTreeMap<String, IndexedFile>> {
        let mut rows = self.connection.query(
            "SELECT f.path, f.source_hash, f.structural_hash, f.ast_payload, f.source_bytes, f.node_count, f.parser_identity
             FROM snapshot_files f JOIN snapshot_publication p ON p.generation = f.generation
             WHERE p.singleton = 1 ORDER BY f.path",
            (),
        ).await?;
        let mut files = std::collections::BTreeMap::new();
        while let Some(row) = rows.next().await? {
            let path: String = row.get(0)?;
            let source_hash: Vec<u8> = row.get(1)?;
            let structural_hash: Vec<u8> = row.get(2)?;
            let ast_payload: Vec<u8> = row.get(3)?;
            let source_bytes: i64 = row.get(4)?;
            let node_count: i64 = row.get(5)?;
            let parser_identity: String = row.get(6)?;
            let source_hash = source_hash
                .try_into()
                .map_err(|_| anyhow!("invalid persisted source hash length"))?;
            let structural_hash = structural_hash
                .try_into()
                .map_err(|_| anyhow!("invalid persisted structural hash length"))?;
            files.insert(
                path.clone(),
                IndexedFile {
                    path: RelativePath::parse(path.clone())?,
                    source_hash,
                    structural_hash,
                    ast_payload,
                    source_bytes: source_bytes.max(0) as u64,
                    node_count: node_count.max(0) as u64,
                    parser_identity,
                },
            );
        }
        Ok(files)
    }

    /// Read one immutable generation and all of its files from a single query
    /// so derived searches cannot mix files from two concurrent publications.
    pub async fn current_snapshot_files(
        &self,
    ) -> Result<Option<(u64, String, std::collections::BTreeMap<String, IndexedFile>)>> {
        let mut rows = self.connection.query(
            "SELECT g.generation, g.base_revision, f.path, f.source_hash, f.structural_hash, f.ast_payload, f.source_bytes, f.node_count, f.parser_identity
             FROM snapshot_publication p
             JOIN snapshot_generations g ON g.generation = p.generation
             LEFT JOIN snapshot_files f ON f.generation = g.generation
             WHERE p.singleton = 1 ORDER BY f.path",
            (),
        ).await?;
        let Some(first) = rows.next().await? else {
            return Ok(None);
        };
        let generation = first.get::<i64>(0)?.max(0) as u64;
        let base_revision: String = first.get(1)?;
        let mut files = std::collections::BTreeMap::new();
        let mut add_row = |row: &turso::Row| -> Result<()> {
            let Some(path) = row.get::<Option<String>>(2)? else {
                return Ok(());
            };
            let source_hash: Vec<u8> = row.get(3)?;
            let structural_hash: Vec<u8> = row.get(4)?;
            let source_bytes: i64 = row.get(6)?;
            let node_count: i64 = row.get(7)?;
            files.insert(
                path.clone(),
                IndexedFile {
                    path: RelativePath::parse(path.clone())?,
                    source_hash: source_hash
                        .try_into()
                        .map_err(|_| anyhow!("invalid persisted source hash length"))?,
                    structural_hash: structural_hash
                        .try_into()
                        .map_err(|_| anyhow!("invalid persisted structural hash length"))?,
                    ast_payload: row.get(5)?,
                    source_bytes: source_bytes.max(0) as u64,
                    node_count: node_count.max(0) as u64,
                    parser_identity: row.get(8)?,
                },
            );
            Ok(())
        };
        add_row(&first)?;
        while let Some(row) = rows.next().await? {
            add_row(&row)?;
        }
        Ok(Some((generation, base_revision, files)))
    }

    pub async fn current_snapshot_identity(&self) -> Result<Option<(u64, String)>> {
        let mut rows = self
            .connection
            .query(
                "SELECT g.generation, g.base_revision
             FROM snapshot_generations g
             JOIN snapshot_publication p ON p.generation = g.generation
             WHERE p.singleton = 1",
                (),
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some((row.get::<i64>(0)?.max(0) as u64, row.get(1)?)))
    }

    /// Read only paths and revision metadata for the published generation.
    pub async fn current_snapshot_paths(&self) -> Result<Option<(u64, String, Vec<String>)>> {
        let mut rows = self
            .connection
            .query(
                "SELECT g.generation, g.base_revision, f.path
             FROM snapshot_generations g
             JOIN snapshot_publication p ON p.generation = g.generation
             LEFT JOIN snapshot_files f ON f.generation = g.generation
             WHERE p.singleton = 1 ORDER BY f.path",
                (),
            )
            .await?;
        let Some(first) = rows.next().await? else {
            return Ok(None);
        };
        let generation = first.get::<i64>(0)?.max(0) as u64;
        let revision: String = first.get(1)?;
        let mut paths = Vec::new();
        if let Some(path) = first.get::<Option<String>>(2)? {
            paths.push(path);
        }
        while let Some(row) = rows.next().await? {
            if let Some(path) = row.get::<Option<String>>(2)? {
                paths.push(path);
            }
        }
        Ok(Some((generation, revision, paths)))
    }

    /// Read one file together with the exact published generation and revision.
    pub async fn current_file_snapshot(
        &self,
        path: &str,
    ) -> Result<Option<(u64, String, IndexedFile)>> {
        let mut rows = self.connection.query(
            "SELECT g.generation, g.base_revision, f.path, f.source_hash, f.structural_hash, f.ast_payload, f.source_bytes, f.node_count, f.parser_identity
             FROM snapshot_files f
             JOIN snapshot_publication p ON p.generation = f.generation
             JOIN snapshot_generations g ON g.generation = f.generation
             WHERE p.singleton = 1 AND f.path = ?1",
            [path],
        ).await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let generation = row.get::<i64>(0)?.max(0) as u64;
        let revision: String = row.get(1)?;
        let path: String = row.get(2)?;
        let source_hash: Vec<u8> = row.get(3)?;
        let structural_hash: Vec<u8> = row.get(4)?;
        let source_bytes: i64 = row.get(6)?;
        let node_count: i64 = row.get(7)?;
        Ok(Some((
            generation,
            revision,
            IndexedFile {
                path: RelativePath::parse(path)?,
                source_hash: source_hash
                    .try_into()
                    .map_err(|_| anyhow!("invalid persisted source hash length"))?,
                structural_hash: structural_hash
                    .try_into()
                    .map_err(|_| anyhow!("invalid persisted structural hash length"))?,
                ast_payload: row.get(5)?,
                source_bytes: source_bytes.max(0) as u64,
                node_count: node_count.max(0) as u64,
                parser_identity: row.get(8)?,
            },
        )))
    }

    /// Read one bounded, path-ordered page from an immutable generation.
    pub async fn snapshot_file_page(
        &self,
        generation: u64,
        after_path: Option<&str>,
        limit: usize,
    ) -> Result<Vec<IndexedFile>> {
        let mut rows = self.connection.query(
            "SELECT path, source_hash, structural_hash, ast_payload, source_bytes, node_count, parser_identity
             FROM snapshot_files
             WHERE generation = ?1 AND (?2 IS NULL OR path > ?2)
             ORDER BY path LIMIT ?3",
            params![generation as i64, after_path, limit.clamp(1, 128) as i64],
        ).await?;
        let mut files = Vec::new();
        while let Some(row) = rows.next().await? {
            let path: String = row.get(0)?;
            let source_hash: Vec<u8> = row.get(1)?;
            let structural_hash: Vec<u8> = row.get(2)?;
            let source_bytes: i64 = row.get(4)?;
            let node_count: i64 = row.get(5)?;
            files.push(IndexedFile {
                path: RelativePath::parse(path)?,
                source_hash: source_hash
                    .try_into()
                    .map_err(|_| anyhow!("invalid persisted source hash length"))?,
                structural_hash: structural_hash
                    .try_into()
                    .map_err(|_| anyhow!("invalid persisted structural hash length"))?,
                ast_payload: row.get(3)?,
                source_bytes: source_bytes.max(0) as u64,
                node_count: node_count.max(0) as u64,
                parser_identity: row.get(6)?,
            });
        }
        Ok(files)
    }

    pub async fn current_file(&self, path: &str) -> Result<Option<(u64, IndexedFile)>> {
        let mut rows = self.connection.query(
            "SELECT p.generation, f.path, f.source_hash, f.structural_hash, f.ast_payload, f.source_bytes, f.node_count, f.parser_identity
             FROM snapshot_files f JOIN snapshot_publication p ON p.generation = f.generation
             WHERE p.singleton = 1 AND f.path = ?1",
            [path],
        ).await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let generation = row.get::<i64>(0)?.max(0) as u64;
        let path: String = row.get(1)?;
        let source_hash: Vec<u8> = row.get(2)?;
        let structural_hash: Vec<u8> = row.get(3)?;
        let ast_payload: Vec<u8> = row.get(4)?;
        let source_bytes: i64 = row.get(5)?;
        let node_count: i64 = row.get(6)?;
        let parser_identity: String = row.get(7)?;
        let source_hash = source_hash
            .try_into()
            .map_err(|_| anyhow!("invalid persisted source hash length"))?;
        let structural_hash = structural_hash
            .try_into()
            .map_err(|_| anyhow!("invalid persisted structural hash length"))?;
        Ok(Some((
            generation,
            IndexedFile {
                path: RelativePath::parse(path)?,
                source_hash,
                structural_hash,
                ast_payload,
                source_bytes: source_bytes.max(0) as u64,
                node_count: node_count.max(0) as u64,
                parser_identity,
            },
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot_domain::{IndexedFile, RelativePath};

    fn candidate(generation: u64, hash: u8) -> SnapshotCandidate {
        SnapshotCandidate {
            generation,
            base_revision: format!("head-{generation}"),
            files: vec![IndexedFile {
                path: RelativePath::parse("src/main.rs").unwrap(),
                source_hash: [hash; 32],
                structural_hash: [hash; 32],
                ast_payload: vec![hash; 8],
                source_bytes: 42,
                node_count: 4,
                parser_identity: "rust/tree-sitter-rust-0.24".into(),
            }],
            excluded_paths: Vec::new(),
            complete: true,
        }
    }

    #[tokio::test]
    async fn publication_reopens_with_complete_generation_and_rejects_stale_writer() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("snapshot.db");
        let store = TursoSnapshotStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        store.integrity_check().await.unwrap();
        store.publish(None, &candidate(1, 1)).await.unwrap();
        assert!(store.publish(None, &candidate(2, 2)).await.is_err());
        assert_eq!(store.current_generation().await.unwrap(), Some(1));
        drop(store);

        let store = TursoSnapshotStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        assert_eq!(store.current_generation().await.unwrap(), Some(1));
        assert_eq!(
            store.file_hash(1, "src/main.rs").await.unwrap(),
            Some([1; 32])
        );
    }

    #[tokio::test]
    async fn invalid_candidate_never_moves_the_visible_pointer() {
        let temp = tempfile::tempdir().unwrap();
        let store = TursoSnapshotStore::open(temp.path().join("snapshot.db").to_str().unwrap())
            .await
            .unwrap();
        let mut invalid = candidate(1, 1);
        invalid.complete = false;
        assert!(store.publish(None, &invalid).await.is_err());
        assert_eq!(store.current_generation().await.unwrap(), None);
    }

    #[tokio::test]
    async fn refuses_an_unknown_schema_version_without_opening_as_current() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("snapshot.db");
        let store = TursoSnapshotStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        store
            .connection
            .execute(
                "UPDATE fastcq_schema SET schema_version = 99 WHERE singleton = 1",
                (),
            )
            .await
            .unwrap();
        drop(store);
        let error = match TursoSnapshotStore::open(path.to_str().unwrap()).await {
            Ok(_) => panic!("unknown schema version must not be opened"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("unsupported FastCQ snapshot schema version 99")
        );
    }
}
