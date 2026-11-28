//! Immutable, complete snapshots of one indexed source state.
//!
//! Publication is a compare-and-swap state transition. Readers pin one
//! generation; writers may prepare another without mutating the visible one.

use std::{collections::BTreeSet, fmt};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RelativePath(String);

impl RelativePath {
    pub fn parse(value: impl Into<String>) -> Result<Self, SnapshotError> {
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
            return Err(SnapshotError::InvalidPath(value));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFile {
    pub path: RelativePath,
    pub source_hash: [u8; 32],
    pub structural_hash: [u8; 32],
    /// Canonical structural bytes, compressed by the application service.
    pub ast_payload: Vec<u8>,
    pub source_bytes: u64,
    pub node_count: u64,
    pub parser_identity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotCandidate {
    pub generation: u64,
    pub base_revision: String,
    pub files: Vec<IndexedFile>,
    pub excluded_paths: Vec<RelativePath>,
    pub complete: bool,
}

impl SnapshotCandidate {
    pub fn validate(&self) -> Result<(), SnapshotError> {
        if self.generation == 0
            || self.generation > i64::MAX as u64
            || self.base_revision.is_empty()
            || !self.complete
        {
            return Err(SnapshotError::IncompleteCandidate);
        }
        let mut paths = BTreeSet::new();
        for file in &self.files {
            if !paths.insert(&file.path) {
                return Err(SnapshotError::DuplicatePath(file.path.as_str().into()));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PublicationState {
    current: Option<SnapshotCandidate>,
}

impl PublicationState {
    pub fn current(&self) -> Option<&SnapshotCandidate> {
        self.current.as_ref()
    }

    /// Publishes only if the caller prepared from the currently visible base.
    pub fn publish(
        &mut self,
        expected_generation: Option<u64>,
        candidate: SnapshotCandidate,
    ) -> Result<(), SnapshotError> {
        candidate.validate()?;
        let actual = self.current.as_ref().map(|current| current.generation);
        if actual != expected_generation {
            return Err(SnapshotError::StaleCandidate {
                expected: expected_generation,
                actual,
            });
        }
        if let Some(actual) = actual
            && candidate.generation <= actual
        {
            return Err(SnapshotError::NonMonotonicGeneration {
                current: actual,
                candidate: candidate.generation,
            });
        }
        self.current = Some(candidate);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    InvalidPath(String),
    IncompleteCandidate,
    DuplicatePath(String),
    StaleCandidate {
        expected: Option<u64>,
        actual: Option<u64>,
    },
    NonMonotonicGeneration {
        current: u64,
        candidate: u64,
    },
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(path) => write!(f, "invalid repository-relative path: {path}"),
            Self::IncompleteCandidate => f.write_str("snapshot candidate is incomplete"),
            Self::DuplicatePath(path) => write!(f, "snapshot contains duplicate path: {path}"),
            Self::StaleCandidate { expected, actual } => {
                write!(
                    f,
                    "stale snapshot candidate (expected {expected:?}, current {actual:?})"
                )
            }
            Self::NonMonotonicGeneration { current, candidate } => write!(
                f,
                "snapshot generation {candidate} does not advance current generation {current}"
            ),
        }
    }
}

impl std::error::Error for SnapshotError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(generation: u64) -> SnapshotCandidate {
        SnapshotCandidate {
            generation,
            base_revision: format!("revision-{generation}"),
            files: vec![IndexedFile {
                path: RelativePath::parse("src/lib.rs").unwrap(),
                source_hash: [1; 32],
                structural_hash: [generation as u8; 32],
                ast_payload: vec![generation as u8],
                source_bytes: 10,
                node_count: 2,
                parser_identity: "rust/tree-sitter-rust-0.24".into(),
            }],
            excluded_paths: Vec::new(),
            complete: true,
        }
    }

    #[test]
    fn stale_publication_does_not_replace_the_current_generation() {
        let mut state = PublicationState::default();
        state.publish(None, candidate(1)).unwrap();
        assert!(matches!(
            state.publish(None, candidate(2)),
            Err(SnapshotError::StaleCandidate { .. })
        ));
        assert_eq!(state.current().unwrap().generation, 1);
    }

    #[test]
    fn complete_candidate_advances_only_from_the_expected_generation() {
        let mut state = PublicationState::default();
        state.publish(None, candidate(1)).unwrap();
        state.publish(Some(1), candidate(2)).unwrap();
        assert_eq!(state.current().unwrap().generation, 2);
    }

    #[test]
    fn rejects_traversal_paths_and_duplicate_files() {
        assert!(RelativePath::parse("../outside").is_err());
        let mut duplicate = candidate(1);
        duplicate.files.push(duplicate.files[0].clone());
        assert_eq!(
            duplicate.validate(),
            Err(SnapshotError::DuplicatePath("src/lib.rs".into()))
        );
    }
}
