//! Turso persistence for deduplicated, revision-scoped symbol projections.

use anyhow::{Context, Result, anyhow, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use turso::{
    Builder, Connection, Value, params, params_from_iter,
    transaction::{Transaction, TransactionBehavior},
};

use crate::symbol_domain::{
    RelationKind, RelationResolution, RevisionSymbolIndex, SymbolDefinition, SymbolDefinitionInput,
    SymbolId, SymbolKind,
};

const MAX_REVISION_BYTES: usize = 128;
const MAX_PATH_BYTES: usize = 4_096;
const MAX_PARSER_IDENTITY_BYTES: usize = 512;
const MAX_NAME_BYTES: usize = 512;
const MAX_LANGUAGE_BYTES: usize = 128;
const MAX_EVIDENCE_BYTES: usize = 4_096;
const MAX_SCOPE_BYTES: usize = 16_384;
const MAX_SCOPE_ITEMS: usize = 256;
const MAX_SIGNATURE_BYTES: usize = 64 * 1024;
const MAX_PROJECTION_RECORDS: usize = 100_000;
const MAX_PROJECTION_BYTES: usize = 64 * 1024 * 1024;
const MAX_QUERY_RESULTS: usize = 10_000;
const PROJECTION_DOMAIN: &[u8] = b"FastCQ/symbol-projection/v2\0";
const LEGACY_PROJECTION_DOMAIN: &[u8] = b"FastCQ/symbol-projection/v1\0";
const CONTENT_DOMAIN: &[u8] = b"FastCQ/symbol-projection-content/v1\0";

#[derive(Debug, Clone)]
pub struct SymbolProjectionRef {
    pub path: String,
    pub structural_hash: [u8; 32],
    pub parser_identity: String,
    /// Exact source identity: BLAKE3 for worktree files, Git object ID for history.
    pub source_identity: String,
    /// `None` reuses an immutable object already in this database.
    pub index: Option<RevisionSymbolIndex>,
}

impl SymbolProjectionRef {
    pub fn new(
        path: impl Into<String>,
        structural_hash: [u8; 32],
        parser_identity: impl Into<String>,
        source_identity: impl Into<String>,
        index: RevisionSymbolIndex,
    ) -> Self {
        Self {
            path: path.into(),
            structural_hash,
            parser_identity: parser_identity.into(),
            source_identity: source_identity.into(),
            index: Some(index),
        }
    }

    pub fn reuse(identity: SymbolProjectionIdentity) -> Self {
        Self {
            path: identity.path,
            structural_hash: identity.structural_hash,
            parser_identity: identity.parser_identity,
            source_identity: identity.source_identity,
            index: None,
        }
    }

    pub fn projection_id(&self) -> [u8; 32] {
        if self.source_identity.is_empty() {
            legacy_projection_id(&self.path, &self.parser_identity, &self.structural_hash)
        } else {
            projection_id(
                &self.path,
                &self.parser_identity,
                &self.structural_hash,
                &self.source_identity,
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolProjectionIdentity {
    pub projection_id: [u8; 32],
    pub structural_hash: [u8; 32],
    pub parser_identity: String,
    pub source_identity: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSymbolDefinition {
    pub symbol_id: String,
    pub name: String,
    pub kind: SymbolKind,
    pub language: String,
    pub file: String,
    pub scope: Vec<String>,
    pub signature: Vec<u8>,
    pub start_byte: u64,
    pub end_byte: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSymbolRelation {
    pub from_symbol: String,
    pub to_symbol: Option<String>,
    pub target_name: String,
    pub kind: RelationKind,
    pub resolution: RelationResolution,
    pub file: String,
    pub start_byte: u64,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSymbolProjection {
    pub identity: SymbolProjectionIdentity,
    pub definitions: Vec<StoredSymbolDefinition>,
    pub relations: Vec<StoredSymbolRelation>,
    pub decoded_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectionBudgetExceeded {
    pub resource: &'static str,
}

impl fmt::Display for ProjectionBudgetExceeded {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "symbol projection exceeds the {} budget",
            self.resource
        )
    }
}

impl std::error::Error for ProjectionBudgetExceeded {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolHistoryEntry {
    pub revision_id: String,
    pub definition: StoredSymbolDefinition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedRows<T> {
    pub rows: Vec<T>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolRevisionCoverage {
    pub expected_files: u64,
    pub indexed_files: u64,
    pub complete: bool,
}

pub struct TursoSymbolStore {
    connection: Connection,
}

impl TursoSymbolStore {
    pub async fn open(path: &str) -> Result<Self> {
        let db = Builder::new_local(path)
            .build()
            .await
            .with_context(|| format!("opening symbol database at {path}"))?;
        let connection = db.connect().context("connecting to symbol database")?;
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 CREATE TABLE IF NOT EXISTS symbol_projection_objects (
                   projection_id BLOB PRIMARY KEY NOT NULL CHECK (length(projection_id) = 32),
                   structural_hash BLOB NOT NULL CHECK (length(structural_hash) = 32),
                   parser_identity TEXT NOT NULL CHECK (length(parser_identity) <= 512),
                   path TEXT NOT NULL CHECK (length(path) <= 4096),
                   content_hash BLOB NOT NULL CHECK (length(content_hash) = 32),
                   source_identity TEXT NOT NULL DEFAULT '' CHECK (length(source_identity) <= 256)
                 );
                 CREATE TABLE IF NOT EXISTS symbol_definitions (
                   projection_id BLOB NOT NULL REFERENCES symbol_projection_objects(projection_id) ON DELETE CASCADE,
                   symbol_id TEXT NOT NULL CHECK (length(symbol_id) = 64),
                   name TEXT NOT NULL CHECK (length(name) <= 512),
                   kind INTEGER NOT NULL,
                   language TEXT NOT NULL CHECK (length(language) <= 128),
                   scope BLOB NOT NULL CHECK (length(scope) <= 16384),
                   signature BLOB NOT NULL CHECK (length(signature) <= 65536),
                   start_byte INTEGER NOT NULL,
                   end_byte INTEGER NOT NULL,
                   PRIMARY KEY (projection_id, symbol_id)
                 );
                 CREATE TABLE IF NOT EXISTS symbol_relations (
                   projection_id BLOB NOT NULL REFERENCES symbol_projection_objects(projection_id) ON DELETE CASCADE,
                   from_symbol TEXT NOT NULL,
                   to_symbol TEXT,
                   target_name TEXT NOT NULL CHECK (length(target_name) <= 512),
                   kind INTEGER NOT NULL,
                   resolution INTEGER NOT NULL,
                   file TEXT NOT NULL CHECK (length(file) <= 4096),
                   start_byte INTEGER NOT NULL,
                   evidence TEXT NOT NULL CHECK (length(evidence) <= 4096),
                   PRIMARY KEY (projection_id, from_symbol, file, start_byte, kind, target_name)
                 );
                 CREATE TABLE IF NOT EXISTS symbol_revision_files (
                   revision_id TEXT NOT NULL CHECK (length(revision_id) <= 128),
                   path TEXT NOT NULL CHECK (length(path) <= 4096),
                   projection_id BLOB NOT NULL REFERENCES symbol_projection_objects(projection_id),
                   PRIMARY KEY (revision_id, path)
                 );
                 CREATE TABLE IF NOT EXISTS symbol_revision_coverage (
                   revision_id TEXT PRIMARY KEY NOT NULL CHECK (length(revision_id) <= 128),
                   expected_files INTEGER NOT NULL CHECK (expected_files >= 0),
                   indexed_files INTEGER NOT NULL CHECK (indexed_files >= 0 AND indexed_files <= expected_files),
                   complete INTEGER NOT NULL CHECK (complete IN (0, 1))
                 );
                 CREATE INDEX IF NOT EXISTS symbol_definitions_name_idx
                   ON symbol_definitions(name, projection_id, start_byte);
                 CREATE INDEX IF NOT EXISTS symbol_relations_target_idx
                   ON symbol_relations(target_name, projection_id, start_byte);",
            )
            .await
            .context("creating symbol projection schema")?;
        let mut columns = connection
            .query("PRAGMA table_info(symbol_projection_objects)", ())
            .await?;
        let mut has_source_identity = false;
        while let Some(row) = columns.next().await? {
            if row.get::<String>(1)? == "source_identity" {
                has_source_identity = true;
                break;
            }
        }
        if !has_source_identity {
            connection.execute_batch(
                "ALTER TABLE symbol_projection_objects ADD COLUMN source_identity TEXT NOT NULL DEFAULT '' CHECK (length(source_identity) <= 256)",
            ).await.context("migrating symbol projection source identity")?;
        }
        Ok(Self { connection })
    }

    /// Replaces all file mappings for the supplied revisions in one transaction.
    pub async fn persist_revisions(
        &self,
        revisions: &[(String, Vec<SymbolProjectionRef>)],
    ) -> Result<()> {
        let mut seen_revisions = BTreeSet::new();
        let mut objects = BTreeMap::<[u8; 32], (&SymbolProjectionRef, Option<[u8; 32]>)>::new();
        for (revision, projections) in revisions {
            validate_text(revision, MAX_REVISION_BYTES, "revision ID")?;
            if !seen_revisions.insert(revision) {
                bail!("duplicate revision ID in symbol batch");
            }
            let mut seen_paths = BTreeSet::new();
            for projection in projections {
                validate_projection_ref(projection)?;
                if !seen_paths.insert(&projection.path) {
                    bail!("duplicate path in symbol revision {}", revision);
                }
                let id = projection.projection_id();
                let content_hash = projection.index.as_ref().map(projection_content_hash);
                if let Some((existing, existing_hash)) = objects.get(&id) {
                    let identity_matches = same_identity(existing, projection);
                    let content_conflicts = (*existing_hash)
                        .zip(content_hash)
                        .is_some_and(|(left, right)| left != right);
                    let replace_with_index = existing_hash.is_none() && content_hash.is_some();
                    if !identity_matches || content_conflicts {
                        bail!("conflicting symbol projections use the same content identity");
                    }
                    if replace_with_index {
                        objects.insert(id, (projection, content_hash));
                    }
                } else {
                    objects.insert(id, (projection, content_hash));
                }
            }
        }

        let tx = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
            .await
            .context("beginning symbol revision publication")?;

        for (projection_id, (projection, content_hash)) in &objects {
            if let Some(index) = &projection.index {
                let content_hash = content_hash.expect("indexed projections have a content hash");
                let mut existing = tx
                    .query(
                        "SELECT structural_hash, parser_identity, path, source_identity, content_hash
                         FROM symbol_projection_objects WHERE projection_id = ?1",
                        [projection_id.as_slice()],
                    )
                    .await?;
                if let Some(row) = existing.next().await? {
                    let stored_hash: Vec<u8> = row.get(0)?;
                    let stored_parser: String = row.get(1)?;
                    let stored_path: String = row.get(2)?;
                    let stored_source_identity: String = row.get(3)?;
                    let stored_content_hash: Vec<u8> = row.get(4)?;
                    if stored_hash.as_slice() != projection.structural_hash
                        || stored_parser != projection.parser_identity
                        || stored_path != projection.path
                        || stored_source_identity != projection.source_identity
                        || stored_content_hash.as_slice() != content_hash
                    {
                        bail!("stored symbol projection metadata or content hash conflicts");
                    }
                } else {
                    tx.execute(
                        "INSERT INTO symbol_projection_objects
                         (projection_id, structural_hash, parser_identity, path, content_hash, source_identity)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            projection_id.as_slice(),
                            projection.structural_hash.as_slice(),
                            projection.parser_identity.as_str(),
                            projection.path.as_str(),
                            content_hash.as_slice(),
                            projection.source_identity.as_str()
                        ],
                    )
                    .await?;
                    persist_index_rows(&tx, projection_id, index).await?;
                }
            } else {
                let mut existing = tx
                    .query(
                        "SELECT structural_hash, parser_identity, path, source_identity
                         FROM symbol_projection_objects WHERE projection_id = ?1",
                        [projection_id.as_slice()],
                    )
                    .await?;
                let row = existing
                    .next()
                    .await?
                    .context("referenced symbol projection object does not exist")?;
                let stored_hash: Vec<u8> = row.get(0)?;
                let stored_parser: String = row.get(1)?;
                let stored_path: String = row.get(2)?;
                let stored_source_identity: String = row.get(3)?;
                if stored_hash.as_slice() != projection.structural_hash
                    || stored_parser != projection.parser_identity
                    || stored_path != projection.path
                    || stored_source_identity != projection.source_identity
                {
                    bail!("referenced symbol projection metadata conflicts");
                }
            }
        }

        for (revision, projections) in revisions {
            tx.execute(
                "DELETE FROM symbol_revision_files WHERE revision_id = ?1",
                [revision.as_str()],
            )
            .await?;
            for projection in projections {
                let projection_id = projection.projection_id();
                tx.execute(
                    "INSERT INTO symbol_revision_files(revision_id, path, projection_id)
                     VALUES (?1, ?2, ?3)",
                    params![
                        revision.as_str(),
                        projection.path.as_str(),
                        projection_id.as_slice()
                    ],
                )
                .await?;
            }
        }
        tx.commit()
            .await
            .context("committing symbol revision publication")?;
        Ok(())
    }

    pub async fn persist_revision(
        &self,
        revision_id: &str,
        projections: &[SymbolProjectionRef],
    ) -> Result<()> {
        self.persist_revisions(&[(revision_id.to_owned(), projections.to_vec())])
            .await
    }

    /// Records compact per-revision coverage metadata without storing a full
    /// commit-by-file matrix in the history database.
    pub async fn persist_revision_coverage(
        &self,
        coverage: &[(String, SymbolRevisionCoverage)],
    ) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
            .await
            .context("beginning symbol coverage publication")?;
        for (revision, item) in coverage {
            validate_text(revision, MAX_REVISION_BYTES, "revision ID")?;
            if item.indexed_files > item.expected_files
                || item.complete != (item.indexed_files == item.expected_files)
            {
                bail!("inconsistent symbol revision coverage for {revision}");
            }
            tx.execute(
                "INSERT INTO symbol_revision_coverage(revision_id, expected_files, indexed_files, complete)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(revision_id) DO UPDATE SET expected_files = excluded.expected_files,
                   indexed_files = excluded.indexed_files, complete = excluded.complete",
                params![revision.as_str(), item.expected_files as i64, item.indexed_files as i64, i64::from(item.complete)],
            ).await?;
        }
        tx.commit()
            .await
            .context("committing symbol coverage publication")?;
        Ok(())
    }

    pub async fn revision_coverage(
        &self,
        revision: &str,
    ) -> Result<Option<SymbolRevisionCoverage>> {
        validate_text(revision, MAX_REVISION_BYTES, "revision ID")?;
        let mut rows = self.connection.query(
            "SELECT expected_files, indexed_files, complete FROM symbol_revision_coverage WHERE revision_id = ?1",
            [revision],
        ).await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let expected_files = row.get::<i64>(0)?.max(0) as u64;
        let indexed_files = row.get::<i64>(1)?.max(0) as u64;
        let complete = row.get::<i64>(2)? != 0;
        if indexed_files > expected_files || complete != (indexed_files == expected_files) {
            bail!("stored symbol revision coverage is inconsistent");
        }
        Ok(Some(SymbolRevisionCoverage {
            expected_files,
            indexed_files,
            complete,
        }))
    }

    pub async fn projection_for_revision(
        &self,
        revision_id: &str,
        path: &str,
    ) -> Result<Option<SymbolProjectionIdentity>> {
        validate_text(revision_id, MAX_REVISION_BYTES, "revision ID")?;
        validate_text(path, MAX_PATH_BYTES, "path")?;
        let mut rows = self
            .connection
            .query(
                "SELECT o.projection_id, o.structural_hash, o.parser_identity, o.path, o.source_identity
                 FROM symbol_revision_files r
                 JOIN symbol_projection_objects o USING (projection_id)
                 WHERE r.revision_id = ?1 AND r.path = ?2",
                params![revision_id, path],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let identity = decode_identity(&row)?;
        validate_identity(&identity)?;
        Ok(Some(identity))
    }

    pub async fn projection_by_id(
        &self,
        projection_id: &[u8; 32],
    ) -> Result<Option<StoredSymbolProjection>> {
        self.projection_by_id_bounded(
            projection_id,
            MAX_PROJECTION_RECORDS,
            MAX_PROJECTION_RECORDS,
            MAX_PROJECTION_BYTES,
        )
        .await
    }

    /// Loads and verifies a projection only while it fits the supplied row
    /// and decoded-payload budgets. One decoded row may exceed the remaining
    /// byte budget by at most its schema-enforced field limits.
    pub async fn projection_by_id_bounded(
        &self,
        projection_id: &[u8; 32],
        max_definitions: usize,
        max_relations: usize,
        max_decoded_bytes: usize,
    ) -> Result<Option<StoredSymbolProjection>> {
        let mut rows = self
            .connection
            .query(
                "SELECT projection_id, structural_hash, parser_identity, path, source_identity, content_hash
                 FROM symbol_projection_objects WHERE projection_id = ?1",
                [projection_id.as_slice()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let identity = decode_identity(&row)?;
        validate_identity(&identity)?;
        let stored_content_hash: Vec<u8> = row.get(5)?;
        let stored_content_hash = array32(stored_content_hash, "symbol projection content hash")?;
        let (definitions, definition_bytes) = self
            .load_definitions(projection_id, max_definitions, max_decoded_bytes)
            .await?;
        let remaining_bytes = max_decoded_bytes.saturating_sub(definition_bytes);
        let (relations, relation_bytes) = self
            .load_relations(projection_id, max_relations, remaining_bytes)
            .await?;
        let decoded_bytes = definition_bytes.saturating_add(relation_bytes);
        let definition_ids = definitions
            .iter()
            .map(|definition| {
                let expected = SymbolDefinition::new(SymbolDefinitionInput {
                    name: definition.name.clone(),
                    kind: definition.kind,
                    language: definition.language.clone(),
                    file: definition.file.clone(),
                    scope: definition.scope.clone(),
                    signature: definition.signature.clone(),
                    start_byte: definition.start_byte,
                    end_byte: definition.end_byte,
                });
                if expected.id.as_str() != definition.symbol_id {
                    bail!("persisted symbol ID does not match its definition");
                }
                Ok(definition.symbol_id.as_str())
            })
            .collect::<Result<BTreeSet<_>>>()?;
        if definitions.iter().any(|item| item.file != identity.path)
            || relations.iter().any(|item| item.file != identity.path)
            || relations
                .iter()
                .any(|item| !definition_ids.contains(item.from_symbol.as_str()))
            || stored_projection_content_hash(&definitions, &relations) != stored_content_hash
        {
            bail!("stored symbol projection rows do not match their content hash or path");
        }
        Ok(Some(StoredSymbolProjection {
            identity,
            definitions,
            relations,
            decoded_bytes,
        }))
    }

    pub async fn revision_paths(
        &self,
        revision_id: &str,
        limit: usize,
    ) -> Result<BoundedRows<String>> {
        validate_text(revision_id, MAX_REVISION_BYTES, "revision ID")?;
        let limit = limit.clamp(1, MAX_QUERY_RESULTS);
        let mut rows = self
            .connection
            .query(
                "SELECT path FROM symbol_revision_files WHERE revision_id = ?1
                 ORDER BY path LIMIT ?2",
                params![revision_id, (limit + 1) as i64],
            )
            .await?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().await? {
            let path: String = row.get(0)?;
            validate_text(&path, MAX_PATH_BYTES, "path")?;
            result.push(path);
        }
        let truncated = result.len() > limit;
        result.truncate(limit);
        Ok(BoundedRows {
            rows: result,
            truncated,
        })
    }

    pub async fn definitions_by_name(
        &self,
        revision_id: &str,
        name: &str,
        limit: usize,
    ) -> Result<BoundedRows<StoredSymbolDefinition>> {
        validate_text(revision_id, MAX_REVISION_BYTES, "revision ID")?;
        validate_text(name, MAX_NAME_BYTES, "symbol name")?;
        let limit = limit.clamp(1, MAX_QUERY_RESULTS);
        let mut rows = self
            .connection
            .query(
                "SELECT d.symbol_id, d.name, d.kind, d.language, r.path, d.scope, d.signature,
                        d.start_byte, d.end_byte
                 FROM symbol_revision_files r
                 JOIN symbol_definitions d USING (projection_id)
                 WHERE r.revision_id = ?1 AND d.name = ?2
                 ORDER BY r.path, d.start_byte, d.symbol_id LIMIT ?3",
                params![revision_id, name, (limit + 1) as i64],
            )
            .await?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().await? {
            result.push(decode_definition(row)?);
        }
        let truncated = result.len() > limit;
        result.truncate(limit);
        Ok(BoundedRows {
            rows: result,
            truncated,
        })
    }

    pub async fn references_to_name(
        &self,
        revision_id: &str,
        name: &str,
        limit: usize,
    ) -> Result<BoundedRows<StoredSymbolRelation>> {
        validate_text(revision_id, MAX_REVISION_BYTES, "revision ID")?;
        validate_text(name, MAX_NAME_BYTES, "symbol name")?;
        let limit = limit.clamp(1, MAX_QUERY_RESULTS);
        let mut rows = self
            .connection
            .query(
                "SELECT q.from_symbol, q.to_symbol, q.target_name, q.kind, q.resolution,
                        q.file, q.start_byte, q.evidence
                 FROM symbol_revision_files r
                 JOIN symbol_relations q USING (projection_id)
                 WHERE r.revision_id = ?1 AND q.target_name = ?2
                 ORDER BY r.path, q.start_byte, q.from_symbol, q.kind LIMIT ?3",
                params![revision_id, name, (limit + 1) as i64],
            )
            .await?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().await? {
            result.push(decode_relation(row)?);
        }
        let truncated = result.len() > limit;
        result.truncate(limit);
        Ok(BoundedRows {
            rows: result,
            truncated,
        })
    }

    /// Returns exact-name definitions in the caller's revision order.
    pub async fn symbol_history(
        &self,
        ordered_revisions: &[String],
        name: &str,
        limit: usize,
    ) -> Result<BoundedRows<SymbolHistoryEntry>> {
        validate_text(name, MAX_NAME_BYTES, "symbol name")?;
        if ordered_revisions.is_empty() {
            return Ok(BoundedRows {
                rows: Vec::new(),
                truncated: false,
            });
        }
        if ordered_revisions.len() > 512 {
            bail!("symbol history accepts at most 512 revisions per query");
        }
        let mut unique = BTreeSet::new();
        for revision in ordered_revisions {
            validate_text(revision, MAX_REVISION_BYTES, "revision ID")?;
            if !unique.insert(revision) {
                bail!("symbol history revision list contains duplicates");
            }
        }
        let limit = limit.clamp(1, MAX_QUERY_RESULTS);
        let values = ordered_revisions
            .iter()
            .enumerate()
            .map(|(index, _)| format!("(?{}, {})", index + 1, index))
            .collect::<Vec<_>>()
            .join(",");
        let name_param = ordered_revisions.len() + 1;
        let limit_param = name_param + 1;
        let sql = format!(
            "WITH revision_order(revision_id, ordinal) AS (VALUES {values})
             SELECT r.revision_id, d.symbol_id, d.name, d.kind, d.language, rf.path,
                    d.scope, d.signature, d.start_byte, d.end_byte
             FROM revision_order r
             JOIN symbol_revision_files rf ON rf.revision_id = r.revision_id
             JOIN symbol_definitions d USING (projection_id)
             WHERE d.name = ?{name_param}
             ORDER BY r.ordinal, rf.path, d.start_byte, d.symbol_id LIMIT ?{limit_param}"
        );
        let mut params = ordered_revisions
            .iter()
            .cloned()
            .map(Value::Text)
            .collect::<Vec<_>>();
        params.push(Value::Text(name.to_owned()));
        params.push(Value::Integer((limit + 1) as i64));
        let mut rows = self.connection.query(sql, params_from_iter(params)).await?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().await? {
            let revision_id: String = row.get(0)?;
            validate_text(&revision_id, MAX_REVISION_BYTES, "revision ID")?;
            let definition = decode_definition_at(row, 1)?;
            result.push(SymbolHistoryEntry {
                revision_id,
                definition,
            });
        }
        let truncated = result.len() > limit;
        result.truncate(limit);
        Ok(BoundedRows {
            rows: result,
            truncated,
        })
    }

    async fn load_definitions(
        &self,
        projection_id: &[u8; 32],
        limit: usize,
        max_decoded_bytes: usize,
    ) -> Result<(Vec<StoredSymbolDefinition>, usize)> {
        let mut rows = self
            .connection
            .query(
                "SELECT symbol_id, name, kind, language, (SELECT path FROM symbol_projection_objects WHERE projection_id = ?1),
                        scope, signature, start_byte, end_byte
                 FROM symbol_definitions WHERE projection_id = ?1
                 ORDER BY symbol_id LIMIT ?2",
                params![projection_id.as_slice(), limit.saturating_add(1) as i64],
            )
            .await?;
        let mut result = Vec::new();
        let mut decoded_bytes = 0usize;
        while let Some(row) = rows.next().await? {
            if result.len() == limit {
                return Err(ProjectionBudgetExceeded {
                    resource: "definition",
                }
                .into());
            }
            let definition = decode_definition(row)?;
            let size = definition_decoded_bytes(&definition);
            if decoded_bytes.saturating_add(size) > max_decoded_bytes {
                return Err(ProjectionBudgetExceeded {
                    resource: "decoded byte",
                }
                .into());
            }
            decoded_bytes += size;
            result.push(definition);
        }
        Ok((result, decoded_bytes))
    }

    async fn load_relations(
        &self,
        projection_id: &[u8; 32],
        limit: usize,
        max_decoded_bytes: usize,
    ) -> Result<(Vec<StoredSymbolRelation>, usize)> {
        let mut rows = self
            .connection
            .query(
                "SELECT from_symbol, to_symbol, target_name, kind, resolution, file, start_byte, evidence
                 FROM symbol_relations WHERE projection_id = ?1
                 ORDER BY from_symbol, to_symbol, kind, file, start_byte LIMIT ?2",
                params![projection_id.as_slice(), limit.saturating_add(1) as i64],
            )
            .await?;
        let mut result = Vec::new();
        let mut decoded_bytes = 0usize;
        while let Some(row) = rows.next().await? {
            if result.len() == limit {
                return Err(ProjectionBudgetExceeded {
                    resource: "relation",
                }
                .into());
            }
            let relation = decode_relation(row)?;
            let size = relation_decoded_bytes(&relation);
            if decoded_bytes.saturating_add(size) > max_decoded_bytes {
                return Err(ProjectionBudgetExceeded {
                    resource: "decoded byte",
                }
                .into());
            }
            decoded_bytes += size;
            result.push(relation);
        }
        Ok((result, decoded_bytes))
    }
}

fn definition_decoded_bytes(definition: &StoredSymbolDefinition) -> usize {
    definition.symbol_id.len()
        + definition.name.len()
        + definition.language.len()
        + definition.file.len()
        + definition.signature.len()
        + definition.scope.iter().map(String::len).sum::<usize>()
}

fn relation_decoded_bytes(relation: &StoredSymbolRelation) -> usize {
    relation.from_symbol.len()
        + relation.to_symbol.as_ref().map_or(0, String::len)
        + relation.target_name.len()
        + relation.file.len()
        + relation.evidence.len()
}

pub fn projection_id(
    path: &str,
    parser_identity: &str,
    structural_hash: &[u8; 32],
    source_identity: &str,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(PROJECTION_DOMAIN);
    hash_part(&mut hasher, path.as_bytes());
    hash_part(&mut hasher, parser_identity.as_bytes());
    hash_part(&mut hasher, structural_hash);
    hash_part(&mut hasher, source_identity.as_bytes());
    *hasher.finalize().as_bytes()
}

fn legacy_projection_id(path: &str, parser_identity: &str, structural_hash: &[u8; 32]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(LEGACY_PROJECTION_DOMAIN);
    hash_part(&mut hasher, path.as_bytes());
    hash_part(&mut hasher, parser_identity.as_bytes());
    hash_part(&mut hasher, structural_hash);
    *hasher.finalize().as_bytes()
}

fn validate_projection_ref(projection: &SymbolProjectionRef) -> Result<()> {
    validate_text(&projection.path, MAX_PATH_BYTES, "path")?;
    validate_text(
        &projection.parser_identity,
        MAX_PARSER_IDENTITY_BYTES,
        "parser identity",
    )?;
    if !projection.source_identity.is_empty() {
        validate_text(&projection.source_identity, 256, "source identity")?;
    }
    if let Some(index) = &projection.index {
        if index.definitions().count() > MAX_PROJECTION_RECORDS
            || index.relations().len() > MAX_PROJECTION_RECORDS
        {
            bail!("symbol projection exceeds its record limit");
        }
        let definition_ids = index
            .definitions()
            .map(|definition| definition.id.as_str().to_owned())
            .collect::<BTreeSet<_>>();
        for definition in index.definitions() {
            validate_text(definition.id.as_str(), 64, "symbol ID")?;
            validate_text(&definition.name, MAX_NAME_BYTES, "symbol name")?;
            validate_text(&definition.language, MAX_LANGUAGE_BYTES, "language")?;
            validate_text(&definition.file, MAX_PATH_BYTES, "definition path")?;
            if definition.file != projection.path {
                bail!("symbol definition path does not match its projection path");
            }
            if definition.signature.len() > MAX_SIGNATURE_BYTES {
                bail!("symbol signature exceeds the byte limit");
            }
            if definition.start_byte > i64::MAX as u64 || definition.end_byte > i64::MAX as u64 {
                bail!("symbol definition byte range exceeds the database integer limit");
            }
            encode_scope(&definition.scope)?;
        }
        for relation in index.relations() {
            validate_text(&relation.target_name, MAX_NAME_BYTES, "relation target")?;
            validate_text(&relation.file, MAX_PATH_BYTES, "relation path")?;
            validate_text(&relation.evidence, MAX_EVIDENCE_BYTES, "relation evidence")?;
            if relation.file != projection.path {
                bail!("symbol relation path does not match its projection path");
            }
            if relation.start_byte > i64::MAX as u64 {
                bail!("symbol relation offset exceeds the database integer limit");
            }
            if !definition_ids.contains(relation.from_symbol.as_str()) {
                bail!("symbol relation source is absent from its projection");
            }
        }
    }
    Ok(())
}

fn same_identity(left: &SymbolProjectionRef, right: &SymbolProjectionRef) -> bool {
    left.path == right.path
        && left.parser_identity == right.parser_identity
        && left.structural_hash == right.structural_hash
        && left.source_identity == right.source_identity
}

async fn persist_index_rows(
    tx: &Transaction<'_>,
    projection_id: &[u8; 32],
    index: &RevisionSymbolIndex,
) -> Result<()> {
    for definition in index.definitions() {
        let scope = encode_scope(&definition.scope)?;
        tx.execute(
            "INSERT INTO symbol_definitions
             (projection_id, symbol_id, name, kind, language, scope, signature, start_byte, end_byte)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                projection_id.as_slice(),
                definition.id.as_str(),
                definition.name.as_str(),
                kind_code(definition.kind),
                definition.language.as_str(),
                scope.as_slice(),
                definition.signature.as_slice(),
                definition.start_byte as i64,
                definition.end_byte as i64
            ],
        )
        .await?;
    }
    for relation in index.relations() {
        tx.execute(
            "INSERT INTO symbol_relations
             (projection_id, from_symbol, to_symbol, target_name, kind, resolution, file, start_byte, evidence)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                projection_id.as_slice(),
                relation.from_symbol.as_str(),
                relation.to_symbol.as_ref().map(|id| id.as_str()),
                relation.target_name.as_str(),
                relation_kind_code(relation.kind),
                resolution_code(relation.resolution),
                relation.file.as_str(),
                relation.start_byte as i64,
                relation.evidence.as_str()
            ],
        )
        .await?;
    }
    Ok(())
}

fn projection_content_hash(index: &RevisionSymbolIndex) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CONTENT_DOMAIN);
    hasher.update(&(index.definitions().count() as u64).to_le_bytes());
    hasher.update(&(index.relations().len() as u64).to_le_bytes());
    for definition in index.definitions() {
        hasher.update(b"D");
        hash_part(&mut hasher, definition.id.as_str().as_bytes());
        hash_part(&mut hasher, definition.name.as_bytes());
        hasher.update(&[kind_code(definition.kind) as u8]);
        hash_part(&mut hasher, definition.language.as_bytes());
        hash_part(&mut hasher, definition.file.as_bytes());
        hasher.update(&(definition.scope.len() as u64).to_le_bytes());
        for item in &definition.scope {
            hash_part(&mut hasher, item.as_bytes());
        }
        hash_part(&mut hasher, &definition.signature);
        hasher.update(&definition.start_byte.to_le_bytes());
        hasher.update(&definition.end_byte.to_le_bytes());
    }
    for relation in index.relations() {
        hasher.update(b"R");
        hash_part(&mut hasher, relation.from_symbol.as_str().as_bytes());
        hash_part(
            &mut hasher,
            relation
                .to_symbol
                .as_ref()
                .map_or(&[][..], |id| id.as_str().as_bytes()),
        );
        hash_part(&mut hasher, relation.target_name.as_bytes());
        hasher.update(&[relation_kind_code(relation.kind) as u8]);
        hasher.update(&[resolution_code(relation.resolution) as u8]);
        hash_part(&mut hasher, relation.file.as_bytes());
        hasher.update(&relation.start_byte.to_le_bytes());
        hash_part(&mut hasher, relation.evidence.as_bytes());
    }
    *hasher.finalize().as_bytes()
}

fn stored_projection_content_hash(
    definitions: &[StoredSymbolDefinition],
    relations: &[StoredSymbolRelation],
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CONTENT_DOMAIN);
    hasher.update(&(definitions.len() as u64).to_le_bytes());
    hasher.update(&(relations.len() as u64).to_le_bytes());
    for definition in definitions {
        hasher.update(b"D");
        hash_part(&mut hasher, definition.symbol_id.as_bytes());
        hash_part(&mut hasher, definition.name.as_bytes());
        hasher.update(&[kind_code(definition.kind) as u8]);
        hash_part(&mut hasher, definition.language.as_bytes());
        hash_part(&mut hasher, definition.file.as_bytes());
        hasher.update(&(definition.scope.len() as u64).to_le_bytes());
        for item in &definition.scope {
            hash_part(&mut hasher, item.as_bytes());
        }
        hash_part(&mut hasher, &definition.signature);
        hasher.update(&definition.start_byte.to_le_bytes());
        hasher.update(&definition.end_byte.to_le_bytes());
    }
    for relation in relations {
        hasher.update(b"R");
        hash_part(&mut hasher, relation.from_symbol.as_bytes());
        hash_part(
            &mut hasher,
            relation.to_symbol.as_deref().unwrap_or("").as_bytes(),
        );
        hash_part(&mut hasher, relation.target_name.as_bytes());
        hasher.update(&[relation_kind_code(relation.kind) as u8]);
        hasher.update(&[resolution_code(relation.resolution) as u8]);
        hash_part(&mut hasher, relation.file.as_bytes());
        hasher.update(&relation.start_byte.to_le_bytes());
        hash_part(&mut hasher, relation.evidence.as_bytes());
    }
    *hasher.finalize().as_bytes()
}

fn hash_part(hasher: &mut blake3::Hasher, value: &[u8]) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value);
}

fn validate_identity(identity: &SymbolProjectionIdentity) -> Result<()> {
    validate_text(&identity.path, MAX_PATH_BYTES, "path")?;
    validate_text(
        &identity.parser_identity,
        MAX_PARSER_IDENTITY_BYTES,
        "parser identity",
    )?;
    if identity.source_identity.len() > 256 || identity.source_identity.contains('\0') {
        bail!("invalid projection source identity");
    }
    let expected = if identity.source_identity.is_empty() {
        legacy_projection_id(
            &identity.path,
            &identity.parser_identity,
            &identity.structural_hash,
        )
    } else {
        projection_id(
            &identity.path,
            &identity.parser_identity,
            &identity.structural_hash,
            &identity.source_identity,
        )
    };
    if expected != identity.projection_id {
        bail!("symbol projection ID does not match its metadata");
    }
    Ok(())
}

fn decode_identity(row: &turso::Row) -> Result<SymbolProjectionIdentity> {
    let projection_id: Vec<u8> = row.get(0)?;
    let structural_hash: Vec<u8> = row.get(1)?;
    let projection_id = array32(projection_id, "projection ID")?;
    let structural_hash = array32(structural_hash, "structural hash")?;
    let parser_identity: String = row.get(2)?;
    let path: String = row.get(3)?;
    let source_identity: String = row.get(4)?;
    Ok(SymbolProjectionIdentity {
        projection_id,
        structural_hash,
        parser_identity,
        path,
        source_identity,
    })
}

fn decode_definition(row: turso::Row) -> Result<StoredSymbolDefinition> {
    decode_definition_at(row, 0)
}

fn decode_definition_at(row: turso::Row, offset: usize) -> Result<StoredSymbolDefinition> {
    let symbol_id: String = row.get(offset)?;
    let name: String = row.get(offset + 1)?;
    let kind: i64 = row.get(offset + 2)?;
    let language: String = row.get(offset + 3)?;
    let file: String = row.get(offset + 4)?;
    let scope: Vec<u8> = row.get(offset + 5)?;
    let signature: Vec<u8> = row.get(offset + 6)?;
    let start_byte: i64 = row.get(offset + 7)?;
    let end_byte: i64 = row.get(offset + 8)?;
    validate_text(&symbol_id, 64, "symbol ID")?;
    validate_text(&name, MAX_NAME_BYTES, "symbol name")?;
    validate_text(&language, MAX_LANGUAGE_BYTES, "language")?;
    validate_text(&file, MAX_PATH_BYTES, "definition path")?;
    if signature.len() > MAX_SIGNATURE_BYTES || start_byte < 0 || end_byte < start_byte {
        bail!("invalid persisted symbol definition bounds");
    }
    Ok(StoredSymbolDefinition {
        symbol_id,
        name,
        kind: kind_from_code(kind)?,
        language,
        file,
        scope: decode_scope(&scope)?,
        signature,
        start_byte: start_byte as u64,
        end_byte: end_byte as u64,
    })
}

fn decode_relation(row: turso::Row) -> Result<StoredSymbolRelation> {
    let from_symbol: String = row.get(0)?;
    let to_symbol: Option<String> = row.get(1)?;
    let target_name: String = row.get(2)?;
    let kind: i64 = row.get(3)?;
    let resolution: i64 = row.get(4)?;
    let file: String = row.get(5)?;
    let start_byte: i64 = row.get(6)?;
    let evidence: String = row.get(7)?;
    validate_text(&from_symbol, 64, "relation source ID")?;
    if SymbolId::parse(from_symbol.clone()).is_none() {
        bail!("invalid persisted relation source symbol ID");
    }
    if let Some(to_symbol) = &to_symbol {
        validate_text(to_symbol, 64, "relation target ID")?;
        if SymbolId::parse(to_symbol.clone()).is_none() {
            bail!("invalid persisted relation target symbol ID");
        }
    }
    validate_text(&target_name, MAX_NAME_BYTES, "relation target")?;
    validate_text(&file, MAX_PATH_BYTES, "relation path")?;
    validate_text(&evidence, MAX_EVIDENCE_BYTES, "relation evidence")?;
    if start_byte < 0 {
        bail!("invalid persisted relation byte offset");
    }
    Ok(StoredSymbolRelation {
        from_symbol,
        to_symbol,
        target_name,
        kind: relation_kind_from_code(kind)?,
        resolution: resolution_from_code(resolution)?,
        file,
        start_byte: start_byte as u64,
        evidence,
    })
}

fn encode_scope(scope: &[String]) -> Result<Vec<u8>> {
    if scope.len() > MAX_SCOPE_ITEMS {
        bail!("symbol scope exceeds the item limit");
    }
    let mut result = Vec::new();
    result.extend_from_slice(&(scope.len() as u32).to_le_bytes());
    for item in scope {
        validate_text(item, MAX_SCOPE_BYTES, "scope item")?;
        let len = u32::try_from(item.len()).context("scope item exceeds binary format")?;
        result.extend_from_slice(&len.to_le_bytes());
        result.extend_from_slice(item.as_bytes());
        if result.len() > MAX_SCOPE_BYTES {
            bail!("encoded symbol scope exceeds the byte limit");
        }
    }
    Ok(result)
}

fn decode_scope(bytes: &[u8]) -> Result<Vec<String>> {
    if bytes.len() > MAX_SCOPE_BYTES || bytes.len() < 4 {
        bail!("invalid persisted symbol scope size");
    }
    let mut cursor = 0usize;
    let count = take_u32(bytes, &mut cursor)? as usize;
    if count > MAX_SCOPE_ITEMS {
        bail!("persisted symbol scope exceeds the item limit");
    }
    let mut result = Vec::with_capacity(count);
    for _ in 0..count {
        let len = take_u32(bytes, &mut cursor)? as usize;
        let end = cursor
            .checked_add(len)
            .context("symbol scope length overflow")?;
        let item = bytes
            .get(cursor..end)
            .context("truncated persisted symbol scope")?;
        result.push(std::str::from_utf8(item)?.to_owned());
        cursor = end;
    }
    if cursor != bytes.len() {
        bail!("trailing bytes in persisted symbol scope");
    }
    Ok(result)
}

fn take_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32> {
    let end = cursor
        .checked_add(4)
        .context("symbol scope offset overflow")?;
    let value = u32::from_le_bytes(
        bytes
            .get(*cursor..end)
            .context("truncated persisted symbol scope")?
            .try_into()
            .expect("validated four-byte slice"),
    );
    *cursor = end;
    Ok(value)
}

fn array32(bytes: Vec<u8>, field: &str) -> Result<[u8; 32]> {
    bytes
        .try_into()
        .map_err(|_| anyhow!("invalid persisted {field} length"))
}

fn validate_text(value: &str, max_bytes: usize, field: &str) -> Result<()> {
    if value.is_empty() || value.len() > max_bytes || value.contains('\0') {
        bail!("invalid {field} length or content");
    }
    Ok(())
}

fn kind_code(kind: SymbolKind) -> i64 {
    match kind {
        SymbolKind::Function => 0,
        SymbolKind::Method => 1,
        SymbolKind::Class => 2,
        SymbolKind::Type => 3,
        SymbolKind::Variable => 4,
        SymbolKind::Module => 5,
        SymbolKind::Unknown => 6,
    }
}

fn kind_from_code(value: i64) -> Result<SymbolKind> {
    match value {
        0 => Ok(SymbolKind::Function),
        1 => Ok(SymbolKind::Method),
        2 => Ok(SymbolKind::Class),
        3 => Ok(SymbolKind::Type),
        4 => Ok(SymbolKind::Variable),
        5 => Ok(SymbolKind::Module),
        6 => Ok(SymbolKind::Unknown),
        _ => bail!("invalid persisted symbol kind"),
    }
}

fn relation_kind_code(kind: RelationKind) -> i64 {
    match kind {
        RelationKind::Call => 0,
        RelationKind::Reference => 1,
        RelationKind::Import => 2,
        RelationKind::TypeUse => 3,
        RelationKind::ModuleDependency => 4,
    }
}

fn relation_kind_from_code(value: i64) -> Result<RelationKind> {
    match value {
        0 => Ok(RelationKind::Call),
        1 => Ok(RelationKind::Reference),
        2 => Ok(RelationKind::Import),
        3 => Ok(RelationKind::TypeUse),
        4 => Ok(RelationKind::ModuleDependency),
        _ => bail!("invalid persisted symbol relation kind"),
    }
}

fn resolution_code(resolution: RelationResolution) -> i64 {
    match resolution {
        RelationResolution::Resolved => 0,
        RelationResolution::SyntacticInference => 1,
    }
}

fn resolution_from_code(value: i64) -> Result<RelationResolution> {
    match value {
        0 => Ok(RelationResolution::Resolved),
        1 => Ok(RelationResolution::SyntacticInference),
        _ => bail!("invalid persisted symbol relation resolution"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbol_domain::{SymbolDefinitionInput, SymbolKind, SymbolRelation};
    use std::path::Path;

    fn index(path: &str) -> RevisionSymbolIndex {
        let definition = SymbolDefinition::new(SymbolDefinitionInput {
            name: "load_item".into(),
            kind: SymbolKind::Function,
            language: "rust".into(),
            file: path.into(),
            scope: vec!["crate".into(), "items".into()],
            signature: b"fn load_item(id: u64)".to_vec(),
            start_byte: 10,
            end_byte: 90,
        });
        let caller = SymbolDefinition::new(SymbolDefinitionInput {
            name: "caller".into(),
            kind: SymbolKind::Function,
            language: "rust".into(),
            file: path.into(),
            scope: vec!["crate".into()],
            signature: b"fn caller()".to_vec(),
            start_byte: 100,
            end_byte: 150,
        });
        let mut index = RevisionSymbolIndex::default();
        index.add_definition(definition.clone());
        index.add_definition(caller.clone());
        index.add_relation(SymbolRelation {
            from_symbol: caller.id,
            to_symbol: Some(definition.id.clone()),
            target_name: definition.name.clone(),
            kind: RelationKind::Call,
            resolution: RelationResolution::SyntacticInference,
            file: path.into(),
            start_byte: 120,
            evidence: "call expression".into(),
        });
        index
    }

    fn projection(path: &str) -> SymbolProjectionRef {
        SymbolProjectionRef::new(
            path,
            [7; 32],
            "rust@tree-sitter-rust-0.24#structural",
            "blake3:test-source",
            index(path),
        )
    }

    #[tokio::test]
    async fn persists_deduplicated_revision_objects_and_queries_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("symbols.cqdb");
        let store = TursoSymbolStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        let first = projection("src/item.rs");
        let reused = SymbolProjectionRef::reuse(SymbolProjectionIdentity {
            projection_id: first.projection_id(),
            structural_hash: first.structural_hash,
            parser_identity: first.parser_identity.clone(),
            source_identity: first.source_identity.clone(),
            path: first.path.clone(),
        });
        store
            .persist_revisions(&[
                ("commit-a".into(), vec![first.clone()]),
                ("commit-b".into(), vec![reused]),
            ])
            .await
            .unwrap();
        let identity = store
            .projection_for_revision("commit-b", "src/item.rs")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(identity.projection_id, first.projection_id());
        let object = store
            .projection_by_id(&identity.projection_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(object.definitions.len(), 2);
        assert_eq!(object.definitions[0].scope, ["crate", "items"]);
        assert_eq!(object.relations.len(), 1);
        assert!(
            store
                .projection_by_id_bounded(&identity.projection_id, 1, 10, 1_000_000)
                .await
                .is_err(),
            "bounded loading must reject projections over the aggregate definition budget"
        );
        assert!(
            store
                .projection_by_id_bounded(&identity.projection_id, 10, 10, 1)
                .await
                .is_err(),
            "bounded loading must reject projections over the decoded-byte budget"
        );

        let definitions = store
            .definitions_by_name("commit-b", "load_item", 10)
            .await
            .unwrap();
        assert_eq!(definitions.rows.len(), 1);
        let references = store
            .references_to_name("commit-b", "load_item", 10)
            .await
            .unwrap();
        assert_eq!(references.rows.len(), 1);
        assert_eq!(references.rows[0].kind, RelationKind::Call);
        let history = store
            .symbol_history(&["commit-a".into(), "commit-b".into()], "load_item", 10)
            .await
            .unwrap();
        assert_eq!(
            history
                .rows
                .iter()
                .map(|row| row.revision_id.as_str())
                .collect::<Vec<_>>(),
            ["commit-a", "commit-b"]
        );
        drop(store);

        let reopened = TursoSymbolStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        let again = reopened
            .definitions_by_name("commit-b", "load_item", 10)
            .await
            .unwrap();
        assert_eq!(again, definitions);
    }

    #[tokio::test]
    async fn replacing_revision_is_atomic_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("symbols.cqdb");
        let store = TursoSymbolStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        let projection = projection("src/item.rs");
        store
            .persist_revision("worktree:1", std::slice::from_ref(&projection))
            .await
            .unwrap();
        store
            .persist_revision("worktree:1", &[projection])
            .await
            .unwrap();
        assert_eq!(
            store
                .definitions_by_name("worktree:1", "load_item", 10)
                .await
                .unwrap()
                .rows
                .len(),
            1
        );
        store.persist_revision("worktree:1", &[]).await.unwrap();
        assert!(
            store
                .definitions_by_name("worktree:1", "load_item", 10)
                .await
                .unwrap()
                .rows
                .is_empty()
        );
        assert!(Path::new(&path).exists());
    }

    #[tokio::test]
    async fn conflicting_projection_metadata_rolls_back_revision_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let store = TursoSymbolStore::open(dir.path().join("symbols.cqdb").to_str().unwrap())
            .await
            .unwrap();
        let valid = projection("src/item.rs");
        store
            .persist_revision("commit-a", std::slice::from_ref(&valid))
            .await
            .unwrap();
        let conflicting = SymbolProjectionRef {
            path: valid.path.clone(),
            structural_hash: [8; 32],
            parser_identity: valid.parser_identity.clone(),
            source_identity: valid.source_identity.clone(),
            index: None,
        };
        assert!(
            store
                .persist_revision("commit-a", &[conflicting])
                .await
                .is_err()
        );
        assert_eq!(
            store
                .definitions_by_name("commit-a", "load_item", 10)
                .await
                .unwrap()
                .rows
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn legacy_projection_identity_can_be_reused_after_schema_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let database_path = dir.path().join("symbols.cqdb");
        let path = "src/item.rs";
        let parser = "rust@tree-sitter-rust-0.24#structural";
        let legacy =
            SymbolProjectionRef::new(path, [9; 32], parser, "", RevisionSymbolIndex::default());
        let content_hash = projection_content_hash(legacy.index.as_ref().unwrap());
        let legacy_db = Builder::new_local(database_path.to_str().unwrap())
            .build()
            .await
            .unwrap();
        let legacy_connection = legacy_db.connect().unwrap();
        legacy_connection
            .execute_batch(
                "CREATE TABLE symbol_projection_objects (
                   projection_id BLOB PRIMARY KEY NOT NULL CHECK (length(projection_id) = 32),
                   structural_hash BLOB NOT NULL CHECK (length(structural_hash) = 32),
                   parser_identity TEXT NOT NULL,
                   path TEXT NOT NULL,
                   content_hash BLOB NOT NULL CHECK (length(content_hash) = 32)
                 )",
            )
            .await
            .unwrap();
        legacy_connection
            .execute_batch(
                "CREATE TABLE symbol_revision_files (
                   revision_id TEXT NOT NULL,
                   path TEXT NOT NULL,
                   projection_id BLOB NOT NULL,
                   PRIMARY KEY (revision_id, path)
                 )",
            )
            .await
            .unwrap();
        legacy_connection
            .execute(
                "INSERT INTO symbol_projection_objects
                 (projection_id, structural_hash, parser_identity, path, content_hash)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    legacy.projection_id().as_slice(),
                    legacy.structural_hash.as_slice(),
                    legacy.parser_identity.as_str(),
                    legacy.path.as_str(),
                    content_hash.as_slice()
                ],
            )
            .await
            .unwrap();
        legacy_connection
            .execute(
                "INSERT INTO symbol_revision_files(revision_id, path, projection_id)
                 VALUES (?1, ?2, ?3)",
                params!["legacy-commit", path, legacy.projection_id().as_slice()],
            )
            .await
            .unwrap();
        drop(legacy_connection);
        drop(legacy_db);
        let store = TursoSymbolStore::open(database_path.to_str().unwrap())
            .await
            .unwrap();
        let identity = store
            .projection_for_revision("legacy-commit", path)
            .await
            .unwrap()
            .unwrap();
        assert!(identity.source_identity.is_empty());
        assert_eq!(identity.projection_id, legacy.projection_id());
        assert!(
            store
                .projection_by_id(&identity.projection_id)
                .await
                .unwrap()
                .is_some()
        );
        store
            .persist_revision("new-commit", &[SymbolProjectionRef::reuse(identity)])
            .await
            .unwrap();
        assert_eq!(
            store
                .definitions_by_name("new-commit", "load_item", 10)
                .await
                .unwrap()
                .rows
                .len(),
            0
        );
    }
}
