//! Stable, backend-independent API for embedding FastCQ in Rust applications.

use crate::{
    application::{
        historical_indexing::{HistoricalIndexRun, index_git_history_with_options},
        indexing::{
            IndexingOptions as InternalIndexingOptions, SqlDialect as InternalSqlDialect,
            index_worktree_measured_with_options,
        },
        query::{
            AstQueryResult, HistoricalAstQueryResult, StructuralSearchResult,
            SymbolSearchResult as InternalSymbolSearch, find_current_symbol, get_current_ast,
            get_current_subtree, get_historical_ast, search_current_structure,
            verify_current_snapshot,
        },
    },
    history_domain::CommitId,
    history_storage::TursoHistoryStore,
    repository_domain::{CheckoutPath, RemoteAlias, RepositoryId},
    repository_storage::{
        RepositoryIdentityStore, RepositoryRecord, TursoRepositoryStore, WorktreeRecord,
    },
    semantic_storage::TursoSemanticStore,
    snapshot_storage::TursoSnapshotStore,
};
use serde_json::Value;
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Configuration for opening one repository's structural database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastCqConfig {
    database_path: PathBuf,
    index_storage_root: PathBuf,
}

impl FastCqConfig {
    /// Creates a configuration for the database at `database_path`.
    #[must_use]
    pub fn new(database_path: impl Into<PathBuf>) -> Self {
        let database_path = database_path.into();
        let index_storage_root = database_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        Self {
            database_path,
            index_storage_root,
        }
    }

    /// Sets the root directory used by the embedding application for indexes.
    /// The watcher ignores filesystem events under this directory.
    #[must_use]
    pub fn with_index_storage_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.index_storage_root = root.into();
        self
    }

    /// Returns the database path selected by the embedding application.
    #[must_use]
    pub fn database_path(&self) -> &Path {
        &self.database_path
    }

    /// Returns the root directory used by the embedding application for indexes.
    #[must_use]
    pub fn index_storage_root(&self) -> &Path {
        &self.index_storage_root
    }
}

/// Broad, stable categories for failures returned by the public API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FastCqErrorKind {
    InvalidInput,
    NotFound,
    Storage,
    Git,
    Query,
    Indexing,
    Semantic,
    Other,
}

/// Error returned by a FastCQ operation without exposing backend error types.
#[derive(Debug)]
pub struct FastCqError {
    kind: FastCqErrorKind,
    operation: &'static str,
    message: String,
    source: Option<anyhow::Error>,
}

impl FastCqError {
    fn from_error(
        kind: FastCqErrorKind,
        operation: &'static str,
        error: impl fmt::Display,
    ) -> Self {
        Self {
            kind,
            operation,
            message: error.to_string(),
            source: None,
        }
    }

    fn from_source(
        kind: FastCqErrorKind,
        operation: &'static str,
        error: impl Into<anyhow::Error>,
    ) -> Self {
        let source = error.into();
        Self {
            kind,
            operation,
            message: source.to_string(),
            source: Some(source),
        }
    }

    /// Returns the stable category of the failure.
    #[must_use]
    pub fn kind(&self) -> FastCqErrorKind {
        self.kind
    }

    /// Returns the operation that failed.
    #[must_use]
    pub fn operation(&self) -> &'static str {
        self.operation
    }
}

impl fmt::Display for FastCqError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "FastCQ {} failed: {}",
            self.operation, self.message
        )
    }
}

impl std::error::Error for FastCqError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_ref().map(|source| source.root_cause())
    }
}

#[cfg(test)]
mod error_tests {
    use super::{FastCqError, FastCqErrorKind};
    use std::error::Error;

    #[test]
    fn propagated_errors_keep_their_source_chain() {
        let error = FastCqError::from_source(
            FastCqErrorKind::Storage,
            "open",
            std::io::Error::other("database unavailable"),
        );

        assert_eq!(
            error.source().map(ToString::to_string).as_deref(),
            Some("database unavailable")
        );
    }
}

/// Options for indexing a working tree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct IndexOptions {
    sql_dialect: SqlDialect,
    include_paths: Vec<String>,
    exclude_paths: Vec<String>,
}

