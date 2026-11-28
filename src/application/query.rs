//! Selective queries against the pinned current snapshot.

use crate::{
    application::indexing::IndexingOptions, history_domain::CommitId,
    history_storage::TursoHistoryStore, snapshot_storage::TursoSnapshotStore,
    structural_domain::StructuralNode,
};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    io::{Cursor, Read},
    path::Path,
};

const MAX_CANONICAL_AST_BYTES: usize = 64 * 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 1_048_576;
const MIN_CONTEXT_TOKEN_BUDGET: usize = 2_048;
const MAX_CONTEXT_TOKEN_BUDGET: usize = 262_144;
const MAX_STRUCTURAL_SCAN_FILES: usize = 10_000;
const MAX_STRUCTURAL_SCAN_NODES: u64 = 1_000_000;
const MAX_STRUCTURAL_SCAN_COMPRESSED_BYTES: usize = 128 * 1024 * 1024;
const MAX_STRUCTURAL_SCAN_DECOMPRESSED_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct AstQueryResult {
    pub generation: u64,
    pub structural_hash: String,
    pub source_bytes: u64,
    pub node_count: u64,
    pub ast: Value,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoricalAstQueryResult {
    pub commit: String,
    pub path: String,
    pub structural_hash: String,
    pub source_bytes: u64,
    pub node_count: u64,
    pub parser_identity: String,
    pub ast: Value,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolOccurrence {
    pub generation: u64,
    pub revision: String,
    pub path: String,
    /// Preorder ordinal in the normalized AST; source offsets are not stored.
    pub node_ordinal: u64,
    pub node_type: String,
    pub resolution: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolSearchResult {
    pub query: String,
    pub generation: u64,
    pub revision: String,
    pub matches: Vec<SymbolOccurrence>,
    pub truncated: bool,
    pub resolution: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubtreeQueryResult {
    pub generation: u64,
    pub revision: String,
    pub path: String,
    pub selector: u64,
    pub structural_hash: String,
    pub ast: Value,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StructuralSearchMatch {
    pub path: String,
    pub node_ordinal: u64,
    pub field: Option<String>,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StructuralSearchResult {
    pub generation: u64,
    pub revision: String,
    pub coverage: &'static str,
    pub excluded_paths: usize,
    pub node_type: String,
    pub matches: Vec<StructuralSearchMatch>,
    pub truncated: bool,
    pub truncation_reason: Option<&'static str>,
    pub files_scanned: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolContextResult {
    pub generation: u64,
    pub revision: String,
    pub query: String,
    pub coverage: &'static str,
    pub excluded_paths: usize,
    pub resolution: &'static str,
    pub contexts: Vec<SymbolContextFragment>,
    /// Enforced UTF-8 response byte ceiling; conservative for byte-fallback tokenizers.
    pub token_budget: usize,
    pub budget_basis: &'static str,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolContextFragment {
    pub path: String,
    pub selector: u64,
    pub node_type: String,
    pub ast: Value,
}

/// Find exact identifier leaves in the one currently published snapshot.
/// This is syntax-only: it does not resolve scopes, overloads, or references.
/// shortcut: scan each AST, replace with a persisted occurrence index when available.
pub async fn find_current_symbol(
    store: &TursoSnapshotStore,
    symbol: &str,
    limit: usize,
) -> Result<Option<SymbolSearchResult>> {
    if symbol.is_empty() || symbol.len() > 512 {
        bail!("symbol query must contain 1 to 512 bytes");
    }
    let Some((generation, revision, files)) = store.current_snapshot_files().await? else {
        return Ok(None);
    };
    if limit == 0 {
        return Ok(Some(SymbolSearchResult {
            query: symbol.to_owned(),
            generation,
            revision,
            matches: Vec::new(),
            truncated: false,
            resolution: "syntactic_exact_identifier",
        }));
    }
    let limit = limit.min(1_000);
    let mut matches = Vec::new();
    let mut found_more = false;
    for (path, file) in files {
        let mut decoder = zstd::stream::read::Decoder::new(Cursor::new(&file.ast_payload))?;
        let mut canonical = Vec::new();
        decoder
            .by_ref()
            .take((MAX_CANONICAL_AST_BYTES + 1) as u64)
            .read_to_end(&mut canonical)?;
        if canonical.len() > MAX_CANONICAL_AST_BYTES {
            bail!("stored AST exceeds the query byte limit");
        }
        if *blake3::hash(&canonical).as_bytes() != file.structural_hash {
            bail!("stored AST failed structural hash verification");
        }
        let (_format, root) = StructuralNode::from_canonical_bytes(&canonical)
            .context("decoding stored structural AST for symbol search")?;
        let mut ordinal = 0u64;
        collect_identifier_matches(
            &root,
            symbol.as_bytes(),
            &mut ordinal,
            &mut |node, ordinal| {
                if matches.len() < limit {
                    matches.push(SymbolOccurrence {
                        generation,
                        revision: revision.clone(),
                        path: path.clone(),
                        node_ordinal: ordinal,
                        node_type: node.node_type().to_owned(),
                        resolution: "syntactic_unresolved",
                    });
                } else {
                    found_more = true;
                }
            },
        );
    }
    Ok(Some(SymbolSearchResult {
        query: symbol.to_owned(),
        generation,
        revision,
        matches,
        truncated: found_more,
        resolution: "syntactic_exact_identifier",
    }))
}

fn collect_identifier_matches(
    node: &StructuralNode,
    symbol: &[u8],
    ordinal: &mut u64,
    emit: &mut impl FnMut(&StructuralNode, u64),
) {
    let current = *ordinal;
    *ordinal = ordinal.saturating_add(1);
    if matches!(
        node.node_type(),
        "identifier" | "type_identifier" | "field_identifier"
    ) && node.value() == symbol
    {
        emit(node, current);
    }
    for child in node.children() {
        collect_identifier_matches(child, symbol, ordinal, emit);
    }
}

pub async fn get_current_ast(
    store: &TursoSnapshotStore,
    path: &Path,
    max_nodes: usize,
) -> Result<Option<AstQueryResult>> {
    let Some(path) = path.to_str() else {
        bail!("file path must be UTF-8")
    };
    let Some((generation, file)) = store.current_file(path).await? else {
        return Ok(None);
    };
    let mut decoder = zstd::stream::read::Decoder::new(Cursor::new(&file.ast_payload))?;
    let mut canonical = Vec::new();
    decoder
        .by_ref()
        .take((MAX_CANONICAL_AST_BYTES + 1) as u64)
        .read_to_end(&mut canonical)?;
    if canonical.len() > MAX_CANONICAL_AST_BYTES {
        bail!("stored AST exceeds the query byte limit");
    }
    if *blake3::hash(&canonical).as_bytes() != file.structural_hash {
        bail!("stored AST failed structural hash verification");
    }
    let (_format, root) = StructuralNode::from_canonical_bytes(&canonical)
        .context("decoding stored structural AST")?;
    let mut remaining = max_nodes.max(1);
    let ast = render_node(&root, &mut remaining);
    Ok(Some(AstQueryResult {
        generation,
        structural_hash: file
            .structural_hash
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        source_bytes: file.source_bytes,
        node_count: file.node_count,
        ast,
        truncated: file.node_count as usize > max_nodes.max(1),
    }))
}

/// Return a subtree selected by its stable preorder ordinal in the normalized
/// AST for one generation. The selector is intentionally generation-scoped.
pub async fn get_current_subtree(
    store: &TursoSnapshotStore,
    path: &str,
    selector: u64,
    max_nodes: usize,
) -> Result<Option<SubtreeQueryResult>> {
    let Some((generation, revision, file)) = store.current_file_snapshot(path).await? else {
        return Ok(None);
    };
    let root = decode_ast(&file.ast_payload, &file.structural_hash)?;
    let mut ordinal = 0u64;
    let Some(node) = find_preorder_node(&root, selector, &mut ordinal) else {
        return Ok(None);
    };
    let total = count_nodes(node);
    let mut remaining = max_nodes.clamp(1, 10_000);
    let ast = render_node(node, &mut remaining);
    Ok(Some(SubtreeQueryResult {
        generation,
        revision,
        path: path.to_owned(),
        selector,
        structural_hash: hex_hash(&file.structural_hash),
        ast,
        truncated: total > max_nodes.clamp(1, 10_000) as u64,
    }))
}

/// Search normalized ASTs in the current published snapshot by exact node
/// type. This is syntactic matching and scans only the already indexed trees.
pub async fn search_current_structure(
    store: &TursoSnapshotStore,
    node_type: &str,
    limit: usize,
) -> Result<Option<StructuralSearchResult>> {
    if node_type.is_empty() || node_type.len() > 256 {
        bail!("node type query must contain 1 to 256 bytes");
    }
    let Some((generation, revision)) = store.current_snapshot_identity().await? else {
        return Ok(None);
    };
    let excluded_paths = store.current_excluded_paths().await?.len();
    let limit = limit.clamp(1, 1_000);
    let mut matches = Vec::new();
    let mut truncated = false;
    let mut truncation_reason = None;
    let mut files_scanned = 0usize;
    let mut nodes_scanned = 0u64;
    let mut compressed_bytes_scanned = 0usize;
    let mut decompressed_bytes_scanned = 0usize;
    let mut after_path: Option<String> = None;
    loop {
        if files_scanned >= MAX_STRUCTURAL_SCAN_FILES {
            truncated = !store
                .snapshot_file_page(generation, after_path.as_deref(), 1)
                .await?
                .is_empty();
            if truncated {
                truncation_reason = Some("scan_file_budget");
            }
            break;
        }
        let mut page = store
            .snapshot_file_page(generation, after_path.as_deref(), 1)
            .await?;
        let Some(file) = page.pop() else {
            break;
        };
        if compressed_bytes_scanned.saturating_add(file.ast_payload.len())
            > MAX_STRUCTURAL_SCAN_COMPRESSED_BYTES
        {
            truncated = true;
            truncation_reason = Some("scan_byte_budget");
            break;
        }
        if nodes_scanned.saturating_add(file.node_count) > MAX_STRUCTURAL_SCAN_NODES {
            truncated = true;
            truncation_reason = Some("scan_node_budget");
            break;
        }
        compressed_bytes_scanned += file.ast_payload.len();
        let remaining_decoded_bytes = MAX_STRUCTURAL_SCAN_DECOMPRESSED_BYTES
            .saturating_sub(decompressed_bytes_scanned)
            .min(MAX_CANONICAL_AST_BYTES);
        let Some((root, decoded_bytes)) = decode_ast_limited(
            &file.ast_payload,
            &file.structural_hash,
            remaining_decoded_bytes,
        )?
        else {
            truncated = true;
            truncation_reason = Some("scan_decompressed_byte_budget");
            break;
        };
        decompressed_bytes_scanned += decoded_bytes;
        let actual_nodes = count_nodes(&root);
        if nodes_scanned.saturating_add(actual_nodes) > MAX_STRUCTURAL_SCAN_NODES {
            truncated = true;
            truncation_reason = Some("scan_node_budget");
            break;
        }
        nodes_scanned += actual_nodes;
        let path = file.path.as_str().to_owned();
        let mut ordinal = 0u64;
        let completed = visit_nodes_until(&root, &mut ordinal, &mut |node, node_ordinal| {
            if node.node_type() == node_type {
                if matches.len() == limit {
                    truncated = true;
                    truncation_reason = Some("result_limit");
                    return false;
                }
                matches.push(StructuralSearchMatch {
                    path: path.clone(),
                    node_ordinal,
                    field: node.field().map(str::to_owned),
                    value: String::from_utf8_lossy(node.value()).into_owned(),
                });
            }
            true
        });
        files_scanned += 1;
        after_path = Some(path);
        if !completed {
            break;
        }
    }
    Ok(Some(StructuralSearchResult {
        generation,
        revision,
        coverage: if excluded_paths == 0 {
            "complete_published_snapshot"
        } else {
            "partial_excluded_paths"
        },
        excluded_paths,
        node_type: node_type.to_owned(),
        matches,
        truncated,
        truncation_reason,
        files_scanned,
    }))
}

/// Find exact identifier spellings and return their nearest enclosing
/// declaration ASTs, bounded by file, node, byte, result and response budgets.
pub async fn get_current_symbol_context(
    store: &TursoSnapshotStore,
    symbol: &str,
    requested_limit: usize,
    requested_nodes: usize,
    requested_token_budget: usize,
) -> Result<Option<SymbolContextResult>> {
    if symbol.is_empty() || symbol.len() > 512 {
        bail!("symbol query must contain 1 to 512 bytes");
    }
    if !(MIN_CONTEXT_TOKEN_BUDGET..=MAX_CONTEXT_TOKEN_BUDGET).contains(&requested_token_budget) {
        bail!("context token budget must be between 2048 and 262144");
    }
    let Some((generation, revision)) = store.current_snapshot_identity().await? else {
        return Ok(None);
    };
    let excluded_paths = store.current_excluded_paths().await?.len();
    let limit = requested_limit.clamp(1, 50);
    let node_budget = requested_nodes.clamp(1, 10_000);
    let mut result = SymbolContextResult {
        generation,
        revision,
        query: symbol.to_owned(),
        coverage: if excluded_paths == 0 {
            "complete_published_snapshot"
        } else {
            "partial_excluded_paths"
        },
        excluded_paths,
        resolution: "syntactic_exact_identifier; enclosing_declaration_context",
        contexts: Vec::new(),
        token_budget: requested_token_budget.min(MAX_RESPONSE_BYTES),
        budget_basis: "utf8_response_bytes_upper_bound_for_byte_fallback_tokenizers",
        truncated: false,
    };
    let mut files_scanned = 0usize;
    let mut nodes_scanned = 0u64;
    let mut compressed_bytes_scanned = 0usize;
    let mut decompressed_bytes_scanned = 0usize;
    let mut remaining_nodes = node_budget;
    let mut after_path: Option<String> = None;
    let mut seen_contexts = std::collections::BTreeSet::new();
    loop {
        if files_scanned >= MAX_STRUCTURAL_SCAN_FILES {
            result.truncated = !store
                .snapshot_file_page(generation, after_path.as_deref(), 1)
                .await?
                .is_empty();
            break;
        }
        let mut page = store
            .snapshot_file_page(generation, after_path.as_deref(), 1)
            .await?;
        let Some(file) = page.pop() else {
            break;
        };
        if compressed_bytes_scanned.saturating_add(file.ast_payload.len())
            > MAX_STRUCTURAL_SCAN_COMPRESSED_BYTES
            || nodes_scanned.saturating_add(file.node_count) > MAX_STRUCTURAL_SCAN_NODES
        {
            result.truncated = true;
            break;
        }
        compressed_bytes_scanned += file.ast_payload.len();
        let decoded_budget = MAX_STRUCTURAL_SCAN_DECOMPRESSED_BYTES
            .saturating_sub(decompressed_bytes_scanned)
            .min(MAX_CANONICAL_AST_BYTES);
        let Some((root, decoded_bytes)) =
            decode_ast_limited(&file.ast_payload, &file.structural_hash, decoded_budget)?
        else {
            result.truncated = true;
            break;
        };
        decompressed_bytes_scanned += decoded_bytes;
        let actual_nodes = count_nodes(&root);
        if nodes_scanned.saturating_add(actual_nodes) > MAX_STRUCTURAL_SCAN_NODES {
            result.truncated = true;
            break;
        }
        nodes_scanned += actual_nodes;
        let path = file.path.as_str().to_owned();
        let completed = SymbolContextCollector {
            symbol: symbol.as_bytes(),
            path: &path,
            ordinal: 0,
            declarations: Vec::new(),
            seen: &mut seen_contexts,
            result: &mut result,
            remaining_nodes: &mut remaining_nodes,
            limit,
        }
        .visit(&root);
        files_scanned += 1;
        after_path = Some(path);
        if !completed {
            result.truncated = true;
            break;
        }
    }
    while serde_json::to_vec(&result)?.len() > result.token_budget {
        if result.contexts.pop().is_none() {
            bail!("symbol context metadata exceeds its requested response budget");
        }
        result.truncated = true;
    }
    Ok(Some(result))
}

struct SymbolContextCollector<'tree, 'data> {
    symbol: &'data [u8],
    path: &'data str,
    ordinal: u64,
    declarations: Vec<(&'tree StructuralNode, u64)>,
    seen: &'data mut std::collections::BTreeSet<(String, u64)>,
    result: &'data mut SymbolContextResult,
    remaining_nodes: &'data mut usize,
    limit: usize,
}

impl<'tree, 'data> SymbolContextCollector<'tree, 'data> {
    fn visit(&mut self, node: &'tree StructuralNode) -> bool {
        let current = self.ordinal;
        self.ordinal += 1;
        let is_declaration = matches!(
            node.node_type(),
            "function_item"
                | "function_declaration"
                | "function_definition"
                | "method_definition"
                | "method_declaration"
                | "class_declaration"
                | "class_definition"
                | "struct_item"
                | "impl_item"
                | "trait_item"
                | "module"
                | "mod_item"
        );
        if is_declaration {
            self.declarations.push((node, current));
        }
        if matches!(
            node.node_type(),
            "identifier" | "type_identifier" | "field_identifier"
        ) && node.value() == self.symbol
        {
            let selected = self.declarations.last().copied().unwrap_or((node, current));
            let key = (self.path.to_owned(), selected.1);
            if self.seen.insert(key) {
                if self.result.contexts.len() >= self.limit || *self.remaining_nodes == 0 {
                    return false;
                }
                let total_nodes = count_nodes(selected.0);
                let budget = *self.remaining_nodes;
                let ast = render_node(selected.0, self.remaining_nodes);
                let rendered_nodes = budget.saturating_sub(*self.remaining_nodes);
                self.result.contexts.push(SymbolContextFragment {
                    path: self.path.to_owned(),
                    selector: selected.1,
                    node_type: selected.0.node_type().to_owned(),
                    ast,
                });
                if total_nodes > rendered_nodes as u64 {
                    self.result.truncated = true;
                    return false;
                }
            }
        }
        for child in node.children() {
            if !self.visit(child) {
                return false;
            }
        }
        if is_declaration {
            self.declarations.pop();
        }
        true
    }
}

fn decode_ast(payload: &[u8], expected_hash: &[u8; 32]) -> Result<StructuralNode> {
    decode_ast_limited(payload, expected_hash, MAX_CANONICAL_AST_BYTES)?
        .map(|(root, _)| root)
        .ok_or_else(|| anyhow::anyhow!("stored AST exceeds the query byte limit"))
}

fn decode_ast_limited(
    payload: &[u8],
    expected_hash: &[u8; 32],
    max_bytes: usize,
) -> Result<Option<(StructuralNode, usize)>> {
    let mut decoder = zstd::stream::read::Decoder::new(Cursor::new(payload))?;
    let mut canonical = Vec::new();
    decoder
        .by_ref()
        .take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut canonical)?;
    if canonical.len() > max_bytes {
        return Ok(None);
    }
    if blake3::hash(&canonical).as_bytes() != expected_hash {
        bail!("stored AST failed structural hash verification");
    }
    let (_format, root) = StructuralNode::from_canonical_bytes(&canonical)
        .context("decoding stored structural AST")?;
    Ok(Some((root, canonical.len())))
}

fn hex_hash(hash: &[u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn count_nodes(node: &StructuralNode) -> u64 {
    1 + node.children().iter().map(count_nodes).sum::<u64>()
}

fn find_preorder_node<'a>(
    node: &'a StructuralNode,
    target: u64,
    ordinal: &mut u64,
) -> Option<&'a StructuralNode> {
    if *ordinal == target {
        return Some(node);
    }
    *ordinal += 1;
    node.children()
        .iter()
        .find_map(|child| find_preorder_node(child, target, ordinal))
}

fn visit_nodes_until(
    node: &StructuralNode,
    ordinal: &mut u64,
    emit: &mut impl FnMut(&StructuralNode, u64) -> bool,
) -> bool {
    let current = *ordinal;
    *ordinal += 1;
    if !emit(node, current) {
        return false;
    }
    for child in node.children() {
        if !visit_nodes_until(child, ordinal, emit) {
            return false;
        }
    }
    true
}

pub async fn verify_current_snapshot(store: &TursoSnapshotStore) -> Result<usize> {
    store.integrity_check().await?;
    let files = store.current_files().await?;
    for path in files.keys() {
        get_current_ast(store, Path::new(path), 1)
            .await?
            .with_context(|| format!("file {path} disappeared from the pinned snapshot"))?;
    }
    Ok(files.len())
}

pub async fn get_historical_ast(
    store: &TursoHistoryStore,
    commit: &CommitId,
    path: &str,
    max_nodes: usize,
) -> Result<Option<HistoricalAstQueryResult>> {
    get_historical_ast_with_options(store, commit, path, max_nodes, IndexingOptions::default())
        .await
}

pub async fn get_historical_ast_with_options(
    store: &TursoHistoryStore,
    commit: &CommitId,
    path: &str,
    max_nodes: usize,
    options: IndexingOptions,
) -> Result<Option<HistoricalAstQueryResult>> {
    let expected_parser =
        crate::application::historical_indexing::historical_parser_identity_with_options(
            path, options,
        );
    let Some(file) = store
        .historical_ast_for_parser(commit, path, expected_parser.as_deref())
        .await?
    else {
        return Ok(None);
    };
    let mut decoder = zstd::stream::read::Decoder::new(Cursor::new(&file.compressed_payload))?;
    let mut canonical = Vec::new();
    decoder
        .by_ref()
        .take((MAX_CANONICAL_AST_BYTES + 1) as u64)
        .read_to_end(&mut canonical)?;
    if canonical.len() > MAX_CANONICAL_AST_BYTES {
        bail!("stored AST exceeds the query byte limit");
    }
    if *blake3::hash(&canonical).as_bytes() != file.structural_hash {
        bail!("stored AST failed structural hash verification");
    }
    let (_format, root) = StructuralNode::from_canonical_bytes(&canonical)
        .context("decoding historical structural AST")?;
    let mut remaining = max_nodes.max(1);
    let ast = render_node(&root, &mut remaining);
    Ok(Some(HistoricalAstQueryResult {
        commit: commit.as_str().to_owned(),
        path: path.to_owned(),
        structural_hash: file
            .structural_hash
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        source_bytes: file.source_bytes,
        node_count: file.node_count,
        parser_identity: file.parser_identity,
        ast,
        truncated: file.node_count as usize > max_nodes.max(1),
    }))
}

fn render_node(node: &StructuralNode, remaining: &mut usize) -> Value {
    if *remaining == 0 {
        return Value::Null;
    }
    *remaining -= 1;
    let mut children = Vec::new();
    for child in node.children() {
        if *remaining == 0 {
            break;
        }
        children.push(render_node(child, remaining));
    }
    json!({
        "type": node.node_type(),
        "field": node.field(),
        "value": String::from_utf8_lossy(node.value()),
        "children": children,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::indexing::index_worktree;
    use std::fs;

    #[tokio::test]
    async fn current_ast_query_verifies_hash_and_obeys_node_budget() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::write(root.path().join("lib.rs"), "fn value() { 7 }\n").unwrap();
        let store = TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
            .await
            .unwrap();
        index_worktree(&store, root.path(), "worktree-1")
            .await
            .unwrap();
        let result = get_current_ast(&store, Path::new("lib.rs"), 2)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.generation, 1);
        assert!(result.truncated);
        assert_eq!(result.ast["type"], "source_file");
        assert!(result.node_count > 2);
    }

    #[tokio::test]
    async fn symbol_search_is_generation_pinned_bounded_and_explicitly_syntactic() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("lib.rs"),
            "fn target() {}\nfn caller() { target(); }\n",
        )
        .unwrap();
        let store = TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
            .await
            .unwrap();
        index_worktree(&store, root.path(), "revision-a")
            .await
            .unwrap();

        let result = find_current_symbol(&store, "target", 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.generation, 1);
        assert_eq!(result.revision, "revision-a");
        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0].path, "lib.rs");
        assert_eq!(result.matches[0].resolution, "syntactic_unresolved");
        assert_eq!(result.resolution, "syntactic_exact_identifier");
        assert!(result.truncated);
        assert!(result.matches[0].node_type.ends_with("identifier"));
    }

    #[tokio::test]
    async fn subtree_and_structural_search_are_generation_pinned_and_bounded() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("lib.rs"),
            "fn first() { call(); }\nfn second() {}\n",
        )
        .unwrap();
        let store = TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
            .await
            .unwrap();
        index_worktree(&store, root.path(), "revision-a")
            .await
            .unwrap();

        let subtree = get_current_subtree(&store, "lib.rs", 0, 2)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(subtree.generation, 1);
        assert_eq!(subtree.revision, "revision-a");
        assert_eq!(subtree.path, "lib.rs");
        assert_eq!(subtree.ast["type"], "source_file");
        assert!(subtree.truncated);
        assert!(
            get_current_subtree(&store, "lib.rs", u64::MAX, 10)
                .await
                .unwrap()
                .is_none()
        );

        let matches = search_current_structure(&store, "function_item", 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(matches.generation, 1);
        assert_eq!(matches.revision, "revision-a");
        assert_eq!(matches.files_scanned, 1);
        assert_eq!(matches.matches.len(), 1);
        assert!(matches.truncated);
        assert_eq!(matches.matches[0].path, "lib.rs");
    }

    #[tokio::test]
    async fn symbol_context_returns_unique_enclosing_declarations_with_provenance() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("lib.rs"),
            "fn validate() {}\nfn caller() { validate(); validate(); }\nfn other() { validate(); }\n",
        )
        .unwrap();
        let store = TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
            .await
            .unwrap();
        index_worktree(&store, root.path(), "revision-context")
            .await
            .unwrap();

        let result = get_current_symbol_context(&store, "validate", 2, 1_000, 8_192)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.generation, 1);
        assert_eq!(result.revision, "revision-context");
        assert_eq!(result.contexts.len(), 2);
        assert!(result.truncated);
        assert!(
            result
                .contexts
                .iter()
                .all(|context| context.path == "lib.rs")
        );
        assert_eq!(result.contexts[0].ast["type"], "function_item");
        assert!(serde_json::to_vec(&result).unwrap().len() <= result.token_budget);
        assert_eq!(
            result.budget_basis,
            "utf8_response_bytes_upper_bound_for_byte_fallback_tokenizers"
        );

        let node_limited = get_current_symbol_context(&store, "validate", 10, 1, 8_192)
            .await
            .unwrap()
            .unwrap();
        assert!(node_limited.truncated);

        fs::write(
            root.path().join("large.rs"),
            format!(
                "fn huge_validate() {{ let payload = \"{}\"; }}",
                "x".repeat(5_000)
            ),
        )
        .unwrap();
        index_worktree(&store, root.path(), "revision-context-large")
            .await
            .unwrap();
        let byte_bounded = get_current_symbol_context(&store, "huge_validate", 10, 10_000, 2_048)
            .await
            .unwrap()
            .unwrap();
        assert!(byte_bounded.truncated);
        assert!(serde_json::to_vec(&byte_bounded).unwrap().len() <= 2_048);
    }
}
