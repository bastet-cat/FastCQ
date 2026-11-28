//! Turso adapter for durable Git commit metadata and per-commit file states.

use anyhow::{Context, Result};
use turso::{
    Builder, Connection, params,
    transaction::{Transaction, TransactionBehavior},
};

use crate::{
    git_adapter::{FileChangeKind, GitSnapshot},
    history_domain::CommitId,
};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

const CHANGE_PACK_MAGIC: &[u8] = b"FCQCHG1\0";
const MAX_CHANGE_PACK_BYTES: usize = 64 * 1024 * 1024;
const MAX_PACK_CHANGES: usize = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFileState {
    pub commit: CommitId,
    pub path: String,
    pub object_id: String,
    pub mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoricalAst {
    pub commit: CommitId,
    pub path: String,
    /// Git blob identity; AST placements are inherited through commit deltas.
    pub object_id: String,
    pub structural_hash: [u8; 32],
    pub compressed_payload: Vec<u8>,
    pub source_bytes: u64,
    pub node_count: u64,
    pub parser_identity: String,
}

pub struct TursoHistoryStore {
    connection: Connection,
    path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCommitFileChange {
    pub path: String,
    pub object_id: Option<String>,
    pub mode: Option<u32>,
    pub deleted: bool,
}

impl TursoHistoryStore {
    pub async fn open(path: &str) -> Result<Self> {
        let db = Builder::new_local(path)
            .build()
            .await
            .with_context(|| format!("opening history database at {path}"))?;
        let connection = db.connect().context("connecting to history database")?;
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS history_commits (
               commit_id TEXT PRIMARY KEY NOT NULL
             );
             CREATE TABLE IF NOT EXISTS history_parents (
               commit_id TEXT NOT NULL REFERENCES history_commits(commit_id),
               parent_index INTEGER NOT NULL,
               parent_id TEXT NOT NULL REFERENCES history_commits(commit_id),
               PRIMARY KEY (commit_id, parent_index)
             );
             CREATE TABLE IF NOT EXISTS history_file_states (
               commit_id TEXT NOT NULL REFERENCES history_commits(commit_id),
               path TEXT NOT NULL,
               object_id TEXT NOT NULL,
               mode INTEGER NOT NULL,
               PRIMARY KEY (commit_id, path)
             );
             CREATE TABLE IF NOT EXISTS history_file_changes (
               commit_id TEXT NOT NULL REFERENCES history_commits(commit_id),
               path TEXT NOT NULL,
               object_id TEXT,
               mode INTEGER,
               deleted INTEGER NOT NULL CHECK (deleted IN (0, 1)),
               PRIMARY KEY (commit_id, path),
               CHECK ((deleted = 1 AND object_id IS NULL AND mode IS NULL) OR
                      (deleted = 0 AND object_id IS NOT NULL AND mode IS NOT NULL))
             );
             CREATE TABLE IF NOT EXISTS history_change_packs (
               commit_id TEXT PRIMARY KEY NOT NULL REFERENCES history_commits(commit_id),
               compressed_payload BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS history_refs (
               ref_name TEXT PRIMARY KEY NOT NULL,
               target_commit TEXT NOT NULL REFERENCES history_commits(commit_id)
             );
             CREATE TABLE IF NOT EXISTS history_reachable (
               commit_id TEXT PRIMARY KEY NOT NULL REFERENCES history_commits(commit_id)
             );
             CREATE TABLE IF NOT EXISTS history_reachable_order (
               commit_id TEXT PRIMARY KEY NOT NULL REFERENCES history_commits(commit_id),
               ordinal INTEGER NOT NULL UNIQUE
             );
             CREATE TABLE IF NOT EXISTS history_ast_objects (
               structural_hash BLOB PRIMARY KEY NOT NULL CHECK (length(structural_hash) = 32),
               compressed_payload BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS history_file_asts (
               commit_id TEXT NOT NULL,
               path TEXT NOT NULL,
               structural_hash BLOB NOT NULL REFERENCES history_ast_objects(structural_hash),
               source_bytes INTEGER NOT NULL,
               node_count INTEGER NOT NULL,
               parser_identity TEXT NOT NULL,
               PRIMARY KEY (commit_id, path),
               FOREIGN KEY (commit_id, path) REFERENCES history_file_states(commit_id, path) ON DELETE CASCADE
             );
             CREATE TABLE IF NOT EXISTS history_blob_asts (
               object_id TEXT NOT NULL,
               parser_identity TEXT NOT NULL,
               structural_hash BLOB NOT NULL REFERENCES history_ast_objects(structural_hash),
               source_bytes INTEGER NOT NULL,
               node_count INTEGER NOT NULL,
               PRIMARY KEY (object_id, parser_identity)
             );",
            )
            .await
            .context("creating Git history schema")?;
        let path = Path::new(path)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(path));
        Ok(Self { connection, path })
    }

    pub fn database_path(&self) -> &Path {
        &self.path
    }

    /// Adds immutable commits and states, then atomically replaces observed
    /// refs and current reachability. Previously known commits remain queryable.
    pub async fn ingest(&self, snapshot: &GitSnapshot) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
            .await
            .context("beginning history ingest")?;

        for commit_id in &snapshot.reachable_commits {
            let commit = snapshot
                .history
                .commit(commit_id)
                .context("reachable commit is absent from domain history")?;
            tx.execute(
                "INSERT INTO history_commits(commit_id) VALUES (?1) ON CONFLICT(commit_id) DO NOTHING",
                [commit_id.as_str()],
            ).await?;
            for (parent_index, parent) in commit.parents().iter().enumerate() {
                tx.execute(
                    "INSERT INTO history_commits(commit_id) VALUES (?1) ON CONFLICT(commit_id) DO NOTHING",
                    [parent.as_str()],
                ).await?;
                tx.execute(
                    "INSERT INTO history_parents(commit_id, parent_index, parent_id) VALUES (?1, ?2, ?3)
                     ON CONFLICT(commit_id, parent_index) DO NOTHING",
                    params![commit_id.as_str(), parent_index as i64, parent.as_str()],
                ).await?;
            }
            let changes = snapshot.changes.get(commit_id).cloned().unwrap_or_default();
            let pack = encode_change_pack(&changes)?;
            if pack.len() > MAX_CHANGE_PACK_BYTES {
                anyhow::bail!(
                    "file-change pack for commit {} exceeds size limit",
                    commit_id.as_str()
                );
            }
            let compressed = zstd::stream::encode_all(pack.as_slice(), 3)?;
            tx.execute(
                "INSERT INTO history_change_packs(commit_id, compressed_payload) VALUES (?1, ?2)
                 ON CONFLICT(commit_id) DO NOTHING",
                params![commit_id.as_str(), compressed.as_slice()],
            )
            .await?;
        }

        tx.execute("DELETE FROM history_refs", ()).await?;
        tx.execute("DELETE FROM history_reachable", ()).await?;
        tx.execute("DELETE FROM history_reachable_order", ())
            .await?;
        for reference in snapshot.history.refs() {
            tx.execute(
                "INSERT INTO history_refs(ref_name, target_commit) VALUES (?1, ?2)",
                params![reference.name().as_str(), reference.target().as_str()],
            )
            .await?;
        }
        for (ordinal, commit_id) in snapshot.reachable_commits.iter().enumerate() {
            tx.execute(
                "INSERT INTO history_reachable(commit_id) VALUES (?1)",
                [commit_id.as_str()],
            )
            .await?;
            tx.execute(
                "INSERT INTO history_reachable_order(commit_id, ordinal) VALUES (?1, ?2)",
                params![commit_id.as_str(), ordinal as i64],
            )
            .await?;
        }
        tx.commit().await.context("committing history ingest")?;
        Ok(())
    }

    pub async fn file_state(
        &self,
        commit: &CommitId,
        path: &str,
    ) -> Result<Option<StoredFileState>> {
        let mut current = commit.clone();
        let mut seen = std::collections::BTreeSet::new();
        loop {
            if !seen.insert(current.clone()) {
                anyhow::bail!("cycle while resolving historical file state");
            }
            let mut packs = self
                .connection
                .query(
                    "SELECT compressed_payload FROM history_change_packs WHERE commit_id = ?1",
                    [current.as_str()],
                )
                .await?;
            if let Some(row) = packs.next().await? {
                let compressed: Vec<u8> = row.get(0)?;
                let mut decoder = zstd::stream::read::Decoder::new(compressed.as_slice())?;
                let mut payload = Vec::new();
                std::io::Read::by_ref(&mut decoder)
                    .take((MAX_CHANGE_PACK_BYTES + 1) as u64)
                    .read_to_end(&mut payload)?;
                if payload.len() > MAX_CHANGE_PACK_BYTES {
                    anyhow::bail!("historical file change pack exceeds size limit");
                }
                if let Some(change) = find_packed_change(&payload, path)? {
                    return Ok(match change {
                        PackedChange::Deleted => None,
                        PackedChange::Present { object_id, mode } => Some(StoredFileState {
                            commit: current,
                            path: path.into(),
                            object_id,
                            mode,
                        }),
                    });
                }
            }
            let mut rows = self.connection.query(
                "SELECT object_id, mode, deleted FROM history_file_changes WHERE commit_id = ?1 AND path = ?2",
                params![current.as_str(), path],
            ).await?;
            if let Some(row) = rows.next().await? {
                let deleted: i64 = row.get(2)?;
                if deleted != 0 {
                    return Ok(None);
                }
                return Ok(Some(StoredFileState {
                    commit: current,
                    path: path.into(),
                    object_id: row.get(0)?,
                    mode: row.get::<i64>(1)?.max(0) as u32,
                }));
            }
            // Keep databases written by the original snapshot schema readable.
            let mut legacy = self.connection.query(
                "SELECT object_id, mode FROM history_file_states WHERE commit_id = ?1 AND path = ?2",
                params![current.as_str(), path],
            ).await?;
            if let Some(row) = legacy.next().await? {
                return Ok(Some(StoredFileState {
                    commit: current,
                    path: path.into(),
                    object_id: row.get(0)?,
                    mode: row.get::<i64>(1)?.max(0) as u32,
                }));
            }
            let mut parents = self.connection.query(
                "SELECT parent_id FROM history_parents WHERE commit_id = ?1 ORDER BY parent_index LIMIT 1",
                [current.as_str()],
            ).await?;
            let Some(parent) = parents.next().await? else {
                return Ok(None);
            };
            current = CommitId::parse(parent.get::<String>(0)?)?;
        }
    }

    /// Read bounded first-parent file changes for one known commit.
    pub async fn file_changes_for_commit(
        &self,
        commit: &CommitId,
        max_decoded_bytes: usize,
    ) -> Result<Option<(bool, Vec<StoredCommitFileChange>)>> {
        let mut known = self
            .connection
            .query(
                "SELECT EXISTS(SELECT 1 FROM history_commits WHERE commit_id = ?1),
                    EXISTS(SELECT 1 FROM history_reachable WHERE commit_id = ?1)",
                [commit.as_str()],
            )
            .await?;
        let row = known
            .next()
            .await?
            .context("checking commit reachability")?;
        let exists: i64 = row.get(0)?;
        let reachable: i64 = row.get(1)?;
        if exists == 0 {
            return Ok(None);
        }
        let mut rows = self
            .connection
            .query(
                "SELECT compressed_payload FROM history_change_packs WHERE commit_id = ?1",
                [commit.as_str()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(Some((reachable != 0, Vec::new())));
        };
        let compressed: Vec<u8> = row.get(0)?;
        let mut decoder = zstd::stream::read::Decoder::new(compressed.as_slice())?;
        let mut payload = Vec::new();
        std::io::Read::by_ref(&mut decoder)
            .take((max_decoded_bytes.min(MAX_CHANGE_PACK_BYTES) + 1) as u64)
            .read_to_end(&mut payload)?;
        if payload.len() > max_decoded_bytes.min(MAX_CHANGE_PACK_BYTES) {
            anyhow::bail!("historical file change pack exceeds query budget");
        }
        let changes = decode_packed_changes(&payload)?
            .into_iter()
            .map(|(path, change)| match change {
                PackedChange::Deleted => StoredCommitFileChange {
                    path,
                    object_id: None,
                    mode: None,
                    deleted: true,
                },
                PackedChange::Present { object_id, mode } => StoredCommitFileChange {
                    path,
                    object_id: Some(object_id),
                    mode: Some(mode),
                    deleted: false,
                },
            })
            .collect();
        Ok(Some((reachable != 0, changes)))
    }

    /// Read one path's change from one commit without materializing its full
    /// change list. Returns the decompressed bytes consumed for caller budgets.
    pub async fn file_change_for_commit(
        &self,
        commit: &CommitId,
        path: &str,
        max_decoded_bytes: usize,
    ) -> Result<(Option<StoredCommitFileChange>, usize)> {
        let mut rows = self
            .connection
            .query(
                "SELECT compressed_payload FROM history_change_packs WHERE commit_id = ?1",
                [commit.as_str()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok((None, 0));
        };
        let compressed: Vec<u8> = row.get(0)?;
        let max_bytes = max_decoded_bytes.min(MAX_CHANGE_PACK_BYTES);
        let mut decoder = zstd::stream::read::Decoder::new(compressed.as_slice())?;
        let mut payload = Vec::new();
        std::io::Read::by_ref(&mut decoder)
            .take((max_bytes + 1) as u64)
            .read_to_end(&mut payload)?;
        if payload.len() > max_bytes {
            anyhow::bail!("historical file change pack exceeds query budget");
        }
        let change = find_packed_change(&payload, path)?.map(|change| match change {
            PackedChange::Deleted => StoredCommitFileChange {
                path: path.to_owned(),
                object_id: None,
                mode: None,
                deleted: true,
            },
            PackedChange::Present { object_id, mode } => StoredCommitFileChange {
                path: path.to_owned(),
                object_id: Some(object_id),
                mode: Some(mode),
                deleted: false,
            },
        });
        Ok((change, payload.len()))
    }

    /// Bounded newest-first reachable revisions for file history queries.
    pub async fn recent_reachable_commits(&self, limit: usize) -> Result<Vec<CommitId>> {
        let mut rows = self
            .connection
            .query(
                "SELECT commit_id FROM history_reachable_order ORDER BY ordinal DESC LIMIT ?1",
                [limit.clamp(1, 10_000) as i64],
            )
            .await?;
        let mut commits = Vec::new();
        while let Some(row) = rows.next().await? {
            commits.push(CommitId::parse(row.get::<String>(0)?)?);
        }
        Ok(commits)
    }

    pub async fn first_parent(&self, commit: &CommitId) -> Result<Option<CommitId>> {
        let mut rows = self
            .connection
            .query(
                "SELECT parent_id FROM history_parents WHERE commit_id = ?1 AND parent_index = 0",
                [commit.as_str()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(CommitId::parse(row.get::<String>(0)?)?))
    }

    /// Persist structural AST objects by content hash and file placements by
    /// commit. Identical structures are stored once across the full history.
    pub async fn persist_structural_asts(&self, asts: &[HistoricalAst]) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
            .await
            .context("beginning historical AST persistence")?;
        for ast in asts {
            tx.execute(
                "INSERT INTO history_ast_objects(structural_hash, compressed_payload) VALUES (?1, ?2)
                 ON CONFLICT(structural_hash) DO NOTHING",
                params![ast.structural_hash.as_slice(), ast.compressed_payload.as_slice()],
            ).await?;
            let mut rows = tx
                .query(
                    "SELECT compressed_payload FROM history_ast_objects WHERE structural_hash = ?1",
                    [ast.structural_hash.as_slice()],
                )
                .await?;
            let stored: Vec<u8> = rows
                .next()
                .await?
                .context("missing stored AST object")?
                .get(0)?;
            if stored != ast.compressed_payload {
                tx.rollback().await?;
                anyhow::bail!("structural hash collision or inconsistent AST compression");
            }
            tx.execute(
                "INSERT INTO history_blob_asts(object_id, parser_identity, structural_hash, source_bytes, node_count)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(object_id, parser_identity) DO NOTHING",
                params![ast.object_id.as_str(), ast.parser_identity.as_str(), ast.structural_hash.as_slice(), ast.source_bytes as i64, ast.node_count as i64],
            ).await?;
            let mut mapped = tx.query(
                "SELECT structural_hash, source_bytes, node_count FROM history_blob_asts WHERE object_id = ?1 AND parser_identity = ?2",
                params![ast.object_id.as_str(), ast.parser_identity.as_str()],
            ).await?;
            let row = mapped.next().await?.context("missing blob AST mapping")?;
            let mapped_hash: Vec<u8> = row.get(0)?;
            if mapped_hash.as_slice() != ast.structural_hash.as_slice() {
                tx.rollback().await?;
                anyhow::bail!("Git blob maps to conflicting structural ASTs");
            }
        }
        tx.commit()
            .await
            .context("committing historical AST objects")?;
        Ok(())
    }

    pub async fn historical_ast(
        &self,
        commit: &CommitId,
        path: &str,
    ) -> Result<Option<HistoricalAst>> {
        self.historical_ast_for_parser(commit, path, None).await
    }

    pub async fn historical_ast_for_parser(
        &self,
        commit: &CommitId,
        path: &str,
        expected_parser: Option<&str>,
    ) -> Result<Option<HistoricalAst>> {
        if let Some(state) = self.file_state(commit, path).await? {
            let mut blob_rows = if let Some(parser) = expected_parser {
                self.connection.query(
                    "SELECT b.structural_hash, o.compressed_payload, b.source_bytes, b.node_count, b.parser_identity
                     FROM history_blob_asts b JOIN history_ast_objects o USING (structural_hash)
                     WHERE b.object_id = ?1 AND b.parser_identity = ?2",
                    params![state.object_id.as_str(), parser],
                ).await?
            } else {
                self.connection.query(
                    "SELECT b.structural_hash, o.compressed_payload, b.source_bytes, b.node_count, b.parser_identity
                     FROM history_blob_asts b JOIN history_ast_objects o USING (structural_hash)
                     WHERE b.object_id = ?1 ORDER BY b.parser_identity LIMIT 1",
                    [state.object_id.as_str()],
                ).await?
            };
            if let Some(row) = blob_rows.next().await? {
                let hash: Vec<u8> = row.get(0)?;
                let structural_hash = hash
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid historical AST hash length"))?;
                return Ok(Some(HistoricalAst {
                    commit: commit.clone(),
                    path: path.into(),
                    object_id: state.object_id,
                    structural_hash,
                    compressed_payload: row.get(1)?,
                    source_bytes: row.get::<i64>(2)?.max(0) as u64,
                    node_count: row.get::<i64>(3)?.max(0) as u64,
                    parser_identity: row.get(4)?,
                }));
            }
        }
        // Legacy per-commit placements remain readable and can be migrated
        // incrementally as the history is reindexed.
        let mut rows = if let Some(parser) = expected_parser {
            self.connection.query(
                "SELECT a.structural_hash, o.compressed_payload, a.source_bytes, a.node_count, a.parser_identity
                 FROM history_file_asts a JOIN history_ast_objects o USING (structural_hash)
                 WHERE a.commit_id = ?1 AND a.path = ?2 AND a.parser_identity = ?3",
                params![commit.as_str(), path, parser],
            ).await?
        } else {
            self.connection.query(
                "SELECT a.structural_hash, o.compressed_payload, a.source_bytes, a.node_count, a.parser_identity
                 FROM history_file_asts a JOIN history_ast_objects o USING (structural_hash)
                 WHERE a.commit_id = ?1 AND a.path = ?2",
                params![commit.as_str(), path],
            ).await?
        };
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let hash: Vec<u8> = row.get(0)?;
        let structural_hash = hash
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid historical AST hash length"))?;
        Ok(Some(HistoricalAst {
            commit: commit.clone(),
            path: path.into(),
            object_id: self
                .file_state(commit, path)
                .await?
                .map(|state| state.object_id)
                .unwrap_or_default(),
            structural_hash,
            compressed_payload: row.get(1)?,
            source_bytes: row.get::<i64>(2)?.max(0) as u64,
            node_count: row.get::<i64>(3)?.max(0) as u64,
            parser_identity: row.get(4)?,
        }))
    }

    pub async fn counts(&self) -> Result<(u64, u64)> {
        let mut rows = self.connection.query(
            "SELECT (SELECT count(*) FROM history_commits), (SELECT count(*) FROM history_reachable)",
            (),
        ).await?;
        let row = rows.next().await?.context("missing history count row")?;
        Ok((
            row.get::<i64>(0)?.max(0) as u64,
            row.get::<i64>(1)?.max(0) as u64,
        ))
    }

    /// Return currently reachable commits in stored parent-before-child order.
    pub async fn reachable_commit_ids_ordered(&self) -> Result<Vec<CommitId>> {
        let mut rows = self
            .connection
            .query(
                "SELECT commit_id FROM history_reachable_order ORDER BY ordinal",
                (),
            )
            .await?;
        let mut commits = Vec::new();
        while let Some(row) = rows.next().await? {
            commits.push(CommitId::parse(row.get::<String>(0)?)?);
        }
        Ok(commits)
    }
}

fn encode_change_pack(changes: &[crate::git_adapter::FileChange]) -> Result<Vec<u8>> {
    if changes.len() > MAX_PACK_CHANGES {
        anyhow::bail!("file-change pack exceeds entry limit");
    }
    let mut bytes = CHANGE_PACK_MAGIC.to_vec();
    put_pack_u64(&mut bytes, changes.len() as u64);
    for change in changes {
        put_pack_bytes(&mut bytes, change.path.as_bytes());
        match (&change.kind, &change.after) {
            (FileChangeKind::Deleted, None) => bytes.push(1),
            (_, Some(state)) => {
                bytes.push(0);
                put_pack_bytes(&mut bytes, state.object_id.as_bytes());
                bytes.extend_from_slice(&state.mode.to_le_bytes());
            }
            _ => anyhow::bail!("invalid file change state for {}", change.path),
        }
    }
    Ok(bytes)
}

fn put_pack_u64(bytes: &mut Vec<u8>, value: u64) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn put_pack_bytes(bytes: &mut Vec<u8>, value: &[u8]) {
    put_pack_u64(bytes, value.len() as u64);
    bytes.extend_from_slice(value);
}

enum PackedChange {
    Deleted,
    Present { object_id: String, mode: u32 },
}

fn find_packed_change(bytes: &[u8], target_path: &str) -> Result<Option<PackedChange>> {
    let mut reader = ChangePackReader { bytes, offset: 0 };
    if reader.take(CHANGE_PACK_MAGIC.len())? != CHANGE_PACK_MAGIC {
        anyhow::bail!("invalid historical file change pack magic");
    }
    let count = usize::try_from(reader.u64()?)?;
    if count > MAX_PACK_CHANGES {
        anyhow::bail!("historical file change pack exceeds entry limit");
    }
    let mut found = None;
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..count {
        let path = String::from_utf8(reader.part()?)?;
        if !seen.insert(path.clone()) {
            anyhow::bail!("historical file change pack contains duplicate paths");
        }
        let change = match reader.byte()? {
            1 => PackedChange::Deleted,
            0 => {
                let object_id = String::from_utf8(reader.part()?)?;
                let mode = reader.u32()?;
                PackedChange::Present { object_id, mode }
            }
            _ => anyhow::bail!("invalid historical file change kind"),
        };
        if path == target_path {
            found = Some(change);
        }
    }
    if reader.offset != bytes.len() {
        anyhow::bail!("trailing bytes in historical file change pack");
    }
    Ok(found)
}

fn decode_packed_changes(bytes: &[u8]) -> Result<Vec<(String, PackedChange)>> {
    let mut reader = ChangePackReader { bytes, offset: 0 };
    if reader.take(CHANGE_PACK_MAGIC.len())? != CHANGE_PACK_MAGIC {
        anyhow::bail!("invalid historical file change pack magic");
    }
    let count = usize::try_from(reader.u64()?)?;
    if count > MAX_PACK_CHANGES {
        anyhow::bail!("historical file change pack exceeds entry limit");
    }
    let mut changes = Vec::with_capacity(count);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..count {
        let path = String::from_utf8(reader.part()?)?;
        if !seen.insert(path.clone()) {
            anyhow::bail!("historical file change pack contains duplicate paths");
        }
        let change = match reader.byte()? {
            1 => PackedChange::Deleted,
            0 => {
                let object_id = String::from_utf8(reader.part()?)?;
                let mode = reader.u32()?;
                PackedChange::Present { object_id, mode }
            }
            _ => anyhow::bail!("invalid historical file change kind"),
        };
        changes.push((path, change));
    }
    if reader.offset != bytes.len() {
        anyhow::bail!("trailing bytes in historical file change pack");
    }
    Ok(changes)
}

struct ChangePackReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl ChangePackReader<'_> {
    fn take(&mut self, length: usize) -> Result<&[u8]> {
        let end = self
            .offset
            .checked_add(length)
            .context("change pack length overflow")?;
        let value = self
            .bytes
            .get(self.offset..end)
            .context("truncated historical file change pack")?;
        self.offset = end;
        Ok(value)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn part(&mut self) -> Result<Vec<u8>> {
        let length = usize::try_from(self.u64()?)?;
        if length > self.bytes.len().saturating_sub(self.offset) {
            anyhow::bail!("invalid historical file change pack length");
        }
        Ok(self.take(length)?.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ingest_is_idempotent_and_retains_unreachable_known_commits() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap()
        };
        assert!(
            std::process::Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(repo.join("a.rs"), "fn a() {}\n").unwrap();
        run(&["add", "a.rs"]);
        assert!(run(&["commit", "-qm", "initial"]).status.success());
        let first = String::from_utf8(run(&["rev-parse", "HEAD"]).stdout)
            .unwrap()
            .trim()
            .to_owned();
        std::fs::write(repo.join("a.rs"), "fn b() {}\n").unwrap();
        run(&["commit", "-qam", "second"]);
        let second = String::from_utf8(run(&["rev-parse", "HEAD"]).stdout)
            .unwrap()
            .trim()
            .to_owned();
        let store = TursoHistoryStore::open(dir.path().join("history.db").to_str().unwrap())
            .await
            .unwrap();
        let snapshot = crate::git_adapter::read_snapshot(&repo).unwrap();
        store.ingest(&snapshot).await.unwrap();
        store.ingest(&snapshot).await.unwrap();
        let (known, reachable) = store.counts().await.unwrap();
        assert_eq!((known, reachable), (2, 2));
        assert_eq!(
            store
                .file_state(&CommitId::parse(first).unwrap(), "a.rs")
                .await
                .unwrap()
                .unwrap()
                .object_id
                .len(),
            40
        );
        run(&["update-ref", "-d", "refs/heads/master"]);
        run(&["update-ref", "refs/heads/other", &second]);
        let updated = crate::git_adapter::read_snapshot(&repo).unwrap();
        store.ingest(&updated).await.unwrap();
        assert_eq!(store.counts().await.unwrap(), (2, 2));
    }

    #[tokio::test]
    async fn blob_ast_lookup_filters_the_expected_parser_identity() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo-parser");
        std::fs::create_dir(&repo).unwrap();
        assert!(
            std::process::Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap()
        };
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        std::fs::write(repo.join("same.rs"), "fn same() {}\n").unwrap();
        git(&["add", "same.rs"]);
        assert!(git(&["commit", "-qm", "initial"]).status.success());
        let commit = CommitId::parse(
            String::from_utf8(git(&["rev-parse", "HEAD"]).stdout)
                .unwrap()
                .trim(),
        )
        .unwrap();
        let snapshot = crate::git_adapter::read_snapshot(&repo).unwrap();
        let store = TursoHistoryStore::open(dir.path().join("parser.cqdb").to_str().unwrap())
            .await
            .unwrap();
        store.ingest(&snapshot).await.unwrap();
        let state = store.file_state(&commit, "same.rs").await.unwrap().unwrap();
        store
            .persist_structural_asts(&[
                HistoricalAst {
                    commit: commit.clone(),
                    path: "same.rs".into(),
                    object_id: state.object_id.clone(),
                    structural_hash: [1; 32],
                    compressed_payload: vec![11],
                    source_bytes: 1,
                    node_count: 1,
                    parser_identity: "rust@grammar-a#structural".into(),
                },
                HistoricalAst {
                    commit: commit.clone(),
                    path: "same.rs".into(),
                    object_id: state.object_id,
                    structural_hash: [2; 32],
                    compressed_payload: vec![22],
                    source_bytes: 1,
                    node_count: 1,
                    parser_identity: "rust@grammar-b#structural".into(),
                },
            ])
            .await
            .unwrap();
        assert_eq!(
            store
                .historical_ast_for_parser(&commit, "same.rs", Some("rust@grammar-a#structural"))
                .await
                .unwrap()
                .unwrap()
                .structural_hash,
            [1; 32]
        );
        assert_eq!(
            store
                .historical_ast_for_parser(&commit, "same.rs", Some("rust@grammar-b#structural"))
                .await
                .unwrap()
                .unwrap()
                .structural_hash,
            [2; 32]
        );
    }
}