impl IndexOptions {
    /// Selects the grammar used for `.sql` files.
    #[must_use]
    pub fn with_sql_dialect(mut self, dialect: SqlDialect) -> Self {
        self.sql_dialect = dialect;
        self
    }

    /// Includes one repository-relative path or directory prefix.
    #[must_use]
    pub fn include_path(mut self, path: impl Into<String>) -> Self {
        self.include_paths.push(path.into());
        self
    }

    /// Excludes one repository-relative path or directory prefix.
    #[must_use]
    pub fn exclude_path(mut self, path: impl Into<String>) -> Self {
        self.exclude_paths.push(path.into());
        self
    }

    fn into_internal(self) -> InternalIndexingOptions {
        InternalIndexingOptions {
            sql_dialect: match self.sql_dialect {
                SqlDialect::Base => InternalSqlDialect::Base,
                SqlDialect::PostgreSql => InternalSqlDialect::PostgreSql,
                SqlDialect::Sqlite => InternalSqlDialect::Sqlite,
            },
            include_paths: self.include_paths,
            exclude_paths: self.exclude_paths,
        }
    }
}

/// SQL grammar choice for files with a `.sql` extension.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum SqlDialect {
    #[default]
    Base,
    PostgreSql,
    Sqlite,
}

/// Summary of a successfully published working-tree generation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct IndexingSummary {
    pub generation: u64,
    pub revision: String,
    pub files_read: u64,
    pub files_parsed: u64,
    pub files_reused: u64,
    pub bytes_read: u64,
    pub elapsed_micros: u128,
}

/// One node in a normalized, selectively returned syntax tree.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AstNode {
    pub node_type: String,
    pub field: Option<String>,
    pub value: String,
    pub children: Vec<Self>,
}

/// AST response pinned to a published snapshot generation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AstDocument {
    pub generation: u64,
    pub structural_hash: String,
    pub source_bytes: u64,
    pub node_count: u64,
    pub ast: AstNode,
    pub truncated: bool,
}

/// Exact identifier matches from the current snapshot; matches are syntactic.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SymbolSearch {
    pub query: String,
    pub generation: u64,
    pub revision: String,
    pub matches: Vec<SymbolOccurrence>,
    pub truncated: bool,
    pub resolution: String,
}

/// One syntactic identifier occurrence in the indexed AST.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SymbolOccurrence {
    pub generation: u64,
    pub revision: String,
    pub path: String,
    pub node_ordinal: u64,
    pub node_type: String,
    pub resolution: String,
}

/// A subtree selected by its preorder ordinal within one published generation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubtreeDocument {
    pub generation: u64,
    pub revision: String,
    pub path: String,
    pub selector: u64,
    pub structural_hash: String,
    pub ast: AstNode,
    pub truncated: bool,
}

/// Bounded search results for exact syntax node-type matches.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StructuralMatches {
    pub generation: u64,
    pub revision: String,
    pub coverage: String,
    pub excluded_paths: usize,
    pub node_type: String,
    pub matches: Vec<StructuralMatch>,
    pub truncated: bool,
    pub truncation_reason: Option<String>,
    pub files_scanned: usize,
}

/// One exact syntax node-type match.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StructuralMatch {
    pub path: String,
    pub node_ordinal: u64,
    pub field: Option<String>,
    pub value: String,
}

/// Query for a previously indexed semantic embedding projection.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SemanticQuery {
    pub revision: Option<String>,
    pub provider: String,
    pub model: String,
    pub model_version: String,
    pub query_vector: Vec<f32>,
    pub limit: usize,
}

/// Results from an exact-revision semantic projection lookup.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SemanticResults {
    pub revision: String,
    pub provider: String,
    pub model: String,
    pub model_version: String,
    pub dimensions: usize,
    pub coverage: String,
    pub candidates_scanned: usize,
    pub hits: Vec<SemanticHit>,
    pub truncated: bool,
    pub retrieval: String,
}

/// One semantic match and its traceable placements.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SemanticHit {
    pub text: String,
    pub text_truncated: bool,
    pub score: f32,
    pub placements_truncated: bool,
    pub placements: Vec<SemanticPlacement>,
}

