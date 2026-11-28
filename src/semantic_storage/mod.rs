//! Optional Turso projection for caller-generated semantic vectors.
//!
//! The adapter stores embeddings in the same local database file when opened
//! with its path. It never invokes an embedding provider.

use anyhow::{Context, Result, anyhow, bail};
use turso::{
    Builder, Connection, params,
    transaction::{Transaction, TransactionBehavior},
};

use crate::semantic_domain::{
    AstSelector, EmbeddingProfile, EmbeddingProfileId, EmbeddingVector, SemanticChunk,
    SemanticPath, SemanticPlacement, SemanticRecord, SemanticRevision, search_exact,
};

pub struct TursoSemanticStore {
    connection: Connection,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SemanticSearchPage {
    pub hits: Vec<crate::semantic_domain::SemanticHit>,
    pub candidates_scanned: usize,
    pub candidates_truncated: bool,
}

impl TursoSemanticStore {
    pub async fn open(path: &str) -> Result<Self> {
        let db = Builder::new_local(path)
            .build()
            .await
            .with_context(|| format!("opening semantic projection database at {path}"))?;
        let connection = db.connect().context("connecting to semantic projection")?;
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS semantic_profiles (
               profile_id BLOB PRIMARY KEY NOT NULL CHECK (length(profile_id) = 32),
               provider TEXT NOT NULL,
               model TEXT NOT NULL,
               model_version TEXT NOT NULL,
               dimensions INTEGER NOT NULL CHECK (dimensions > 0)
             );
             CREATE TABLE IF NOT EXISTS semantic_chunks (
               chunk_id BLOB PRIMARY KEY NOT NULL CHECK (length(chunk_id) = 32),
               chunking_version TEXT NOT NULL,
               language TEXT NOT NULL,
               text TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS semantic_embeddings (
               profile_id BLOB NOT NULL REFERENCES semantic_profiles(profile_id),
               chunk_id BLOB NOT NULL REFERENCES semantic_chunks(chunk_id),
               vector BLOB NOT NULL,
               PRIMARY KEY (profile_id, chunk_id)
             );
             CREATE TABLE IF NOT EXISTS semantic_placements (
               chunk_id BLOB NOT NULL REFERENCES semantic_chunks(chunk_id),
               revision TEXT NOT NULL,
               path TEXT NOT NULL,
               symbol TEXT NOT NULL DEFAULT '',
               ast_selector TEXT NOT NULL DEFAULT '',
               start_byte INTEGER NOT NULL,
               end_byte INTEGER NOT NULL,
               PRIMARY KEY (chunk_id, revision, path, start_byte, end_byte, symbol, ast_selector)
             );
             CREATE INDEX IF NOT EXISTS semantic_placements_revision_idx ON semantic_placements(revision, path);
             CREATE INDEX IF NOT EXISTS semantic_placements_symbol_idx ON semantic_placements(symbol);
             CREATE TABLE IF NOT EXISTS semantic_backfill_jobs (
               job_id TEXT PRIMARY KEY NOT NULL,
               profile_id BLOB NOT NULL CHECK (length(profile_id) = 32),
               created_at INTEGER NOT NULL DEFAULT (unixepoch())
             );
             CREATE TABLE IF NOT EXISTS semantic_backfill_revisions (
               job_id TEXT NOT NULL REFERENCES semantic_backfill_jobs(job_id) ON DELETE CASCADE,
               ordinal INTEGER NOT NULL,
               revision TEXT NOT NULL,
               state TEXT NOT NULL CHECK (state IN ('pending', 'complete', 'partial')),
               PRIMARY KEY (job_id, ordinal),
               UNIQUE (job_id, revision)
             );
             CREATE INDEX IF NOT EXISTS semantic_backfill_pending_idx ON semantic_backfill_revisions(job_id, state, ordinal);",
        ).await.context("creating semantic projection schema")?;
        Ok(Self { connection })
    }

