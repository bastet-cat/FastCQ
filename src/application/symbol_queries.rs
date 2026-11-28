//! Revision-scoped symbol and syntactic reference queries.

use crate::{
    history_domain::CommitId,
    history_storage::TursoHistoryStore,
    snapshot_storage::TursoSnapshotStore,
    symbol_storage::{
        BoundedRows, StoredSymbolDefinition, StoredSymbolRelation, SymbolHistoryEntry,
        TursoSymbolStore,
    },
};
use anyhow::{Context, Result, bail};
use serde::Serialize;

const MAX_RESULT_LIMIT: usize = 1_000;
const MAX_HISTORY_REVISIONS: usize = 512;
const MAX_COVERAGE_PATHS: usize = 1_000_000;

#[derive(Debug, Clone, Serialize)]
pub struct ReferenceHit {
    pub caller_symbol: String,
    pub target_name: String,
    pub relation: &'static str,
    pub resolution: &'static str,
    pub file: String,
    pub byte_offset: u64,
    pub evidence: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurrentReferenceResult {
    pub query: String,
    pub generation: u64,
    pub revision: String,
    pub language: &'static str,
    pub matching: &'static str,
    pub rust_file_coverage_complete: bool,
    pub references: Vec<ReferenceHit>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoricalSymbolVersion {
    pub revision: String,
    pub definition: SymbolVersion,
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolVersion {
    pub symbol_id: String,
    pub name: String,
    pub kind: String,
    pub file: String,
    pub scope: Vec<String>,
    pub signature: String,
    pub start_byte: u64,
    pub end_byte: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolHistoryResult {
    pub query: String,
    pub language: &'static str,
    pub matching: &'static str,
    pub history_indexed: bool,
    pub revisions_considered: usize,
    pub older_revisions_omitted: usize,
    pub rust_file_coverage_complete: bool,
    pub versions: Vec<HistoricalSymbolVersion>,
    pub truncated_results: bool,
}

/// Find persisted exact-name syntactic reference candidates in the published
/// worktree generation. It intentionally does not perform name resolution.
pub async fn find_current_references(
    snapshots: &TursoSnapshotStore,
    symbols: &TursoSymbolStore,
    name: &str,
    limit: usize,
) -> Result<Option<CurrentReferenceResult>> {
    if name.is_empty() || name.len() > 512 {
        bail!("symbol query must contain 1 to 512 bytes");
    }
    let Some((generation, revision, files)) = snapshots.current_snapshot_files().await? else {
        return Ok(None);
    };
    let revision_key = format!("worktree:{generation}");
    let indexed_paths = symbols
        .revision_paths(&revision_key, MAX_COVERAGE_PATHS)
        .await?;
    let mut expected_rust = files
        .keys()
        .filter(|path| path.ends_with(".rs"))
        .cloned()
        .collect::<Vec<_>>();
    expected_rust.sort();
    let stored_coverage = symbols.revision_coverage(&revision_key).await?;
    let complete = !indexed_paths.truncated
        && indexed_paths.rows == expected_rust
        && stored_coverage.is_some_and(|coverage| coverage.complete);
    let matches = symbols
        .references_to_name(&revision_key, name, limit.clamp(1, MAX_RESULT_LIMIT))
        .await?;
    Ok(Some(CurrentReferenceResult {
        query: name.to_owned(),
        generation,
        revision,
        language: "rust",
        matching: "exact_syntactic_target_name; unresolved",
        rust_file_coverage_complete: complete,
        references: matches.rows.into_iter().map(reference_hit).collect(),
        truncated: matches.truncated,
    }))
}

/// Return exact-name definitions along the currently reachable commit order.
/// Historical revisions without all Rust symbol projections are reported as
/// partial coverage rather than silently treated as complete.
pub async fn get_symbol_history(
    history: &TursoHistoryStore,
    symbols: &TursoSymbolStore,
    name: &str,
    max_revisions: usize,
    limit: usize,
) -> Result<SymbolHistoryResult> {
    if name.is_empty() || name.len() > 512 {
        bail!("symbol query must contain 1 to 512 bytes");
    }
    let all_revisions = history.reachable_commit_ids_ordered().await?;
    let total_revisions = all_revisions.len();
    let max_revisions = max_revisions.clamp(1, MAX_HISTORY_REVISIONS);
    let first = total_revisions.saturating_sub(max_revisions);
    let revisions = all_revisions[first..]
        .iter()
        .map(|commit| commit.as_str().to_owned())
        .collect::<Vec<_>>();
    let mut complete = !all_revisions.is_empty();
    for revision in &all_revisions[first..] {
        if !symbols
            .revision_coverage(revision.as_str())
            .await?
            .is_some_and(|coverage| coverage.complete)
        {
            complete = false;
            break;
        }
    }
    let BoundedRows { rows, truncated } = symbols
        .symbol_history(&revisions, name, limit.clamp(1, MAX_RESULT_LIMIT))
        .await?;
    Ok(SymbolHistoryResult {
        query: name.to_owned(),
        language: "rust",
        matching: "exact_definition_name; rename_continuity_not_inferred",
        history_indexed: total_revisions > 0,
        revisions_considered: revisions.len(),
        older_revisions_omitted: first,
        rust_file_coverage_complete: complete,
        versions: rows.into_iter().map(history_version).collect(),
        truncated_results: truncated,
    })
}

fn reference_hit(relation: StoredSymbolRelation) -> ReferenceHit {
    ReferenceHit {
        caller_symbol: relation.from_symbol,
        target_name: relation.target_name,
        relation: match relation.kind {
            crate::symbol_domain::RelationKind::Call => "call",
            crate::symbol_domain::RelationKind::Reference => "reference",
            crate::symbol_domain::RelationKind::Import => "import",
            crate::symbol_domain::RelationKind::TypeUse => "type_use",
            crate::symbol_domain::RelationKind::ModuleDependency => "module_dependency",
        },
        resolution: match relation.resolution {
            crate::symbol_domain::RelationResolution::Resolved => "resolved",
            crate::symbol_domain::RelationResolution::SyntacticInference => "syntactic_inference",
        },
        file: relation.file,
        byte_offset: relation.start_byte,
        evidence: relation.evidence,
    }
}

fn history_version(entry: SymbolHistoryEntry) -> HistoricalSymbolVersion {
    HistoricalSymbolVersion {
        revision: entry.revision_id,
        definition: definition_version(entry.definition),
    }
}

fn definition_version(definition: StoredSymbolDefinition) -> SymbolVersion {
    SymbolVersion {
        symbol_id: definition.symbol_id,
        name: definition.name,
        kind: format!("{:?}", definition.kind).to_ascii_lowercase(),
        file: definition.file,
        scope: definition.scope,
        signature: String::from_utf8_lossy(&definition.signature).into_owned(),
        start_byte: definition.start_byte,
        end_byte: definition.end_byte,
    }
}

/// Validate a user supplied commit identifier for future explicit-revision APIs.
pub fn validate_history_revision(value: &str) -> Result<CommitId> {
    CommitId::parse(value).context("invalid Git commit ID")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        application::{
            historical_indexing::index_git_history,
            indexing::{IndexingOptions, index_worktree, index_worktree_with_options},
        },
        history_storage::TursoHistoryStore,
        snapshot_storage::TursoSnapshotStore,
        symbol_storage::TursoSymbolStore,
    };
    use std::{path::Path, process::Command};

    fn git(path: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn current_references_and_historical_symbol_versions_are_persisted() {
        let directory = tempfile::tempdir().unwrap();
        let repository = directory.path().join("repo");
        std::fs::create_dir(&repository).unwrap();
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&repository)
                .status()
                .unwrap()
                .success()
        );
        git(&repository, &["config", "user.name", "FastCQ Test"]);
        git(
            &repository,
            &["config", "user.email", "fastcq@example.invalid"],
        );
        std::fs::write(repository.join("lib.rs"), "pub fn target() {}\n").unwrap();
        git(&repository, &["add", "lib.rs"]);
        git(&repository, &["commit", "--quiet", "-m", "define target"]);
        std::fs::write(
            repository.join("lib.rs"),
            "pub fn target(value: i32) { let _ = value; }\npub fn caller() { target(1); }\n",
        )
        .unwrap();
        git(&repository, &["add", "lib.rs"]);
        git(&repository, &["commit", "--quiet", "-m", "call target"]);

        let database = directory.path().join("fastcq.cqdb");
        let snapshot = TursoSnapshotStore::open(database.to_str().unwrap())
            .await
            .unwrap();
        let history = TursoHistoryStore::open(database.to_str().unwrap())
            .await
            .unwrap();
        let symbols = TursoSymbolStore::open(database.to_str().unwrap())
            .await
            .unwrap();
        index_git_history(&repository, &history).await.unwrap();
        let indexed = index_worktree(&snapshot, &repository, "head")
            .await
            .unwrap();

        let references = find_current_references(&snapshot, &symbols, "target", 20)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(references.generation, indexed.generation);
        assert!(references.rust_file_coverage_complete);
        assert_eq!(references.references.len(), 1);
        assert_eq!(references.references[0].file, "lib.rs");
        assert_eq!(references.references[0].relation, "call");
        assert_eq!(references.references[0].resolution, "syntactic_inference");

        let symbol_history = get_symbol_history(&history, &symbols, "target", 512, 20)
            .await
            .unwrap();
        assert!(symbol_history.rust_file_coverage_complete);
        assert_eq!(symbol_history.revisions_considered, 2);
        assert_eq!(symbol_history.versions.len(), 2);
        assert_eq!(symbol_history.versions[0].definition.name, "target");
        assert_eq!(symbol_history.versions[1].definition.name, "target");
        assert_ne!(
            symbol_history.versions[0].definition.symbol_id,
            symbol_history.versions[1].definition.symbol_id
        );

        let bounded = get_symbol_history(&history, &symbols, "target", 2, 1)
            .await
            .unwrap();
        assert_eq!(bounded.revisions_considered, 2);
        assert_eq!(bounded.older_revisions_omitted, 0);
        assert!(bounded.truncated_results);

        index_worktree_with_options(
            &snapshot,
            &repository,
            "head",
            IndexingOptions {
                exclude_paths: vec!["lib.rs".into()],
                ..IndexingOptions::default()
            },
        )
        .await
        .unwrap();
        let partial = find_current_references(&snapshot, &symbols, "target", 20)
            .await
            .unwrap()
            .unwrap();
        assert!(!partial.rust_file_coverage_complete);
        assert!(partial.references.is_empty());
    }

    #[tokio::test]
    async fn cosmetic_source_edits_keep_offsets_revision_correct_without_hash_collision() {
        let directory = tempfile::tempdir().unwrap();
        let repository = directory.path().join("repo");
        std::fs::create_dir(&repository).unwrap();
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&repository)
                .status()
                .unwrap()
                .success()
        );
        git(&repository, &["config", "user.name", "FastCQ Test"]);
        git(
            &repository,
            &["config", "user.email", "fastcq@example.invalid"],
        );
        let original = "fn target() {}\nfn caller() { target(); }\n";
        std::fs::write(repository.join("lib.rs"), original).unwrap();
        git(&repository, &["add", "lib.rs"]);
        git(&repository, &["commit", "--quiet", "-m", "initial"]);
        let first = CommitId::parse(
            String::from_utf8(
                Command::new("git")
                    .arg("-C")
                    .arg(&repository)
                    .args(["rev-parse", "HEAD"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        )
        .unwrap();

        let database = directory.path().join("fastcq.cqdb");
        let snapshots = TursoSnapshotStore::open(database.to_str().unwrap())
            .await
            .unwrap();
        let history = TursoHistoryStore::open(database.to_str().unwrap())
            .await
            .unwrap();
        let symbols = TursoSymbolStore::open(database.to_str().unwrap())
            .await
            .unwrap();
        index_git_history(&repository, &history).await.unwrap();
        index_worktree(&snapshots, &repository, first.as_str())
            .await
            .unwrap();
        let first_ast = history
            .historical_ast(&first, "lib.rs")
            .await
            .unwrap()
            .unwrap();
        let first_reference = symbols
            .references_to_name(first.as_str(), "target", 10)
            .await
            .unwrap()
            .rows[0]
            .start_byte;

        let formatted = format!("// shifted source offsets\n{original}");
        std::fs::write(repository.join("lib.rs"), formatted).unwrap();
        git(&repository, &["add", "lib.rs"]);
        git(
            &repository,
            &["commit", "--quiet", "-m", "add leading comment"],
        );
        let second = CommitId::parse(
            String::from_utf8(
                Command::new("git")
                    .arg("-C")
                    .arg(&repository)
                    .args(["rev-parse", "HEAD"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        )
        .unwrap();

        index_git_history(&repository, &history).await.unwrap();
        index_worktree(&snapshots, &repository, second.as_str())
            .await
            .unwrap();
        let second_ast = history
            .historical_ast(&second, "lib.rs")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first_ast.structural_hash, second_ast.structural_hash);
        let second_reference = symbols
            .references_to_name(second.as_str(), "target", 10)
            .await
            .unwrap()
            .rows[0]
            .start_byte;
        assert_eq!(
            second_reference,
            first_reference + "// shifted source offsets\n".len() as u64
        );

        let current = find_current_references(&snapshots, &symbols, "target", 10)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(current.references.len(), 1);
        assert_eq!(current.references[0].byte_offset, second_reference);
    }

    #[tokio::test]
    async fn empty_history_is_not_reported_as_a_complete_symbol_search() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("empty.cqdb");
        let history = TursoHistoryStore::open(database.to_str().unwrap())
            .await
            .unwrap();
        let symbols = TursoSymbolStore::open(database.to_str().unwrap())
            .await
            .unwrap();
        let result = get_symbol_history(&history, &symbols, "missing", 20, 20)
            .await
            .unwrap();
        assert!(!result.history_indexed);
        assert!(!result.rust_file_coverage_complete);
        assert!(result.versions.is_empty());
    }
}