/// Source placement of one semantic chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SemanticPlacement {
    pub revision: String,
    pub path: String,
    pub symbol: Option<String>,
    pub ast_selector: Option<String>,
    pub start_byte: u64,
    pub end_byte: u64,
}

/// AST returned for an indexed historical commit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HistoricalAstDocument {
    pub commit: String,
    pub path: String,
    pub structural_hash: String,
    pub source_bytes: u64,
    pub node_count: u64,
    pub parser_identity: String,
    pub ast: AstNode,
    pub truncated: bool,
}

/// Symbol context with its owning revision and normalized AST fragments.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SymbolContext {
    pub generation: u64,
    pub revision: String,
    pub query: String,
    pub coverage: &'static str,
    pub excluded_paths: usize,
    pub resolution: &'static str,
    pub contexts: Vec<SymbolContextFragment>,
    pub token_budget: usize,
    pub budget_basis: &'static str,
    pub truncated: bool,
}

/// One enclosing declaration returned by a symbol-context query.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SymbolContextFragment {
    pub path: String,
    pub selector: u64,
    pub node_type: String,
    pub ast: AstNode,
}

/// Summary of repository history indexed from reachable Git refs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HistoricalIndexSummary {
    pub reachable_commits: usize,
    pub file_states: usize,
    pub parsed_blobs: usize,
    pub reused_blob_states: usize,
    pub excluded_files: usize,
    pub source_bytes: u64,
    pub symbol_projections: usize,
    pub elapsed_micros: u128,
}

/// Worktree information supplied when registering a local repository.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorktreeDescriptor {
    path: PathBuf,
    branch: Option<String>,
    head: Option<String>,
    dirty: bool,
}

impl WorktreeDescriptor {
    /// Creates a descriptor for a checkout path.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            branch: None,
            head: None,
            dirty: false,
        }
    }

    /// Adds observed Git state for this worktree.
    #[must_use]
    pub fn with_state(mut self, branch: Option<String>, head: Option<String>, dirty: bool) -> Self {
        self.branch = branch;
        self.head = head;
        self.dirty = dirty;
        self
    }

    fn into_record(self) -> Result<WorktreeRecord, FastCqError> {
        let path = self.path.to_str().ok_or_else(|| {
            FastCqError::from_error(
                FastCqErrorKind::InvalidInput,
                "worktree",
                "worktree path must be valid UTF-8",
            )
        })?;
        let path = CheckoutPath::new(path.to_owned()).map_err(|error| {
            FastCqError::from_source(FastCqErrorKind::InvalidInput, "worktree", error)
        })?;
        Ok(WorktreeRecord {
            path,
            branch: self.branch,
            head: self.head,
            dirty: self.dirty,
        })
    }
}

/// A repository's stable local identity, registered worktrees, and remote aliases.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepositoryInfo {
    pub id: String,
    pub worktrees: Vec<WorktreeInfo>,
    pub remotes: Vec<RemoteInfo>,
}

/// Persisted state for one local worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub dirty: bool,
}

/// Provider alias associated with a logical repository identity.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RemoteInfo {
    pub canonical: String,
    pub provider: String,
    pub owner: Option<String>,
    pub repository: String,
}

/// FastCQ database handle for one repository.
///
/// Construct this handle with [`FastCq::open`]. The database path and all
/// backend adapters remain private to the library.
pub struct FastCq {
    snapshots: Arc<TursoSnapshotStore>,
    history: TursoHistoryStore,
    semantics: tokio::sync::OnceCell<TursoSemanticStore>,
    repositories: TursoRepositoryStore,
    database_path: PathBuf,
    index_storage_root: PathBuf,
}

