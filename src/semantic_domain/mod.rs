//! Domain contracts for derived semantic retrieval.
//!
//! This module validates and ranks caller-supplied embeddings. It does not
//! generate vectors, call providers, or alter structural identities.

use std::{collections::BTreeSet, fmt};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EmbeddingProfileId([u8; 32]);

impl EmbeddingProfileId {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingProfile {
    provider: String,
    model: String,
    model_version: String,
    dimensions: usize,
    id: EmbeddingProfileId,
}

impl EmbeddingProfile {
    pub fn new(
        provider: impl Into<String>,
        model: impl Into<String>,
        model_version: impl Into<String>,
        dimensions: usize,
    ) -> Result<Self, SemanticError> {
        let provider = provider.into();
        let model = model.into();
        let model_version = model_version.into();
        if provider.is_empty() || model.is_empty() || model_version.is_empty() || dimensions == 0 {
            return Err(SemanticError::InvalidProfile);
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"fastcq.embedding-profile.v1\0");
        hash_part(&mut hasher, provider.as_bytes());
        hash_part(&mut hasher, model.as_bytes());
        hash_part(&mut hasher, model_version.as_bytes());
        hasher.update(&(dimensions as u64).to_le_bytes());
        let id = EmbeddingProfileId(*hasher.finalize().as_bytes());
        Ok(Self {
            provider,
            model,
            model_version,
            dimensions,
            id,
        })
    }