    /// Create or verify an immutable, ordered revision manifest for a backfill.
    /// Reopening the same job is idempotent; reusing its id for another profile
    /// or revision list is rejected so a cursor cannot silently change meaning.
    pub async fn ensure_backfill(
        &self,
        job_id: &str,
        profile_id: &EmbeddingProfileId,
        revisions: &[SemanticRevision],
    ) -> Result<()> {
        if job_id.trim().is_empty() || job_id.trim() != job_id {
            bail!("backfill job id must be non-empty and canonical");
        }
        let tx =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate).await?;
        tx.execute(
            "INSERT INTO semantic_backfill_jobs(job_id, profile_id) VALUES (?1, ?2) ON CONFLICT(job_id) DO NOTHING",
            params![job_id, profile_id.as_bytes().as_slice()],
        ).await?;
        let mut rows = tx
            .query(
                "SELECT profile_id FROM semantic_backfill_jobs WHERE job_id = ?1",
                [job_id],
            )
            .await?;
        let existing_profile: Vec<u8> = rows
            .next()
            .await?
            .context("backfill job disappeared")?
            .get(0)?;
        if existing_profile.as_slice() != profile_id.as_bytes() {
            tx.rollback().await?;
            bail!("backfill job id is already bound to another embedding profile");
        }
        for (ordinal, revision) in revisions.iter().enumerate() {
            tx.execute(
                "INSERT INTO semantic_backfill_revisions(job_id, ordinal, revision, state) VALUES (?1, ?2, ?3, 'pending') ON CONFLICT(job_id, ordinal) DO NOTHING",
                params![job_id, ordinal as i64, revision.as_str()],
            ).await?;
        }
        let mut stored = tx.query(
            "SELECT ordinal, revision FROM semantic_backfill_revisions WHERE job_id = ?1 ORDER BY ordinal",
            [job_id],
        ).await?;
        let mut manifest = Vec::new();
        while let Some(row) = stored.next().await? {
            manifest.push((row.get::<i64>(0)? as usize, row.get::<String>(1)?));
        }
        let expected = revisions
            .iter()
            .enumerate()
            .map(|(i, revision)| (i, revision.as_str().to_owned()))
            .collect::<Vec<_>>();
        if manifest != expected {
            tx.rollback().await?;
            bail!("backfill job id is already bound to a different revision manifest");
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn pending_backfill_revisions(
        &self,
        job_id: &str,
        limit: usize,
    ) -> Result<Vec<SemanticRevision>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut rows = self.connection.query(
            "SELECT revision FROM semantic_backfill_revisions WHERE job_id = ?1 AND state = 'pending' ORDER BY ordinal LIMIT ?2",
            params![job_id, limit.min(i64::MAX as usize) as i64],
        ).await?;
        let mut revisions = Vec::new();
        while let Some(row) = rows.next().await? {
            revisions.push(SemanticRevision::new(row.get::<String>(0)?)?);
        }
        Ok(revisions)
    }

    /// Mark one revision complete only after its semantic records were stored.
    pub async fn complete_backfill_revision(
        &self,
        job_id: &str,
        revision: &SemanticRevision,
        partial: bool,
    ) -> Result<()> {
        let state = if partial { "partial" } else { "complete" };
        let changed = self.connection.execute(
            "UPDATE semantic_backfill_revisions SET state = ?3 WHERE job_id = ?1 AND revision = ?2 AND state = 'pending'",
            params![job_id, revision.as_str(), state],
        ).await?;
        if changed == 0 {
            let mut rows = self.connection.query(
                "SELECT state FROM semantic_backfill_revisions WHERE job_id = ?1 AND revision = ?2",
                params![job_id, revision.as_str()],
            ).await?;
            match rows.next().await? {
                Some(row) if row.get::<String>(0)? == state => Ok(()),
                _ => bail!("revision is not part of the backfill manifest"),
            }
        } else {
            Ok(())
        }
    }