impl FastCq {
    /// Opens or creates a repository database.
    ///
    /// # Errors
    /// Returns a storage error if the path is not UTF-8 or the database cannot
    /// be opened.
    pub async fn open(config: FastCqConfig) -> Result<Self, FastCqError> {
        let Some(path) = config.database_path.to_str() else {
            return Err(FastCqError::from_error(
                FastCqErrorKind::InvalidInput,
                "open",
                "database path must be valid UTF-8",
            ));
        };
        let snapshots = TursoSnapshotStore::open(path)
            .await
            .map_err(|error| FastCqError::from_source(FastCqErrorKind::Storage, "open", error))?;
        let repositories = TursoRepositoryStore::open(path)
            .await
            .map_err(|error| FastCqError::from_source(FastCqErrorKind::Storage, "open", error))?;
        let history = TursoHistoryStore::open(path)
            .await
            .map_err(|error| FastCqError::from_source(FastCqErrorKind::Storage, "open", error))?;
        Ok(Self {
            snapshots: Arc::new(snapshots),
            history,
            semantics: tokio::sync::OnceCell::new(),
            repositories,
            database_path: config.database_path,
            index_storage_root: config.index_storage_root,
        })
    }

    /// Returns the selected database path.
    #[must_use]
    pub fn database_path(&self) -> &Path {
        &self.database_path
    }

    /// Returns the root directory used by the embedding application for indexes.
    #[must_use]
    pub fn index_storage_root(&self) -> &Path {
        &self.index_storage_root
    }

    /// Indexes and atomically publishes the supported files in a worktree.
    ///
    /// # Errors
    /// Returns an input, parsing, or storage error if the worktree cannot be
    /// read or the new generation cannot be published.
    pub async fn index_worktree(
        &self,
        repository_root: impl AsRef<Path>,
        revision: impl Into<String>,
    ) -> Result<IndexingSummary, FastCqError> {
        self.index_worktree_with_options(repository_root, revision, IndexOptions::default())
            .await
    }

    /// Indexes a worktree using explicit inclusion, exclusion, and SQL rules.
    ///
    /// # Errors
    /// Returns an input, parsing, or storage error if an option or file cannot
    /// be processed or publication fails.
    pub async fn index_worktree_with_options(
        &self,
        repository_root: impl AsRef<Path>,
        revision: impl Into<String>,
        options: IndexOptions,
    ) -> Result<IndexingSummary, FastCqError> {
        let run = index_worktree_measured_with_options(
            self.snapshots.as_ref(),
            repository_root,
            revision,
            options.into_internal(),
        )
        .await
        .map_err(|error| {
            FastCqError::from_source(FastCqErrorKind::Indexing, "index_worktree", error)
        })?;
        Ok(IndexingSummary {
            generation: run.candidate.generation,
            revision: run.candidate.base_revision,
            files_read: run.files_read,
            files_parsed: run.files_parsed,
            files_reused: run.files_reused,
            bytes_read: run.bytes_read,
            elapsed_micros: run.elapsed_micros,
        })
    }

    /// Starts the directory listener for this repository.
    ///
    /// The returned Tokio task is owned by the embedding application. Aborting
    /// it stops the listener; file changes are reconciled by the next run.
    ///
    /// # Panics
    /// Panics if called outside a Tokio runtime.
    pub fn watch_worktree(
        self: &Arc<Self>,
        repository_root: impl Into<PathBuf>,
        options: IndexOptions,
    ) -> tokio::task::JoinHandle<Result<(), FastCqError>> {
        let snapshots = Arc::clone(&self.snapshots);
        let index_storage_root = self.index_storage_root.clone();
        let repository_root = repository_root.into();
        tokio::spawn(async move {
            crate::application::indexing::watch_worktree_with_index_storage_root(
                snapshots,
                repository_root,
                index_storage_root,
                options.into_internal(),
            )
            .await
            .map_err(|error| {
                FastCqError::from_source(FastCqErrorKind::Indexing, "watch_worktree", error)
            })
        })
    }

    /// Finds exact identifier leaves in the current published snapshot.
    ///
    /// The search is syntactic and does not resolve scopes or overloads.
    ///
    /// # Errors
    /// Returns a query or storage error if the query is invalid or indexed AST
    /// data fails integrity validation.
    pub async fn find_symbol(
        &self,
        name: &str,
        limit: usize,
    ) -> Result<Option<SymbolSearch>, FastCqError> {
        find_current_symbol(self.snapshots.as_ref(), name, limit)
            .await
            .map_err(|error| FastCqError::from_source(FastCqErrorKind::Query, "find_symbol", error))
            .map(|result| result.map(symbol_search_from_result))
    }

