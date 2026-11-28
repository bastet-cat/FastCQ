//! Current-worktree syntactic impact query.
//!
//! The query is an on-demand projection over the published snapshot. It does
//! not persist symbol graphs and never claims compiler-level resolution.

use crate::{
    application::indexing::{IndexingOptions, supported_source_paths},
    impact_domain::{ImpactLimits, ImpactResult},
    snapshot_storage::TursoSnapshotStore,
    symbol_domain::{
        RelationKind, RelationResolution, RevisionSymbolIndex, SymbolId, extract_rust_symbols,
    },
};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::{collections::BTreeMap, fs, path::Path};

const MAX_QUERY_FILES: usize = 100_000;
const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DEFINITIONS: usize = 64;
const MAX_AGGREGATE_NODES: usize = 1_000;
const MAX_AGGREGATE_EDGES: usize = 2_000;
const MAX_RESPONSE_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImpactQueryLimits {
    pub max_nodes: usize,
    pub max_edges: usize,
    pub max_depth: usize,
}

impl Default for ImpactQueryLimits {
    fn default() -> Self {
        Self {
            max_nodes: 500,
            max_edges: 1_000,
            max_depth: 12,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CurrentImpactResult {
    pub query: String,
    pub generation: u64,
    pub revision: String,
    pub coverage: &'static str,
    pub interpretation: &'static str,
    pub indexed_rust_files: usize,
    pub syntax_error_files: Vec<String>,
    pub unresolved_call_candidates: u64,
    pub definitions: Vec<ImpactDefinitionResult>,
    pub definitions_truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImpactDefinitionResult {
    pub symbol_id: String,
    pub name: String,
    pub kind: String,
    pub file: String,
    pub start_byte: u64,
    pub end_byte: u64,
    pub impact: ImpactResultView,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImpactResultView {
    pub nodes: Vec<ImpactNodeView>,
    pub edges: Vec<ImpactEdgeView>,
    pub paths: Vec<ImpactPathView>,
    pub truncated_nodes: bool,
    pub truncated_edges: bool,
    pub truncated_depth: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImpactEdgeView {
    pub from: String,
    pub to: String,
    pub evidence: String,
    pub confidence: &'static str,
    pub file: Option<String>,
    pub start_byte: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImpactPathView {
    pub symbol_id: String,
    pub name: String,
    pub file: String,
    pub distance: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImpactNodeView {
    pub symbol_id: String,
    pub name: String,
    pub kind: String,
    pub file: String,
}

/// Trace callers of a symbol in the current published snapshot.
///
/// The published generation must still describe the current worktree: the Git
/// HEAD, supported-file set, and every source hash are checked before and
/// after extraction. This is deliberately read-only and stores no graph.
pub async fn trace_current_impact(
    store: &TursoSnapshotStore,
    repository: &Path,
    name: &str,
    requested_limits: ImpactQueryLimits,
) -> Result<Option<CurrentImpactResult>> {
    if name.is_empty() || name.len() > 512 {
        bail!("symbol query must contain 1 to 512 bytes");
    }
    let Some((generation, revision, files)) = store.current_snapshot_files().await? else {
        return Ok(None);
    };
    if files.len() > MAX_QUERY_FILES {
        bail!("snapshot exceeds the impact query file limit");
    }
    if !store.current_excluded_paths().await?.is_empty() {
        bail!("impact coverage is partial: the published snapshot contains excluded files");
    }
    if files
        .values()
        .any(|f| !f.parser_identity.starts_with("rust@"))
    {
        bail!(
            "impact coverage is partial/unsupported: this query currently requires a Rust-only snapshot"
        );
    }
    let root = fs::canonicalize(repository).context("resolving repository root")?;
    ensure_snapshot_matches_worktree(&root, &revision, &files, &IndexingOptions::default())?;

    let mut index = RevisionSymbolIndex::default();
    let mut syntax_error_files = Vec::new();
    for (path, stored) in &files {
        let source_path = root.join(path);
        let metadata = fs::symlink_metadata(&source_path)
            .with_context(|| format!("checking indexed file {path}"))?;
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || metadata.len() > MAX_SOURCE_BYTES
        {
            bail!("indexed file {path} is no longer a safe supported regular file");
        }
        let canonical = fs::canonicalize(&source_path)?;
        if !canonical.starts_with(&root) {
            bail!("indexed file {path} escaped repository root");
        }
        let source =
            fs::read(&canonical).with_context(|| format!("reading indexed file {path}"))?;
        if *blake3::hash(&source).as_bytes() != stored.source_hash {
            bail!("stale snapshot: source hash changed for {path}; reindex before querying impact");
        }
        let extracted = extract_rust_symbols(&source, path)
            .map_err(|error| anyhow::anyhow!("extracting Rust symbols from {path}: {error}"))?;
        if extracted.has_syntax_errors {
            syntax_error_files.push(path.clone());
        }
        for definition in extracted.index.definitions() {
            index.add_definition(definition.clone());
        }
        for relation in extracted.index.relations() {
            index.add_relation(relation.clone());
        }
    }

    // Resolve only unique spelling candidates across this Rust snapshot. The
    // edge remains explicitly syntactic; this is not scope/type resolution.
    let definitions_by_name = index.definitions().fold(
        BTreeMap::<String, Vec<SymbolId>>::new(),
        |mut map, definition| {
            map.entry(definition.name.clone())
                .or_default()
                .push(definition.id.clone());
            map
        },
    );
    let pending = index.relations().to_vec();
    for mut relation in pending {
        if relation.kind == RelationKind::Call && relation.to_symbol.is_none() {
            if let Some(candidates) = definitions_by_name.get(&relation.target_name)
                && candidates.len() == 1
            {
                relation.to_symbol = candidates.first().cloned();
                relation.resolution = RelationResolution::SyntacticInference;
            }
            index.add_relation(relation);
        }
    }
    let unresolved_call_candidates = index
        .relations()
        .iter()
        .filter(|relation| relation.kind == RelationKind::Call && relation.to_symbol.is_none())
        .count() as u64;

    let matches = index.find_by_name(name);
    let limits = ImpactLimits {
        max_nodes: requested_limits.max_nodes.min(5_000),
        max_edges: requested_limits.max_edges.min(10_000),
        max_depth: requested_limits.max_depth.min(64),
    };
    let definitions_truncated = matches.len() > MAX_DEFINITIONS;
    let mut remaining_nodes = MAX_AGGREGATE_NODES;
    let mut remaining_edges = MAX_AGGREGATE_EDGES;
    let mut definitions = Vec::new();
    let mut definitions_truncated = definitions_truncated;
    for definition in matches.into_iter().take(MAX_DEFINITIONS) {
        if remaining_nodes == 0 || remaining_edges == 0 {
            definitions_truncated = true;
            break;
        }
        let impact = index.impact(
            &definition.id,
            ImpactLimits {
                max_nodes: limits.max_nodes.min(remaining_nodes),
                max_edges: limits.max_edges.min(remaining_edges),
                max_depth: limits.max_depth,
            },
        );
        remaining_nodes = remaining_nodes.saturating_sub(impact.nodes.len());
        remaining_edges = remaining_edges.saturating_sub(impact.edges.len());
        definitions.push(ImpactDefinitionResult {
            symbol_id: definition.id.as_str().to_owned(),
            name: definition.name.clone(),
            kind: format!("{:?}", definition.kind),
            file: definition.file.clone(),
            start_byte: definition.start_byte,
            end_byte: definition.end_byte,
            impact: impact_view(impact, &index),
        });
    }

    ensure_snapshot_matches_worktree(&root, &revision, &files, &IndexingOptions::default())?;
    let Some((after_generation, after_revision, _)) = store.current_snapshot_files().await? else {
        bail!("snapshot was unpublished while impact query was running");
    };
    if after_generation != generation || after_revision != revision {
        bail!("snapshot changed while impact query was running; retry against the new generation");
    }
    let result = CurrentImpactResult {
        query: name.to_owned(),
        generation,
        revision,
        coverage: "complete_rust_source_set",
        interpretation: "syntactic_call_candidates; not compiler-resolved",
        indexed_rust_files: files.len(),
        syntax_error_files,
        unresolved_call_candidates,
        definitions,
        definitions_truncated,
    };
    let response_bytes = serde_json::to_vec(&result)?.len();
    if response_bytes > MAX_RESPONSE_BYTES {
        bail!("impact query exceeds the 1 MiB response limit");
    }
    Ok(Some(result))
}

fn ensure_snapshot_matches_worktree(
    root: &Path,
    revision: &str,
    files: &BTreeMap<String, crate::snapshot_domain::IndexedFile>,
    options: &IndexingOptions,
) -> Result<()> {
    let head = crate::git_adapter::head_revision(root).context("reading current Git HEAD")?;
    if head.as_deref().unwrap_or("unborn") != revision {
        bail!(
            "stale snapshot: published revision differs from current Git HEAD; reindex before querying impact"
        );
    }
    let current_paths = supported_source_paths(root, options.sql_dialect)?;
    let snapshot_paths = files
        .keys()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    if current_paths != snapshot_paths {
        bail!(
            "stale or partial snapshot: supported worktree file set differs; reindex before querying impact"
        );
    }
    for (path, file) in files {
        let path = root.join(path);
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || metadata.len() > MAX_SOURCE_BYTES
        {
            bail!("stale or unsafe source file in impact query");
        }
        let bytes = fs::read(path)?;
        if *blake3::hash(&bytes).as_bytes() != file.source_hash {
            bail!("stale snapshot: source hash changed; reindex before querying impact");
        }
    }
    Ok(())
}

fn impact_view(result: ImpactResult, index: &RevisionSymbolIndex) -> ImpactResultView {
    ImpactResultView {
        nodes: result
            .nodes
            .into_iter()
            .filter_map(|id| {
                index
                    .definition_by_stable_id(&id)
                    .map(|definition| ImpactNodeView {
                        symbol_id: id,
                        name: definition.name.clone(),
                        kind: format!("{:?}", definition.kind),
                        file: definition.file.clone(),
                    })
            })
            .collect(),
        edges: result
            .edges
            .into_iter()
            .map(|edge| ImpactEdgeView {
                from: edge.from,
                to: edge.to,
                evidence: edge.evidence,
                confidence: match edge.confidence {
                    crate::impact_domain::ImpactConfidence::Resolved => "resolved",
                    crate::impact_domain::ImpactConfidence::SyntacticInference => {
                        "syntactic_inference"
                    }
                },
                file: edge.location.as_ref().map(|location| location.file.clone()),
                start_byte: edge.location.map(|location| location.start_byte),
            })
            .collect(),
        paths: result
            .paths
            .into_iter()
            .filter_map(|path| {
                let definition = index.definition_by_stable_id(&path.node)?;
                Some(ImpactPathView {
                    symbol_id: path.node,
                    name: definition.name.clone(),
                    file: definition.file.clone(),
                    distance: path.distance,
                })
            })
            .collect(),
        truncated_nodes: result.truncated_nodes,
        truncated_edges: result.truncated_edges,
        truncated_depth: result.truncated_depth,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::indexing::index_worktree;
    use std::{fs, process::Command};

    fn git(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    async fn setup(
        source: &str,
    ) -> (
        tempfile::TempDir,
        tempfile::TempDir,
        TursoSnapshotStore,
        String,
    ) {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::write(root.path().join("lib.rs"), source).unwrap();
        git(root.path(), &["init", "-q"]);
        git(
            root.path(),
            &["config", "user.email", "test@example.invalid"],
        );
        git(root.path(), &["config", "user.name", "FastCQ Test"]);
        git(root.path(), &["add", "lib.rs"]);
        git(root.path(), &["commit", "-qm", "fixture"]);
        let revision = crate::git_adapter::head_revision(root.path())
            .unwrap()
            .unwrap();
        let store = TursoSnapshotStore::open(db.path().join("impact.db").to_str().unwrap())
            .await
            .unwrap();
        index_worktree(&store, root.path(), revision.clone())
            .await
            .unwrap();
        (root, db, store, revision)
    }

    #[tokio::test]
    async fn impact_returns_bounded_syntactic_callers() {
        let (root, _db, store, _) =
            setup("fn leaf() {}\nfn caller() { leaf(); }\nfn top() { caller(); }\n").await;
        let result = trace_current_impact(
            &store,
            root.path(),
            "leaf",
            ImpactQueryLimits {
                max_nodes: 2,
                max_edges: 1,
                max_depth: 8,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.coverage, "complete_rust_source_set");
        assert!(result.interpretation.contains("not compiler-resolved"));
        let leaf = &result.definitions[0];
        assert_eq!(leaf.impact.nodes.len(), 2);
        assert_eq!(leaf.impact.edges.len(), 1);
        assert_eq!(leaf.impact.edges[0].confidence, "syntactic_inference");
        assert!(leaf.impact.truncated_edges);
        let node_limited = trace_current_impact(
            &store,
            root.path(),
            "leaf",
            ImpactQueryLimits {
                max_nodes: 1,
                max_edges: 10,
                max_depth: 8,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert!(node_limited.definitions[0].impact.truncated_nodes);
        let depth_limited = trace_current_impact(
            &store,
            root.path(),
            "leaf",
            ImpactQueryLimits {
                max_nodes: 10,
                max_edges: 10,
                max_depth: 0,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert!(depth_limited.definitions[0].impact.truncated_depth);
    }

    #[tokio::test]
    async fn impact_rejects_stale_source_and_new_unindexed_file() {
        let (root, _db, store, _) = setup("fn leaf() {}\n").await;
        fs::write(root.path().join("lib.rs"), "fn changed() {}\n").unwrap();
        let error = trace_current_impact(&store, root.path(), "leaf", ImpactQueryLimits::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("stale snapshot"));

        index_worktree(
            &store,
            root.path(),
            crate::git_adapter::head_revision(root.path())
                .unwrap()
                .unwrap(),
        )
        .await
        .unwrap();
        fs::write(root.path().join("new.rs"), "fn extra() {}\n").unwrap();
        let error = trace_current_impact(&store, root.path(), "leaf", ImpactQueryLimits::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("stale or partial snapshot"));
    }

    #[tokio::test]
    async fn impact_fails_explicitly_for_non_rust_coverage() {
        let (root, _db, store, _) = setup("fn leaf() {}\n").await;
        fs::write(root.path().join("app.py"), "def app(): pass\n").unwrap();
        index_worktree(
            &store,
            root.path(),
            crate::git_adapter::head_revision(root.path())
                .unwrap()
                .unwrap(),
        )
        .await
        .unwrap();
        let error = trace_current_impact(&store, root.path(), "leaf", ImpactQueryLimits::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Rust-only"));
    }

    #[tokio::test]
    async fn impact_caps_aggregate_results_for_ambiguous_names() {
        let source = (0..80)
            .map(|index| format!("mod m{index} {{ pub fn leaf() {{}} }}\n"))
            .collect::<String>();
        let (root, _db, store, _) = setup(&source).await;
        let result = trace_current_impact(
            &store,
            root.path(),
            "leaf",
            ImpactQueryLimits {
                max_nodes: 5_000,
                max_edges: 10_000,
                max_depth: 64,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.definitions.len(), MAX_DEFINITIONS);
        assert!(result.definitions_truncated);
        let total_nodes = result
            .definitions
            .iter()
            .map(|definition| definition.impact.nodes.len())
            .sum::<usize>();
        let total_edges = result
            .definitions
            .iter()
            .map(|definition| definition.impact.edges.len())
            .sum::<usize>();
        assert!(total_nodes <= MAX_AGGREGATE_NODES);
        assert!(total_edges <= MAX_AGGREGATE_EDGES);
        assert!(serde_json::to_vec(&result).unwrap().len() <= MAX_RESPONSE_BYTES);
    }
}