    pub async fn backfill_progress(&self, job_id: &str) -> Result<BackfillProgress> {
        let mut rows = self.connection.query(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN state IN ('complete', 'partial') THEN 1 ELSE 0 END), 0), COALESCE(SUM(CASE WHEN state = 'partial' THEN 1 ELSE 0 END), 0) FROM semantic_backfill_revisions WHERE job_id = ?1",
            [job_id],
        ).await?;
        let row = rows
            .next()
            .await?
            .context("backfill job has no revision manifest")?;
        let total: i64 = row.get(0)?;
        let completed: i64 = row.get(1)?;
        let partial: i64 = row.get(2)?;
        Ok(BackfillProgress {
            total_revisions: total.max(0) as u64,
            completed_revisions: completed.max(0) as u64,
            partial_revisions: partial.max(0) as u64,
        })
    }

    /// Idempotently store one embedding and its traceable source placements.
    pub async fn store(&self, record: &SemanticRecord) -> Result<()> {
        record.validate()?;
        let profile_id = record.profile.id().as_bytes();
        let chunk_id = record.chunk.id().as_bytes();
        let vector = encode_vector(record.vector.values());
        let tx =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate).await?;
        tx.execute(
            "INSERT INTO semantic_profiles(profile_id, provider, model, model_version, dimensions)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(profile_id) DO NOTHING",
            params![
                profile_id.as_slice(),
                record.profile.provider(),
                record.profile.model(),
                record.profile.model_version(),
                record.profile.dimensions() as i64
            ],
        )
        .await?;
        tx.execute(
            "INSERT INTO semantic_chunks(chunk_id, chunking_version, language, text)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(chunk_id) DO NOTHING",
            params![
                chunk_id.as_slice(),
                record.chunk.chunking_version(),
                record.chunk.language(),
                record.chunk.text()
            ],
        )
        .await?;

        let mut existing_chunk = tx
            .query(
                "SELECT chunking_version, language, text FROM semantic_chunks WHERE chunk_id = ?1",
                [chunk_id.as_slice()],
            )
            .await?;
        if let Some(row) = existing_chunk.next().await? {
            let version: String = row.get(0)?;
            let language: String = row.get(1)?;
            let text: String = row.get(2)?;
            if version != record.chunk.chunking_version()
                || language != record.chunk.language()
                || text != record.chunk.text()
            {
                tx.rollback().await?;
                bail!("semantic chunk identity collision or inconsistent canonical input");
            }
        }

        tx.execute(
            "INSERT INTO semantic_embeddings(profile_id, chunk_id, vector)
             VALUES (?1, ?2, ?3) ON CONFLICT(profile_id, chunk_id) DO NOTHING",
            params![
                profile_id.as_slice(),
                chunk_id.as_slice(),
                vector.as_slice()
            ],
        )
        .await?;
        let mut existing_vector = tx
            .query(
                "SELECT vector FROM semantic_embeddings WHERE profile_id = ?1 AND chunk_id = ?2",
                params![profile_id.as_slice(), chunk_id.as_slice()],
            )
            .await?;
        if let Some(row) = existing_vector.next().await? {
            let bytes: Vec<u8> = row.get(0)?;
            if bytes != vector {
                tx.rollback().await?;
                bail!("embedding profile returned conflicting vectors for the same chunk");
            }
        }

        for placement in &record.placements {
            tx.execute(
                "INSERT INTO semantic_placements(chunk_id, revision, path, symbol, ast_selector, start_byte, end_byte)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT DO NOTHING",
                params![
                    chunk_id.as_slice(), placement.revision.as_str(), placement.path.as_str(),
                    placement.symbol.as_deref().unwrap_or(""), placement.ast_selector.as_ref().map(AstSelector::as_str).unwrap_or(""),
                    placement.start_byte as i64, placement.end_byte as i64,
                ],
            ).await?;
        }
        tx.commit()
            .await
            .context("committing semantic projection")?;
        Ok(())
    }

    /// Exact cosine ranking for a profile. All eligible placements are loaded
    /// before the domain applies `limit`, preventing revision leakage.
    pub async fn search(
        &self,
        profile: &EmbeddingProfile,
        query: &EmbeddingVector,
        eligible_revisions: &std::collections::BTreeSet<SemanticRevision>,
        limit: usize,
    ) -> Result<Vec<crate::semantic_domain::SemanticHit>> {
        Ok(self
            .search_bounded(
                profile,
                query,
                eligible_revisions,
                limit,
                usize::MAX,
                usize::MAX,
            )
            .await?
            .hits)
    }

    /// Exact cosine ranking over a bounded candidate set. Truncation is
    /// explicit because a limited scan cannot claim globally exact top-k.
    pub async fn search_bounded(
        &self,
        profile: &EmbeddingProfile,
        query: &EmbeddingVector,
        eligible_revisions: &std::collections::BTreeSet<SemanticRevision>,
        limit: usize,
        candidate_limit: usize,
        placement_limit: usize,
    ) -> Result<SemanticSearchPage> {
        if query.values().len() != profile.dimensions() {
            bail!("query dimension does not match embedding profile");
        }
        if limit == 0 || eligible_revisions.is_empty() {
            return Ok(SemanticSearchPage {
                hits: Vec::new(),
                candidates_scanned: 0,
                candidates_truncated: false,
            });
        }
        // Apply revision eligibility in SQL before decoding vectors or loading
        // text. Iterate revisions to keep the statement portable across the
        // embedded engines without constructing dynamic SQL parameter lists.
        let mut candidates = std::collections::BTreeMap::<Vec<u8>, SemanticRecord>::new();
        let mut candidates_truncated = false;
        'revisions: for revision in eligible_revisions {
            let remaining = candidate_limit.saturating_sub(candidates.len());
            if remaining == 0 {
                candidates_truncated = true;
                break;
            }
            let page_limit = remaining.saturating_add(1).min(i64::MAX as usize) as i64;
            let mut rows = self
                .connection
                .query(
                    "SELECT c.chunk_id, c.chunking_version, c.language, c.text, e.vector
                 FROM semantic_chunks c
                 JOIN semantic_embeddings e ON e.chunk_id = c.chunk_id
                 JOIN semantic_placements p ON p.chunk_id = c.chunk_id
                 WHERE e.profile_id = ?1 AND p.revision = ?2
                 GROUP BY c.chunk_id, c.chunking_version, c.language, c.text, e.vector
                 ORDER BY c.chunk_id LIMIT ?3",
                    params![
                        profile.id().as_bytes().as_slice(),
                        revision.as_str(),
                        page_limit
                    ],
                )
                .await?;
            while let Some(row) = rows.next().await? {
                let chunk_id: Vec<u8> = row.get(0)?;
                if candidates.contains_key(&chunk_id) {
                    continue;
                }
                if candidates.len() >= candidate_limit {
                    candidates_truncated = true;
                    break 'revisions;
                }
                let chunking_version: String = row.get(1)?;
                let language: String = row.get(2)?;
                let text: String = row.get(3)?;
                let vector: Vec<u8> = row.get(4)?;
                let chunk = SemanticChunk::new(chunking_version, language, text)?;
                if chunk.id().as_bytes().as_slice() != chunk_id.as_slice() {
                    bail!("stored semantic chunk failed identity verification");
                }
                let vector = EmbeddingVector::new(decode_vector(&vector)?, profile)?;
                candidates.insert(
                    chunk_id,
                    SemanticRecord {
                        chunk,
                        profile: profile.clone(),
                        vector,
                        placements: std::collections::BTreeSet::new(),
                    },
                );
            }
        }
        let mut records = Vec::with_capacity(candidates.len());
        let mut placements_truncated = std::collections::BTreeSet::new();
        for (chunk_id, mut record) in candidates {
            let (placements, truncated) = self
                .load_placements_for_revisions(&chunk_id, eligible_revisions, placement_limit)
                .await?;
            record.placements = placements;
            if truncated {
                placements_truncated.insert(chunk_id.clone());
            }
            records.push(record);
        }
        let candidates_scanned = records.len();
        let mut hits = search_exact(&records, profile, query, eligible_revisions, limit)?;
        for hit in &mut hits {
            hit.placements_truncated =
                placements_truncated.contains(hit.chunk.id().as_bytes().as_slice());
        }
        Ok(SemanticSearchPage {
            hits,
            candidates_scanned,
            candidates_truncated,
        })
    }

    async fn load_placements_for_revisions(
        &self,
        chunk_id: &[u8],
        revisions: &std::collections::BTreeSet<SemanticRevision>,
        limit: usize,
    ) -> Result<(std::collections::BTreeSet<SemanticPlacement>, bool)> {
        let mut placements = std::collections::BTreeSet::new();
        let mut truncated = false;
        let mut remaining = limit;
        for eligible_revision in revisions {
            let page_limit = remaining.saturating_add(1).min(i64::MAX as usize) as i64;
            let mut rows = self
                .connection
                .query(
                    "SELECT revision, path, symbol, ast_selector, start_byte, end_byte
                 FROM semantic_placements WHERE chunk_id = ?1 AND revision = ?2
                 ORDER BY path, start_byte, end_byte LIMIT ?3",
                    params![chunk_id, eligible_revision.as_str(), page_limit],
                )
                .await?;
            while let Some(row) = rows.next().await? {
                if remaining == 0 {
                    truncated = true;
                    break;
                }
                let revision: String = row.get(0)?;
                let path: String = row.get(1)?;
                let symbol: String = row.get(2)?;
                let selector: String = row.get(3)?;
                let start_byte: i64 = row.get(4)?;
                let end_byte: i64 = row.get(5)?;
                placements.insert(SemanticPlacement::new(
                    SemanticRevision::new(revision)?,
                    SemanticPath::new(path)?,
                    (!symbol.is_empty()).then_some(symbol),
                    (!selector.is_empty())
                        .then(|| AstSelector::new(selector))
                        .transpose()?,
                    start_byte.max(0) as u64,
                    end_byte.max(0) as u64,
                )?);
                remaining = remaining.saturating_sub(1);
            }
            if truncated {
                break;
            }
        }
        Ok((placements, truncated))
    }

    /// A completed backfill is the only source of complete semantic coverage.
    /// Ad-hoc records therefore remain explicitly partial.
    pub async fn revision_coverage(
        &self,
        profile: &EmbeddingProfile,
        revision: &SemanticRevision,
    ) -> Result<&'static str> {
        let mut rows = self
            .connection
            .query(
                "SELECT CASE
                   WHEN SUM(CASE WHEN r.state = 'complete' THEN 1 ELSE 0 END) > 0 THEN 'complete'
                   WHEN SUM(CASE WHEN r.state = 'partial' THEN 1 ELSE 0 END) > 0 THEN 'partial'
                   WHEN SUM(CASE WHEN r.state = 'pending' THEN 1 ELSE 0 END) > 0 THEN 'pending'
                   ELSE NULL
                 END
                 FROM semantic_backfill_revisions r
                 JOIN semantic_backfill_jobs j ON j.job_id = r.job_id
                 WHERE j.profile_id = ?1 AND r.revision = ?2",
                params![profile.id().as_bytes().as_slice(), revision.as_str()],
            )
            .await?;
        if let Some(row) = rows.next().await? {
            let state: Option<String> = row.get(0)?;
            if let Some(state) = state {
                return Ok(match state.as_str() {
                    "complete" => "complete",
                    "partial" => "partial",
                    _ => "pending",
                });
            }
        }
        let mut rows = self
            .connection
            .query(
                "SELECT COUNT(*) FROM semantic_placements p
                 JOIN semantic_embeddings e ON e.chunk_id = p.chunk_id
                 WHERE e.profile_id = ?1 AND p.revision = ?2",
                params![profile.id().as_bytes().as_slice(), revision.as_str()],
            )
            .await?;
        let count: i64 = rows
            .next()
            .await?
            .context("counting semantic revision placements")?
            .get(0)?;
        Ok(if count > 0 { "partial" } else { "unavailable" })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackfillProgress {
    pub total_revisions: u64,
    pub completed_revisions: u64,
    pub partial_revisions: u64,
}