    /// Returns a bounded AST from the current published generation.
    ///
    /// # Errors
    /// Returns a query or storage error if the stored AST fails integrity
    /// validation or cannot be decoded.
    pub async fn get_current_ast(
        &self,
        path: &Path,
        max_nodes: usize,
    ) -> Result<Option<AstDocument>, FastCqError> {
        let result = get_current_ast(self.snapshots.as_ref(), path, max_nodes)
            .await
            .map_err(|error| {
                FastCqError::from_source(FastCqErrorKind::Query, "get_current_ast", error)
            })?;
        result.map(convert_ast_result).transpose()
    }

    /// Returns a bounded AST for one commit indexed from reachable Git history.
    ///
    /// # Errors
    /// Returns an input, history, or storage error if the commit identifier is
    /// malformed or the historical payload cannot be verified.
    pub async fn get_historical_ast(
        &self,
        commit: &str,
        path: &str,
        max_nodes: usize,
    ) -> Result<Option<HistoricalAstDocument>, FastCqError> {
        let commit = CommitId::parse(commit.to_owned()).map_err(|error| {
            FastCqError::from_source(FastCqErrorKind::InvalidInput, "get_historical_ast", error)
        })?;
        get_historical_ast(&self.history, &commit, path, max_nodes)
            .await
            .map_err(|error| {
                FastCqError::from_source(FastCqErrorKind::Query, "get_historical_ast", error)
            })?
            .map(convert_historical_ast_result)
            .transpose()
    }

    /// Indexes all commits reachable from the repository's local Git refs.
    ///
    /// The operation is resumable and deduplicates previously indexed blobs.
    ///
    /// # Errors
    /// Returns an indexing error if the repository cannot be read or persisted.
    pub async fn index_git_history(
        &self,
        repository_root: impl AsRef<Path>,
        options: IndexOptions,
    ) -> Result<HistoricalIndexSummary, FastCqError> {
        let run =
            index_git_history_with_options(repository_root, &self.history, options.into_internal())
                .await
                .map_err(|error| {
                    FastCqError::from_source(FastCqErrorKind::Indexing, "index_git_history", error)
                })?;
        Ok(historical_summary(run))
    }

    /// Returns a selected subtree from the current generation by preorder ordinal.
    ///
    /// # Errors
    /// Returns a query error if persisted AST data fails integrity validation.
    pub async fn get_current_subtree(
        &self,
        path: &str,
        selector: u64,
        max_nodes: usize,
    ) -> Result<Option<SubtreeDocument>, FastCqError> {
        get_current_subtree(self.snapshots.as_ref(), path, selector, max_nodes)
            .await
            .map_err(|error| {
                FastCqError::from_source(FastCqErrorKind::Query, "get_current_subtree", error)
            })?
            .map(|result| {
                Ok(SubtreeDocument {
                    generation: result.generation,
                    revision: result.revision,
                    path: result.path,
                    selector: result.selector,
                    structural_hash: result.structural_hash,
                    ast: convert_node(result.ast)?,
                    truncated: result.truncated,
                })
            })
            .transpose()
    }

    /// Searches the current AST snapshot by exact syntax node type.
    ///
    /// # Errors
    /// Returns a query error for invalid input or corrupt persisted AST data.
    pub async fn search_structure(
        &self,
        node_type: &str,
        limit: usize,
    ) -> Result<Option<StructuralMatches>, FastCqError> {
        search_current_structure(self.snapshots.as_ref(), node_type, limit)
            .await
            .map_err(|error| {
                FastCqError::from_source(FastCqErrorKind::Query, "search_structure", error)
            })
            .map(|result| result.map(structural_matches_from_result))
    }

    /// Verifies the currently published generation and all indexed AST hashes.
    ///
    /// # Errors
    /// Returns a storage or query error if any persisted data fails validation.
    pub async fn verify_current(&self) -> Result<usize, FastCqError> {
        verify_current_snapshot(self.snapshots.as_ref())
            .await
            .map_err(|error| FastCqError::from_source(FastCqErrorKind::Storage, "verify", error))
    }