    pub fn id(&self) -> &EmbeddingProfileId {
        &self.id
    }
    pub fn provider(&self) -> &str {
        &self.provider
    }
    pub fn model(&self) -> &str {
        &self.model
    }
    pub fn model_version(&self) -> &str {
        &self.model_version
    }
    pub fn dimensions(&self) -> usize {
        self.dimensions
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemanticChunkId([u8; 32]);

impl SemanticChunkId {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticChunk {
    id: SemanticChunkId,
    chunking_version: String,
    language: String,
    text: String,
}

impl SemanticChunk {
    pub fn new(
        chunking_version: impl Into<String>,
        language: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<Self, SemanticError> {
        let chunking_version = chunking_version.into();
        let language = language.into();
        let text = text.into();
        if chunking_version.is_empty() || language.is_empty() || text.trim().is_empty() {
            return Err(SemanticError::InvalidChunk);
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"fastcq.semantic-chunk.v1\0");
        hash_part(&mut hasher, chunking_version.as_bytes());
        hash_part(&mut hasher, language.as_bytes());
        hash_part(&mut hasher, text.as_bytes());
        let id = SemanticChunkId(*hasher.finalize().as_bytes());
        Ok(Self {
            id,
            chunking_version,
            language,
            text,
        })
    }

    pub fn id(&self) -> &SemanticChunkId {
        &self.id
    }
    pub fn chunking_version(&self) -> &str {
        &self.chunking_version
    }
    pub fn language(&self) -> &str {
        &self.language
    }
    pub fn text(&self) -> &str {
        &self.text
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemanticRevision(String);

impl SemanticRevision {
    pub fn new(value: impl Into<String>) -> Result<Self, SemanticError> {
        let value = value.into();
        if value.trim().is_empty() || value.trim() != value {
            return Err(SemanticError::InvalidProvenance);
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemanticPath(String);

impl SemanticPath {
    pub fn new(value: impl Into<String>) -> Result<Self, SemanticError> {
        let value = value.into();
        let path = std::path::Path::new(&value);
        if value.is_empty()
            || path.is_absolute()
            || path.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir | std::path::Component::RootDir
                )
            })
        {
            return Err(SemanticError::InvalidProvenance);
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AstSelector(String);

impl AstSelector {
    pub fn new(value: impl Into<String>) -> Result<Self, SemanticError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(SemanticError::InvalidProvenance);
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemanticPlacement {
    pub revision: SemanticRevision,
    pub path: SemanticPath,
    pub symbol: Option<String>,
    pub ast_selector: Option<AstSelector>,
    pub start_byte: u64,
    pub end_byte: u64,
}

impl SemanticPlacement {
    pub fn new(
        revision: SemanticRevision,
        path: SemanticPath,
        symbol: Option<String>,
        ast_selector: Option<AstSelector>,
        start_byte: u64,
        end_byte: u64,
    ) -> Result<Self, SemanticError> {
        if end_byte < start_byte {
            return Err(SemanticError::InvalidProvenance);
        }
        Ok(Self {
            revision,
            path,
            symbol,
            ast_selector,
            start_byte,
            end_byte,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddingVector(Vec<f32>);

impl EmbeddingVector {
    pub fn new(values: Vec<f32>, profile: &EmbeddingProfile) -> Result<Self, SemanticError> {
        if values.len() != profile.dimensions() {
            return Err(SemanticError::DimensionMismatch);
        }
        if values.iter().any(|value| !value.is_finite()) {
            return Err(SemanticError::NonFiniteVector);
        }
        if values.iter().all(|value| *value == 0.0) {
            return Err(SemanticError::ZeroVector);
        }
        Ok(Self(values))
    }

    pub fn values(&self) -> &[f32] {
        &self.0
    }

    pub fn cosine_similarity(&self, other: &Self) -> Result<f32, SemanticError> {
        if self.0.len() != other.0.len() {
            return Err(SemanticError::DimensionMismatch);
        }
        let dot = self
            .0
            .iter()
            .zip(&other.0)
            .map(|(left, right)| left * right)
            .sum::<f32>();
        let left_norm = self.0.iter().map(|value| value * value).sum::<f32>().sqrt();
        let right_norm = other
            .0
            .iter()
            .map(|value| value * value)
            .sum::<f32>()
            .sqrt();
        let score = dot / (left_norm * right_norm);
        if !score.is_finite() {
            return Err(SemanticError::NonFiniteVector);
        }
        Ok(score.clamp(-1.0, 1.0))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SemanticRecord {
    pub chunk: SemanticChunk,
    pub profile: EmbeddingProfile,
    pub vector: EmbeddingVector,
    pub placements: BTreeSet<SemanticPlacement>,
}

impl SemanticRecord {
    pub fn validate(&self) -> Result<(), SemanticError> {
        EmbeddingVector::new(self.vector.values().to_vec(), &self.profile)?;
        if self.placements.is_empty() {
            return Err(SemanticError::MissingPlacement);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SemanticHit {
    pub chunk: SemanticChunk,
    pub score: f32,
    pub placements: Vec<SemanticPlacement>,
    pub placements_truncated: bool,
}

/// Exact cosine search. Revision eligibility is evaluated before truncating to
/// `limit`, preventing an ineligible newer/older placement from crowding out a
/// valid hit. A chunk is returned once with all eligible provenance locations.
pub fn search_exact(
    records: &[SemanticRecord],
    profile: &EmbeddingProfile,
    query: &EmbeddingVector,
    eligible_revisions: &BTreeSet<SemanticRevision>,
    limit: usize,
) -> Result<Vec<SemanticHit>, SemanticError> {
    if query.values().len() != profile.dimensions() {
        return Err(SemanticError::DimensionMismatch);
    }
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut hits = Vec::new();
    for record in records {
        if record.profile.id() != profile.id() {
            continue;
        }
        record.validate()?;
        let placements = record
            .placements
            .iter()
            .filter(|placement| eligible_revisions.contains(&placement.revision))
            .cloned()
            .collect::<Vec<_>>();
        if placements.is_empty() {
            continue;
        }
        hits.push(SemanticHit {
            chunk: record.chunk.clone(),
            score: query.cosine_similarity(&record.vector)?,
            placements,
            placements_truncated: false,
        });
    }
    hits.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.chunk.id().cmp(right.chunk.id()))
    });
    hits.truncate(limit);
    Ok(hits)
}

fn hash_part(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticError {
    InvalidProfile,
    InvalidChunk,
    InvalidProvenance,
    DimensionMismatch,
    NonFiniteVector,
    ZeroVector,
    MissingPlacement,
}

impl fmt::Display for SemanticError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidProfile => "embedding profile identity and dimensions must be valid",
            Self::InvalidChunk => "semantic chunks need nonempty text and chunking identity",
            Self::InvalidProvenance => "semantic placement provenance is invalid",
            Self::DimensionMismatch => "embedding dimension does not match its profile",
            Self::NonFiniteVector => "embedding vectors must contain only finite values",
            Self::ZeroVector => "zero vectors cannot be ranked with cosine similarity",
            Self::MissingPlacement => "semantic records require at least one source placement",
        })
    }
}
impl std::error::Error for SemanticError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(model: &str) -> EmbeddingProfile {
        EmbeddingProfile::new("provided-by-caller", model, "v1", 2).unwrap()
    }

    fn placement(revision: &str, path: &str) -> SemanticPlacement {
        SemanticPlacement::new(
            SemanticRevision::new(revision).unwrap(),
            SemanticPath::new(path).unwrap(),
            Some("auth::validate".into()),
            Some(AstSelector::new("function:validate").unwrap()),
            10,
            30,
        )
        .unwrap()
    }

    fn record(
        text: &str,
        model: &str,
        vector: Vec<f32>,
        placements: &[(&str, &str)],
    ) -> SemanticRecord {
        let profile = profile(model);
        SemanticRecord {
            chunk: SemanticChunk::new("chunk-v1", "rust", text).unwrap(),
            vector: EmbeddingVector::new(vector, &profile).unwrap(),
            profile,
            placements: placements
                .iter()
                .map(|(revision, path)| placement(revision, path))
                .collect(),
        }
    }

    #[test]
    fn content_identity_deduplicates_same_chunk_and_separates_chunking_version() {
        let left = SemanticChunk::new("chunk-v1", "rust", "fn validate() {}\n").unwrap();
        let same = SemanticChunk::new("chunk-v1", "rust", "fn validate() {}\n").unwrap();
        let changed = SemanticChunk::new("chunk-v2", "rust", "fn validate() {}\n").unwrap();
        assert_eq!(left.id(), same.id());
        assert_ne!(left.id(), changed.id());
    }

    #[test]
    fn profile_and_vector_dimensions_are_validated_and_profiles_are_isolated() {
        let first = profile("model-a");
        let second = profile("model-b");
        assert_ne!(first.id(), second.id());
        assert!(matches!(
            EmbeddingVector::new(vec![1.0], &first),
            Err(SemanticError::DimensionMismatch)
        ));
        assert!(matches!(
            EmbeddingVector::new(vec![f32::NAN, 0.0], &first),
            Err(SemanticError::NonFiniteVector)
        ));
        assert!(matches!(
            EmbeddingVector::new(vec![0.0, 0.0], &first),
            Err(SemanticError::ZeroVector)
        ));
    }

    #[test]
    fn exact_search_filters_revision_before_limit_and_returns_traceable_locations() {
        let query_profile = profile("model-a");
        let query = EmbeddingVector::new(vec![1.0, 0.0], &query_profile).unwrap();
        let records = vec![
            record(
                "wrong revision best",
                "model-a",
                vec![1.0, 0.0],
                &[("old", "src/old.rs")],
            ),
            record(
                "eligible second",
                "model-a",
                vec![0.8, 0.2],
                &[("head", "src/a.rs"), ("head", "src/b.rs")],
            ),
            record(
                "other model",
                "model-b",
                vec![1.0, 0.0],
                &[("head", "src/other.rs")],
            ),
        ];
        let eligible = BTreeSet::from([SemanticRevision::new("head").unwrap()]);
        let hits = search_exact(&records, &query_profile, &query, &eligible, 1).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].chunk.text(), "eligible second");
        assert_eq!(hits[0].placements.len(), 2);
        assert!(
            hits[0]
                .placements
                .iter()
                .all(|placement| placement.revision.as_str() == "head")
        );
    }

    #[test]
    fn records_require_placements_and_vectors_are_caller_supplied() {
        let profile = profile("externally-generated-model");
        let record = SemanticRecord {
            chunk: SemanticChunk::new("chunk-v1", "rust", "fn f() {} ").unwrap(),
            vector: EmbeddingVector::new(vec![1.0, 0.0], &profile).unwrap(),
            profile,
            placements: BTreeSet::new(),
        };
        assert_eq!(record.validate(), Err(SemanticError::MissingPlacement));
    }
}