fn encode_vector(vector: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vector.len() * 4);
    for value in vector {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn decode_vector(bytes: &[u8]) -> Result<Vec<f32>> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        bail!("invalid persisted embedding vector length");
    }
    let (parts, _) = bytes.as_chunks::<4>();
    parts
        .iter()
        .map(|part| {
            let value = f32::from_le_bytes(*part);
            if !value.is_finite() {
                return Err(anyhow!(
                    "persisted embedding vector contains non-finite value"
                ));
            }
            Ok(value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic_domain::{SemanticChunk, SemanticPath};
    use std::collections::BTreeSet;

    fn profile() -> EmbeddingProfile {
        EmbeddingProfile::new("test", "model", "v1", 3).unwrap()
    }

    fn placement(revision: &str, path: &str) -> SemanticPlacement {
        SemanticPlacement::new(
            SemanticRevision::new(revision).unwrap(),
            SemanticPath::new(path).unwrap(),
            Some("auth::validate".into()),
            Some(AstSelector::new("function:validate").unwrap()),
            5,
            50,
        )
        .unwrap()
    }

    fn record(revisions: &[&str]) -> SemanticRecord {
        let profile = profile();
        let vector = EmbeddingVector::new(vec![0.9, 0.1, 0.2], &profile).unwrap();
        SemanticRecord {
            chunk: SemanticChunk::new("chunk-v1", "rust", "fn validate_token() {}\n").unwrap(),
            profile,
            vector,
            placements: revisions
                .iter()
                .map(|revision| placement(revision, "src/auth.rs"))
                .collect(),
        }
    }

    #[tokio::test]
    async fn turso_round_trip_deduplicates_chunk_and_preserves_revision_placements() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("repo.cqdb");
        let store = TursoSemanticStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        let record = record(&["head-a", "head-b"]);
        store.store(&record).await.unwrap();
        store.store(&record).await.unwrap();
        let query = EmbeddingVector::new(vec![1.0, 0.0, 0.0], &record.profile).unwrap();
        let eligible = BTreeSet::from([SemanticRevision::new("head-b").unwrap()]);
        let hits = store
            .search(&record.profile, &query, &eligible, 5)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].placements.len(), 1);
        assert_eq!(hits[0].placements[0].revision.as_str(), "head-b");
    }

    #[tokio::test]
    async fn bounded_semantic_scan_marks_candidate_and_placement_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let store = TursoSemanticStore::open(dir.path().join("repo.cqdb").to_str().unwrap())
            .await
            .unwrap();
        let first = record(&["head"]);
        store.store(&first).await.unwrap();
        let mut second = record(&["head"]);
        second.chunk = SemanticChunk::new("chunk-v1", "rust", "fn authorize() {}\n").unwrap();
        second.placements = BTreeSet::from([
            placement("head", "src/one.rs"),
            placement("head", "src/two.rs"),
        ]);
        store.store(&second).await.unwrap();
        let query = EmbeddingVector::new(vec![1.0, 0.0, 0.0], &first.profile).unwrap();
        let page = store
            .search_bounded(
                &first.profile,
                &query,
                &BTreeSet::from([SemanticRevision::new("head").unwrap()]),
                10,
                1,
                1,
            )
            .await
            .unwrap();
        assert_eq!(page.candidates_scanned, 1);
        assert!(page.candidates_truncated);
        assert_eq!(page.hits.len(), 1);
        assert!(page.hits[0].placements_truncated);
    }

    #[tokio::test]
    async fn empty_revision_eligibility_returns_no_hits_without_calling_a_provider() {
        let dir = tempfile::tempdir().unwrap();
        let store = TursoSemanticStore::open(dir.path().join("repo.cqdb").to_str().unwrap())
            .await
            .unwrap();
        let record = record(&["head"]);
        store.store(&record).await.unwrap();
        let query = EmbeddingVector::new(vec![1.0, 0.0, 0.0], &record.profile).unwrap();
        assert!(
            store
                .search(&record.profile, &query, &BTreeSet::new(), 10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