    /// Searches an already indexed semantic projection for one embedding profile.
    /// The embedding itself must be created by the caller.
    ///
    /// # Errors
    /// Returns a semantic or storage error for an invalid profile/vector or unreadable index.
    pub async fn search_semantic(
        &self,
        query: SemanticQuery,
    ) -> Result<Option<SemanticResults>, FastCqError> {
        let request = crate::application::semantic_queries::SemanticSearchQuery {
            revision: query.revision,
            provider: query.provider,
            model: query.model,
            model_version: query.model_version,
            query_vector: query.query_vector,
            limit: query.limit,
        };
        let semantics = self
            .semantics
            .get_or_try_init(|| async {
                let path = self.database_path.to_str().ok_or_else(|| {
                    FastCqError::from_error(
                        FastCqErrorKind::InvalidInput,
                        "search_semantic",
                        "database path must be valid UTF-8",
                    )
                })?;
                TursoSemanticStore::open(path).await.map_err(|error| {
                    FastCqError::from_source(FastCqErrorKind::Storage, "search_semantic", error)
                })
            })
            .await?;
        crate::application::semantic_queries::search_semantic_revision(
            semantics,
            self.snapshots.as_ref(),
            request,
        )
        .await
        .map_err(|error| {
            FastCqError::from_source(FastCqErrorKind::Semantic, "search_semantic", error)
        })
        .map(|result| result.map(semantic_results_from_result))
    }

    /// Creates and persists a local identity before a provider remote exists.
    ///
    /// # Errors
    /// Returns an input or storage error if the worktree cannot be represented
    /// or persisted.
    pub async fn create_local_repository(
        &self,
        worktree: WorktreeDescriptor,
    ) -> Result<RepositoryInfo, FastCqError> {
        let worktree = worktree.into_record()?;
        let id = RepositoryId::generate_local();
        self.repositories.register(&id).await.map_err(|error| {
            FastCqError::from_source(FastCqErrorKind::Storage, "create_repository", error)
        })?;
        self.repositories
            .register_worktree(&id, &worktree)
            .await
            .map_err(|error| {
                FastCqError::from_source(FastCqErrorKind::Storage, "create_repository", error)
            })?;
        self.repository_info(id.as_str()).await?.ok_or_else(|| {
            FastCqError::from_error(
                FastCqErrorKind::Storage,
                "create_repository",
                "registered repository disappeared",
            )
        })
    }

    /// Associates a provider remote with an existing local identity.
    ///
    /// A matching URL never merges distinct repository identities.
    ///
    /// # Errors
    /// Returns an input error for invalid identifiers or remotes, or a storage
    /// error if the alias cannot be persisted.
    pub async fn associate_remote(
        &self,
        repository_id: &str,
        remote_url: &str,
    ) -> Result<RepositoryInfo, FastCqError> {
        let id = RepositoryId::new(repository_id.to_owned()).map_err(|error| {
            FastCqError::from_source(FastCqErrorKind::InvalidInput, "associate_remote", error)
        })?;
        self.repositories
            .associate_remote(&id, remote_url)
            .await
            .map_err(|error| {
                FastCqError::from_source(FastCqErrorKind::InvalidInput, "associate_remote", error)
            })?;
        self.repository_info(repository_id).await?.ok_or_else(|| {
            FastCqError::from_error(
                FastCqErrorKind::Storage,
                "associate_remote",
                "registered repository disappeared",
            )
        })
    }

