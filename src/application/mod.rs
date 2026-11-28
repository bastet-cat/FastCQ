//! Application use cases and ports.

/// Maximum serialized response size shared by public query projections.
pub(super) const MAX_RESPONSE_BYTES: usize = 1_048_576;

/// Stable application error categories. Adapters can attach backend details
/// without leaking database-specific errors into domain models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplicationError {
    InvalidInput(String),
    NotFound(String),
    Conflict(String),
    Storage(String),
    Git(String),
    Parse(String),
    Cancelled,
}

/// Identifies a published source state for queries and derived projections.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RevisionKey {
    pub repository_id: String,
    pub revision: String,
    pub generation: Option<u64>,
}

/// Repository data access belongs behind this application port.
pub trait RepositoryStore: Send + Sync {
    fn load_repository(
        &self,
        id: &str,
    ) -> Result<Option<crate::repository_domain::RepositoryIdentity>, ApplicationError>;
}

pub mod flow_queries;
pub mod historical_indexing;
pub mod history_queries;
pub mod impact_query;
pub mod indexing;
pub mod measurement;
pub mod query;
pub mod semantic_backfill;
pub mod semantic_queries;
pub mod structural_diff;
pub mod symbol_queries;
