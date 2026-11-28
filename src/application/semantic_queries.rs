//! Revision-filtered semantic retrieval use case.

use crate::{
    semantic_domain::{EmbeddingProfile, EmbeddingVector, SemanticRevision},
    semantic_storage::TursoSemanticStore,
    snapshot_storage::TursoSnapshotStore,
};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::BTreeSet;

const MAX_QUERY_DIMENSIONS: usize = 8_192;
const MAX_RESULTS: usize = 100;
const MAX_SEMANTIC_CANDIDATES: usize = 20_000;
const MAX_PLACEMENTS_PER_HIT: usize = 100;
const MAX_CHUNK_TEXT_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Serialize)]
pub struct SemanticSearchResult {
    pub revision: String,
    pub profile: SemanticProfileView,
    pub coverage: &'static str,
    pub candidates_scanned: usize,
    pub hits: Vec<SemanticHitView>,
    pub truncated: bool,
    pub retrieval: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct SemanticProfileView {
    pub provider: String,
    pub model: String,
    pub model_version: String,
    pub dimensions: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SemanticHitView {
    pub text: String,
    pub text_truncated: bool,
    pub score: f32,
    pub placements_truncated: bool,
    pub placements: Vec<SemanticPlacementView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SemanticPlacementView {
    pub revision: String,
    pub path: String,
    pub symbol: Option<String>,
    pub ast_selector: Option<String>,
    pub start_byte: u64,
    pub end_byte: u64,
}

#[derive(Debug, Clone)]
pub struct SemanticSearchQuery {
    pub revision: Option<String>,
    pub provider: String,
    pub model: String,
    pub model_version: String,
    pub query_vector: Vec<f32>,
    pub limit: usize,
}

/// Search embeddings already projected for a single exact revision.
/// Embedding generation remains the caller's responsibility and is not hidden
/// behind the deterministic structural library.
pub async fn search_semantic_revision(
    store: &TursoSemanticStore,
    snapshot: &TursoSnapshotStore,
    request: SemanticSearchQuery,
) -> Result<Option<SemanticSearchResult>> {
    if request.query_vector.is_empty() || request.query_vector.len() > MAX_QUERY_DIMENSIONS {
        bail!("query embedding dimensions must be between 1 and {MAX_QUERY_DIMENSIONS}");
    }
    let revision = match request.revision {
        Some(value) => value.to_owned(),
        None => {
            let Some((generation, _)) = snapshot.current_snapshot_identity().await? else {
                return Ok(None);
            };
            format!("worktree:{generation}")
        }
    };
    let revision = SemanticRevision::new(revision)?;
    let profile = EmbeddingProfile::new(
        request.provider,
        request.model,
        request.model_version,
        request.query_vector.len(),
    )?;
    let query = EmbeddingVector::new(request.query_vector, &profile)?;
    let coverage = store.revision_coverage(&profile, &revision).await?;
    let eligible_revisions = BTreeSet::from([revision.clone()]);
    let page = if coverage == "unavailable" || coverage == "pending" {
        crate::semantic_storage::SemanticSearchPage {
            hits: Vec::new(),
            candidates_scanned: 0,
            candidates_truncated: false,
        }
    } else {
        store
            .search_bounded(
                &profile,
                &query,
                &eligible_revisions,
                request.limit.clamp(1, MAX_RESULTS),
                MAX_SEMANTIC_CANDIDATES,
                MAX_PLACEMENTS_PER_HIT,
            )
            .await
            .context("searching semantic projection for the selected revision")?
    };
    let mut truncated = page.candidates_truncated;
    let mut result = SemanticSearchResult {
        revision: revision.as_str().to_owned(),
        profile: SemanticProfileView {
            provider: profile.provider().to_owned(),
            model: profile.model().to_owned(),
            model_version: profile.model_version().to_owned(),
            dimensions: profile.dimensions(),
        },
        coverage,
        candidates_scanned: page.candidates_scanned,
        hits: page
            .hits
            .into_iter()
            .map(|hit| {
                let (text, text_truncated) = truncate_utf8(hit.chunk.text(), MAX_CHUNK_TEXT_BYTES);
                truncated |= text_truncated || hit.placements_truncated;
                SemanticHitView {
                    text,
                    text_truncated,
                    score: hit.score,
                    placements_truncated: hit.placements_truncated,
                    placements: hit
                        .placements
                        .into_iter()
                        .map(|placement| SemanticPlacementView {
                            revision: placement.revision.as_str().to_owned(),
                            path: placement.path.as_str().to_owned(),
                            symbol: placement.symbol,
                            ast_selector: placement
                                .ast_selector
                                .map(|selector| selector.as_str().to_owned()),
                            start_byte: placement.start_byte,
                            end_byte: placement.end_byte,
                        })
                        .collect(),
                }
            })
            .collect(),
        truncated,
        retrieval: "bounded_exact_cosine_caller_supplied_embedding",
    };
    while serde_json::to_vec(&result)?.len() > MAX_RESPONSE_BYTES {
        let Some(last) = result.hits.pop() else {
            bail!("semantic search response metadata exceeds the 1 MiB response limit");
        };
        let _ = last;
        result.truncated = true;
    }
    Ok(Some(result))
}

fn truncate_utf8(value: &str, max_bytes: usize) -> (String, bool) {
    if value.len() <= max_bytes {
        return (value.to_owned(), false);
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    (value[..end].to_owned(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic_domain::{
        AstSelector, SemanticChunk, SemanticPath, SemanticPlacement, SemanticRecord,
    };

    #[tokio::test]
    async fn semantic_query_pins_revision_and_returns_traceable_bounded_hits() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("semantic.cqdb");
        let snapshot = TursoSnapshotStore::open(db_path.to_str().unwrap())
            .await
            .unwrap();
        let store = TursoSemanticStore::open(db_path.to_str().unwrap())
            .await
            .unwrap();
        let profile = EmbeddingProfile::new("local", "test-model", "v1", 2).unwrap();
        let revision = SemanticRevision::new("worktree:1").unwrap();
        let unavailable = search_semantic_revision(
            &store,
            &snapshot,
            SemanticSearchQuery {
                revision: Some("unknown-revision".into()),
                provider: "local".into(),
                model: "test-model".into(),
                model_version: "v1".into(),
                query_vector: vec![1.0, 0.0],
                limit: 10,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(unavailable.coverage, "unavailable");
        assert!(unavailable.hits.is_empty());
        let record = SemanticRecord {
            chunk: SemanticChunk::new("chunker-v1", "rust", "validates an access token").unwrap(),
            profile: profile.clone(),
            vector: EmbeddingVector::new(vec![1.0, 0.0], &profile).unwrap(),
            placements: BTreeSet::from([SemanticPlacement::new(
                revision.clone(),
                SemanticPath::new("src/auth.rs").unwrap(),
                Some("validate_token".into()),
                Some(AstSelector::new("function:validate_token").unwrap()),
                10,
                80,
            )
            .unwrap()]),
        };
        store.store(&record).await.unwrap();

        let result = search_semantic_revision(
            &store,
            &snapshot,
            SemanticSearchQuery {
                revision: Some("worktree:1".into()),
                provider: "local".into(),
                model: "test-model".into(),
                model_version: "v1".into(),
                query_vector: vec![1.0, 0.0],
                limit: 10,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.revision, "worktree:1");
        assert_eq!(result.coverage, "partial");
        assert_eq!(result.hits.len(), 1);
        assert_eq!(result.hits[0].score, 1.0);
        assert_eq!(result.hits[0].placements[0].path, "src/auth.rs");
        assert_eq!(
            result.hits[0].placements[0].symbol.as_deref(),
            Some("validate_token")
        );

        store
            .ensure_backfill(
                "complete-job",
                profile.id(),
                std::slice::from_ref(&revision),
            )
            .await
            .unwrap();
        store
            .complete_backfill_revision("complete-job", &revision, false)
            .await
            .unwrap();
        store
            .ensure_backfill("pending-job", profile.id(), std::slice::from_ref(&revision))
            .await
            .unwrap();
        let complete = search_semantic_revision(
            &store,
            &snapshot,
            SemanticSearchQuery {
                revision: Some("worktree:1".into()),
                provider: "local".into(),
                model: "test-model".into(),
                model_version: "v1".into(),
                query_vector: vec![1.0, 0.0],
                limit: 10,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(complete.coverage, "complete");
    }
}