    /// Adds a distinct worktree to an already registered repository identity.
    ///
    /// # Errors
    /// Returns an input, not-found, or storage error when the identity or
    /// worktree cannot be resolved or persisted.
    pub async fn register_worktree(
        &self,
        repository_id: &str,
        worktree: WorktreeDescriptor,
    ) -> Result<RepositoryInfo, FastCqError> {
        let id = RepositoryId::new(repository_id.to_owned()).map_err(|error| {
            FastCqError::from_source(FastCqErrorKind::InvalidInput, "register_worktree", error)
        })?;
        if self.repository_info(repository_id).await?.is_none() {
            return Err(FastCqError::from_error(
                FastCqErrorKind::NotFound,
                "register_worktree",
                "repository identity is not registered",
            ));
        }
        let worktree = worktree.into_record()?;
        self.repositories
            .register_worktree(&id, &worktree)
            .await
            .map_err(|error| {
                FastCqError::from_source(FastCqErrorKind::Storage, "register_worktree", error)
            })?;
        self.repository_info(repository_id).await?.ok_or_else(|| {
            FastCqError::from_error(
                FastCqErrorKind::Storage,
                "register_worktree",
                "registered repository disappeared",
            )
        })
    }

    /// Reconnects a moved checkout after the caller identifies its repository.
    ///
    /// The remote URL is never used as identity evidence.
    ///
    /// # Errors
    /// Returns an input or storage error if the identity or worktree path is
    /// invalid or the update cannot be committed.
    pub async fn reconnect_worktree(
        &self,
        repository_id: &str,
        previous_path: Option<&Path>,
        worktree: WorktreeDescriptor,
    ) -> Result<RepositoryInfo, FastCqError> {
        let id = RepositoryId::new(repository_id.to_owned()).map_err(|error| {
            FastCqError::from_source(FastCqErrorKind::InvalidInput, "reconnect_worktree", error)
        })?;
        let worktree = worktree.into_record()?;
        let previous = previous_path
            .map(|path| {
                let path = path.to_str().ok_or_else(|| {
                    FastCqError::from_error(
                        FastCqErrorKind::InvalidInput,
                        "reconnect_worktree",
                        "previous worktree path must be valid UTF-8",
                    )
                })?;
                CheckoutPath::new(path.to_owned()).map_err(|error| {
                    FastCqError::from_source(
                        FastCqErrorKind::InvalidInput,
                        "reconnect_worktree",
                        error,
                    )
                })
            })
            .transpose()?;
        self.repositories
            .reconnect_worktree(&id, previous.as_ref(), &worktree)
            .await
            .map_err(|error| {
                FastCqError::from_error(FastCqErrorKind::Storage, "reconnect_worktree", error)
            })?;
        self.repository_info(repository_id).await?.ok_or_else(|| {
            FastCqError::from_error(
                FastCqErrorKind::Storage,
                "reconnect_worktree",
                "registered repository disappeared",
            )
        })
    }

    /// Loads a persisted identity and its worktree and remote aliases.
    ///
    /// # Errors
    /// Returns an input error for a malformed identifier or a storage error if
    /// the identity cannot be read.
    pub async fn repository_info(
        &self,
        repository_id: &str,
    ) -> Result<Option<RepositoryInfo>, FastCqError> {
        let id = RepositoryId::new(repository_id.to_owned()).map_err(|error| {
            FastCqError::from_source(FastCqErrorKind::InvalidInput, "repository_info", error)
        })?;
        self.repositories
            .load(&id)
            .await
            .map_err(|error| {
                FastCqError::from_source(FastCqErrorKind::Storage, "repository_info", error)
            })
            .map(|record| record.map(repository_info_from_record))
    }
}

fn repository_info_from_record(record: RepositoryRecord) -> RepositoryInfo {
    RepositoryInfo {
        id: record.id.to_string(),
        worktrees: record
            .worktrees
            .into_iter()
            .map(|worktree| WorktreeInfo {
                path: PathBuf::from(worktree.path.as_str()),
                branch: worktree.branch,
                head: worktree.head,
                dirty: worktree.dirty,
            })
            .collect(),
        remotes: record.remotes.into_iter().map(remote_info).collect(),
    }
}

fn remote_info(remote: RemoteAlias) -> RemoteInfo {
    RemoteInfo {
        canonical: remote.canonical().to_owned(),
        provider: remote.provider().to_owned(),
        owner: remote.owner().map(str::to_owned),
        repository: remote.repository().to_owned(),
    }
}

fn convert_ast_result(result: AstQueryResult) -> Result<AstDocument, FastCqError> {
    Ok(AstDocument {
        generation: result.generation,
        structural_hash: result.structural_hash,
        source_bytes: result.source_bytes,
        node_count: result.node_count,
        ast: convert_node(result.ast)?,
        truncated: result.truncated,
    })
}

