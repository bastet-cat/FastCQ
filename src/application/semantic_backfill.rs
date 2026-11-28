//! Resumable historical semantic projection with a priority handoff to current state.
//!
//! The application service receives a source/embedding callback from its host.
//! It never reads Git or calls an embedding provider itself; returned records
//! must carry their revision provenance and are persisted idempotently.

use crate::{
    semantic_domain::{EmbeddingProfile, SemanticRecord, SemanticRevision},
    semantic_storage::{BackfillProgress, TursoSemanticStore},
};
use anyhow::{Context, Result, bail};
use std::future::Future;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackfillStatus {
    Complete,
    YieldedToCurrentIndexing,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RevisionProjection {
    /// Records may be empty when the revision has no eligible source chunks.
    pub records: Vec<SemanticRecord>,
    /// False means source was unavailable or disallowed. The revision is kept
    /// as partial coverage instead of pretending it was semantically indexed.
    pub source_available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackfillRun {
    pub status: BackfillStatus,
    pub progress: BackfillProgress,
}

/// Process historical revisions in deterministic batches. The current-state
/// priority callback is checked before each revision, so the caller can yield
/// promptly when a worktree reindex is requested, then resume this same job.
pub async fn backfill_semantic_history<F, Fut, P>(
    store: &TursoSemanticStore,
    job_id: &str,
    profile: EmbeddingProfile,
    revisions: &[SemanticRevision],
    batch_size: usize,
    current_priority: P,
    mut project_revision: F,
) -> Result<BackfillRun>
where
    F: FnMut(SemanticRevision, EmbeddingProfile) -> Fut,
    Fut: Future<Output = Result<RevisionProjection>>,
    P: Fn() -> bool,
{
    if batch_size == 0 {
        bail!("semantic backfill batch size must be greater than zero");
    }
    store
        .ensure_backfill(job_id, profile.id(), revisions)
        .await
        .context("initializing semantic history backfill")?;

    loop {
        let pending = store
            .pending_backfill_revisions(job_id, batch_size)
            .await
            .context("loading pending semantic revisions")?;
        if pending.is_empty() {
            return Ok(BackfillRun {
                status: BackfillStatus::Complete,
                progress: store.backfill_progress(job_id).await?,
            });
        }

        for revision in pending {
            if current_priority() {
                return Ok(BackfillRun {
                    status: BackfillStatus::YieldedToCurrentIndexing,
                    progress: store.backfill_progress(job_id).await?,
                });
            }
            let projected = project_revision(revision.clone(), profile.clone())
                .await
                .with_context(|| format!("projecting semantic revision {}", revision.as_str()))?;
            let mut partial = !projected.source_available;
            for record in &projected.records {
                record
                    .validate()
                    .context("validating semantic backfill record")?;
                if record.profile != profile {
                    bail!("semantic backfill record uses a different embedding profile");
                }
                if !record
                    .placements
                    .iter()
                    .any(|placement| placement.revision == revision)
                {
                    bail!("semantic backfill record does not reference its current revision");
                }
                store
                    .store(record)
                    .await
                    .context("persisting semantic backfill record")?;
            }
            // No records is legitimate for an empty eligible revision; source
            // availability distinguishes that case from missing historical text.
            if projected.records.is_empty() && !projected.source_available {
                partial = true;
            }
            store
                .complete_backfill_revision(job_id, &revision, partial)
                .await
                .context("checkpointing completed semantic revision")?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        semantic_domain::{EmbeddingVector, SemanticChunk, SemanticPath, SemanticPlacement},
        snapshot_domain::{IndexedFile, RelativePath, SnapshotCandidate},
        snapshot_storage::TursoSnapshotStore,
    };
    use std::collections::BTreeSet;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    fn profile() -> EmbeddingProfile {
        EmbeddingProfile::new("test", "model", "v1", 3).unwrap()
    }

    fn projected(revision: &SemanticRevision) -> RevisionProjection {
        let profile = profile();
        let chunk = SemanticChunk::new("chunk-v1", "rust", "fn current() {} ").unwrap();
        let placement = SemanticPlacement::new(
            revision.clone(),
            SemanticPath::new("src/lib.rs").unwrap(),
            Some("current".into()),
            None,
            0,
            16,
        )
        .unwrap();
        RevisionProjection {
            records: vec![SemanticRecord {
                chunk,
                profile: profile.clone(),
                vector: EmbeddingVector::new(vec![1.0, 0.1, 0.2], &profile).unwrap(),
                placements: BTreeSet::from([placement]),
            }],
            source_available: true,
        }
    }

    #[tokio::test]
    async fn yields_to_current_indexing_and_resumes_idempotently_without_moving_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("repo.cqdb");
        let snapshot = TursoSnapshotStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        snapshot
            .publish(
                None,
                &SnapshotCandidate {
                    generation: 1,
                    base_revision: "current-head".into(),
                    files: vec![IndexedFile {
                        path: RelativePath::parse("src/lib.rs").unwrap(),
                        source_hash: [1; 32],
                        structural_hash: [2; 32],
                        ast_payload: vec![1],
                        source_bytes: 1,
                        node_count: 1,
                        parser_identity: "rust/grammar".into(),
                    }],
                    excluded_paths: Vec::new(),
                    complete: true,
                },
            )
            .await
            .unwrap();
        let semantic = TursoSemanticStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        let revisions = vec![
            SemanticRevision::new("commit-a").unwrap(),
            SemanticRevision::new("commit-b").unwrap(),
        ];
        let priority = Arc::new(AtomicBool::new(false));
        let priority_for_callback = priority.clone();
        let first = backfill_semantic_history(
            &semantic,
            "job-1",
            profile(),
            &revisions,
            1,
            || priority.load(Ordering::SeqCst),
            move |revision, _profile| {
                priority_for_callback.store(true, Ordering::SeqCst);
                async move { Ok(projected(&revision)) }
            },
        )
        .await
        .unwrap();
        assert_eq!(first.status, BackfillStatus::YieldedToCurrentIndexing);
        assert_eq!(first.progress.completed_revisions, 1);
        assert_eq!(snapshot.current_generation().await.unwrap(), Some(1));

        drop(semantic);
        let semantic = TursoSemanticStore::open(path.to_str().unwrap())
            .await
            .unwrap();
        priority.store(false, Ordering::SeqCst);
        let second = backfill_semantic_history(
            &semantic,
            "job-1",
            profile(),
            &revisions,
            1,
            || priority.load(Ordering::SeqCst),
            |revision, _profile| async move { Ok(projected(&revision)) },
        )
        .await
        .unwrap();
        assert_eq!(second.status, BackfillStatus::Complete);
        assert_eq!(second.progress.completed_revisions, 2);
        assert_eq!(second.progress.partial_revisions, 0);
        assert_eq!(snapshot.current_generation().await.unwrap(), Some(1));
        let query = EmbeddingVector::new(vec![1.0, 0.0, 0.0], &profile()).unwrap();
        let hits = semantic
            .search(&profile(), &query, &revisions.iter().cloned().collect(), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "identical chunks should share an embedding");
        assert_eq!(
            hits[0].placements.len(),
            2,
            "placements remain revision-specific"
        );
    }

    #[tokio::test]
    async fn unavailable_revision_is_counted_as_partial_coverage() {
        let temp = tempfile::tempdir().unwrap();
        let semantic = TursoSemanticStore::open(temp.path().join("repo.cqdb").to_str().unwrap())
            .await
            .unwrap();
        let revisions = vec![SemanticRevision::new("commit-unavailable").unwrap()];
        let run = backfill_semantic_history(
            &semantic,
            "job-partial",
            profile(),
            &revisions,
            1,
            || false,
            |_revision, _profile| async {
                Ok(RevisionProjection {
                    records: Vec::new(),
                    source_available: false,
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(run.progress.completed_revisions, 1);
        assert_eq!(run.progress.partial_revisions, 1);
    }
}
