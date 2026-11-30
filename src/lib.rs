//! FastCQ maps and queries versioned source-code structure.
//!
//! Domain modules own product concepts. Application services coordinate them.
//! Storage adapters implement ports and do not define domain behavior.
//!
//! Private engine modules are intentionally richer than the currently
//! stabilized embedding API. Their internal dead-code lint is locally disabled
//! until each capability receives a public contract and an external probe.

#![allow(dead_code)]

mod application;
mod diff_domain;
mod facade;
mod ffi;
pub use facade::{
    AstDocument, AstNode, FastCq, FastCqConfig, FastCqError, FastCqErrorKind,
    HistoricalAstDocument, HistoricalIndexSummary, IndexOptions, IndexingSummary, RemoteInfo,
    RepositoryInfo, SemanticHit, SemanticPlacement, SemanticQuery, SemanticResults, SqlDialect,
    StructuralMatch, StructuralMatches, SubtreeDocument, SymbolOccurrence, SymbolSearch,
    WorktreeDescriptor, WorktreeInfo,
};
mod flow_domain;
mod git_adapter;
mod history_domain;
mod history_storage;
mod impact_domain;
mod parser_adapter;
mod remote_sync_domain;
mod remote_sync_transport;
mod repository_domain;
mod repository_storage;
mod semantic_domain;
mod semantic_storage;
mod snapshot_domain;
mod snapshot_storage;
mod storage;
mod structural_domain;
mod symbol_domain;
mod symbol_storage;