fn symbol_search_from_result(result: InternalSymbolSearch) -> SymbolSearch {
    SymbolSearch {
        query: result.query,
        generation: result.generation,
        revision: result.revision,
        matches: result
            .matches
            .into_iter()
            .map(|item| SymbolOccurrence {
                generation: item.generation,
                revision: item.revision,
                path: item.path,
                node_ordinal: item.node_ordinal,
                node_type: item.node_type,
                resolution: item.resolution.to_owned(),
            })
            .collect(),
        truncated: result.truncated,
        resolution: result.resolution.to_owned(),
    }
}

fn convert_historical_ast_result(
    result: HistoricalAstQueryResult,
) -> Result<HistoricalAstDocument, FastCqError> {
    Ok(HistoricalAstDocument {
        commit: result.commit,
        path: result.path,
        structural_hash: result.structural_hash,
        source_bytes: result.source_bytes,
        node_count: result.node_count,
        parser_identity: result.parser_identity,
        ast: convert_node(result.ast)?,
        truncated: result.truncated,
    })
}

fn historical_summary(run: HistoricalIndexRun) -> HistoricalIndexSummary {
    HistoricalIndexSummary {
        reachable_commits: run.reachable_commits,
        file_states: run.file_states,
        parsed_blobs: run.parsed_blobs,
        reused_blob_states: run.reused_blob_states,
        excluded_files: run.excluded_files,
        source_bytes: run.source_bytes,
        symbol_projections: run.symbol_projections,
        elapsed_micros: run.elapsed_micros,
    }
}

fn structural_matches_from_result(result: StructuralSearchResult) -> StructuralMatches {
    StructuralMatches {
        generation: result.generation,
        revision: result.revision,
        coverage: result.coverage.to_owned(),
        excluded_paths: result.excluded_paths,
        node_type: result.node_type,
        matches: result
            .matches
            .into_iter()
            .map(|item| StructuralMatch {
                path: item.path,
                node_ordinal: item.node_ordinal,
                field: item.field,
                value: item.value,
            })
            .collect(),
        truncated: result.truncated,
        truncation_reason: result.truncation_reason.map(str::to_owned),
        files_scanned: result.files_scanned,
    }
}

fn semantic_results_from_result(
    result: crate::application::semantic_queries::SemanticSearchResult,
) -> SemanticResults {
    SemanticResults {
        revision: result.revision,
        provider: result.profile.provider,
        model: result.profile.model,
        model_version: result.profile.model_version,
        dimensions: result.profile.dimensions,
        coverage: result.coverage.to_owned(),
        candidates_scanned: result.candidates_scanned,
        hits: result
            .hits
            .into_iter()
            .map(|hit| SemanticHit {
                text: hit.text,
                text_truncated: hit.text_truncated,
                score: hit.score,
                placements_truncated: hit.placements_truncated,
                placements: hit
                    .placements
                    .into_iter()
                    .map(|place| SemanticPlacement {
                        revision: place.revision,
                        path: place.path,
                        symbol: place.symbol,
                        ast_selector: place.ast_selector,
                        start_byte: place.start_byte,
                        end_byte: place.end_byte,
                    })
                    .collect(),
            })
            .collect(),
        truncated: result.truncated,
        retrieval: result.retrieval.to_owned(),
    }
}

fn convert_node(value: Value) -> Result<AstNode, FastCqError> {
    let Some(object) = value.as_object() else {
        return Err(FastCqError::from_error(
            FastCqErrorKind::Query,
            "get_current_ast",
            "internal AST response has an invalid node",
        ));
    };
    let node_type = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            FastCqError::from_error(
                FastCqErrorKind::Query,
                "get_current_ast",
                "AST node type is missing",
            )
        })?
        .to_owned();
    let field = object
        .get("field")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let value = object
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let children = object
        .get("children")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|child| !child.is_null())
        .cloned()
        .map(convert_node)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(AstNode {
        node_type,
        field,
        value,
        children,
    })
}
