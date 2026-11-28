//! On-demand structural diffs between immutable historical AST snapshots.

use crate::{
    application::{
        historical_indexing::historical_parser_identity_with_options, indexing::IndexingOptions,
    },
    diff_domain::{StructuralOperation, apply, diff},
    history_domain::CommitId,
    history_storage::TursoHistoryStore,
    structural_domain::{StructuralFormat, StructuralNode},
};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::io::{Cursor, Read};

const MAX_AST_BYTES: usize = 64 * 1024 * 1024;
const MAX_DIFF_OPERATIONS: usize = 10_000;
const MAX_DIFF_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct StructuralNodeView {
    pub node_type: String,
    pub field: Option<String>,
    /// Hex-encoded canonical node value, including non-UTF-8 bytes.
    pub value_hex: String,
    pub children: Vec<StructuralNodeView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StructuralDiffOperation {
    pub operation: &'static str,
    /// Preorder child-index path to the affected node or parent.
    pub path: Vec<u32>,
    pub index: Option<u32>,
    pub destination: Option<u32>,
    pub order: Option<Vec<u32>>,
    pub node_type: Option<String>,
    pub field: Option<String>,
    pub value_hex: Option<String>,
    pub subtree_hash: Option<String>,
    /// Full normalized subtree payload for insert/replace operations.
    pub subtree: Option<StructuralNodeView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StructuralDiffResult {
    pub from_commit: String,
    pub to_commit: String,
    pub path: String,
    pub source_hash: String,
    pub target_hash: String,
    pub verified_target_hash: String,
    pub operation_count: usize,
    pub operations: Vec<StructuralDiffOperation>,
    pub truncated: bool,
    /// True only when the returned operations contain the complete, applicable patch.
    pub reconstructable: bool,
}

/// Compute a bounded presentation of a historical diff on demand. The delta
/// is validated by applying it and comparing the resulting tree to the target.
/// Deltas are not persisted by this operation.
pub async fn get_historical_structural_diff(
    store: &TursoHistoryStore,
    from_commit: &CommitId,
    to_commit: &CommitId,
    path: &str,
    max_operations: usize,
    options: IndexingOptions,
) -> Result<Option<StructuralDiffResult>> {
    let Some(parser_identity) = historical_parser_identity_with_options(path, options) else {
        return Ok(None);
    };
    let Some(source) = store
        .historical_ast_for_parser(from_commit, path, Some(&parser_identity))
        .await?
    else {
        return Ok(None);
    };
    let Some(target) = store
        .historical_ast_for_parser(to_commit, path, Some(&parser_identity))
        .await?
    else {
        return Ok(None);
    };
    if source.parser_identity != target.parser_identity {
        bail!("historical AST parser identities differ");
    }

    let (source_format, source_root) =
        decode_ast(&source.compressed_payload, &source.structural_hash)?;
    let (target_format, target_root) =
        decode_ast(&target.compressed_payload, &target.structural_hash)?;
    if source_format != target_format {
        bail!("historical AST structural formats differ");
    }

    let delta = diff(&source_root, &target_root, &source_format);
    let reconstructed = apply(&source_root, &delta, &source_format)
        .context("applying generated structural diff")?;
    let verified_target_hash = reconstructed.structural_hash(&source_format);
    let target_hash = target_root.structural_hash(&target_format);
    if verified_target_hash != target_hash || delta.target_hash != target_hash {
        bail!("structural diff failed target hash verification");
    }

    let operation_count = delta.operations.len();
    let limit = max_operations.min(MAX_DIFF_OPERATIONS);
    let mut operations = Vec::new();
    let mut response_bytes = 0usize;
    for operation in delta.operations.iter().take(limit) {
        if estimate_operation_bytes(operation)
            > MAX_DIFF_RESPONSE_BYTES.saturating_sub(response_bytes)
        {
            break;
        }
        let view = operation_view(operation, &source_format);
        let encoded_bytes = serde_json::to_vec(&view)?.len();
        if encoded_bytes > MAX_DIFF_RESPONSE_BYTES.saturating_sub(response_bytes) {
            break;
        }
        response_bytes += encoded_bytes;
        operations.push(view);
    }
    let truncated = operations.len() < operation_count;
    Ok(Some(StructuralDiffResult {
        from_commit: from_commit.as_str().to_owned(),
        to_commit: to_commit.as_str().to_owned(),
        path: path.to_owned(),
        source_hash: hex(&delta.source_hash),
        target_hash: hex(&delta.target_hash),
        verified_target_hash: hex(&verified_target_hash),
        operation_count,
        operations,
        truncated,
        reconstructable: !truncated,
    }))
}

fn decode_ast(
    payload: &[u8],
    expected_hash: &[u8; 32],
) -> Result<(StructuralFormat, StructuralNode)> {
    let mut decoder = zstd::stream::read::Decoder::new(Cursor::new(payload))?;
    let mut canonical = Vec::new();
    decoder
        .by_ref()
        .take((MAX_AST_BYTES + 1) as u64)
        .read_to_end(&mut canonical)?;
    if canonical.len() > MAX_AST_BYTES {
        bail!("stored AST exceeds the diff byte limit");
    }
    let (format, root) = StructuralNode::from_canonical_bytes(&canonical)
        .context("decoding historical structural AST for diff")?;
    if &root.structural_hash(&format) != expected_hash {
        bail!("stored historical AST failed structural hash verification");
    }
    Ok((format, root))
}

fn operation_view(
    operation: &StructuralOperation,
    format: &StructuralFormat,
) -> StructuralDiffOperation {
    match operation {
        StructuralOperation::ReplaceSubtree { path, replacement } => StructuralDiffOperation {
            operation: "replace_subtree",
            path: path.clone(),
            index: None,
            destination: None,
            order: None,
            node_type: Some(replacement.node_type().to_owned()),
            field: replacement.field().map(str::to_owned),
            value_hex: None,
            subtree_hash: Some(hex(&replacement.structural_hash(format))),
            subtree: Some(node_view(replacement)),
        },
        StructuralOperation::UpdateNode {
            path,
            node_type,
            field,
            value,
        } => StructuralDiffOperation {
            operation: "update_node",
            path: path.clone(),
            index: None,
            destination: None,
            order: None,
            node_type: Some(node_type.clone()),
            field: field.clone(),
            value_hex: Some(hex(value)),
            subtree_hash: None,
            subtree: None,
        },
        StructuralOperation::DeleteChild { parent, index } => StructuralDiffOperation {
            operation: "delete_child",
            path: parent.clone(),
            index: Some(*index),
            destination: None,
            order: None,
            node_type: None,
            field: None,
            value_hex: None,
            subtree_hash: None,
            subtree: None,
        },
        StructuralOperation::InsertChild {
            parent,
            index,
            subtree,
        } => StructuralDiffOperation {
            operation: "insert_child",
            path: parent.clone(),
            index: Some(*index),
            destination: None,
            order: None,
            node_type: Some(subtree.node_type().to_owned()),
            field: subtree.field().map(str::to_owned),
            value_hex: None,
            subtree_hash: Some(hex(&subtree.structural_hash(format))),
            subtree: Some(node_view(subtree)),
        },
        StructuralOperation::MoveChild { parent, from, to } => StructuralDiffOperation {
            operation: "move_child",
            path: parent.clone(),
            index: Some(*from),
            destination: Some(*to),
            order: None,
            node_type: None,
            field: None,
            value_hex: None,
            subtree_hash: None,
            subtree: None,
        },
        StructuralOperation::ReorderChildren { parent, order } => StructuralDiffOperation {
            operation: "reorder_children",
            path: parent.clone(),
            index: None,
            destination: None,
            order: Some(order.clone()),
            node_type: None,
            field: None,
            value_hex: None,
            subtree_hash: None,
            subtree: None,
        },
    }
}

fn node_view(node: &StructuralNode) -> StructuralNodeView {
    StructuralNodeView {
        node_type: node.node_type().to_owned(),
        field: node.field().map(str::to_owned),
        value_hex: hex(node.value()),
        children: node.children().iter().map(node_view).collect(),
    }
}

fn estimate_operation_bytes(operation: &StructuralOperation) -> usize {
    match operation {
        StructuralOperation::ReplaceSubtree { path, replacement } => 128usize
            .saturating_add(path.len().saturating_mul(4))
            .saturating_add(estimate_node_view_bytes(replacement)),
        StructuralOperation::UpdateNode {
            path,
            node_type,
            field,
            value,
        } => 128usize
            .saturating_add(path.len().saturating_mul(4))
            .saturating_add(node_type.len())
            .saturating_add(field.as_ref().map_or(0, String::len))
            .saturating_add(value.len().saturating_mul(2)),
        StructuralOperation::DeleteChild { parent, .. } => {
            128usize.saturating_add(parent.len().saturating_mul(4))
        }
        StructuralOperation::InsertChild {
            parent, subtree, ..
        } => 128usize
            .saturating_add(parent.len().saturating_mul(4))
            .saturating_add(estimate_node_view_bytes(subtree)),
        StructuralOperation::MoveChild { parent, .. } => {
            128usize.saturating_add(parent.len().saturating_mul(4))
        }
        StructuralOperation::ReorderChildren { parent, order } => 128usize
            .saturating_add(parent.len().saturating_mul(4))
            .saturating_add(order.len().saturating_mul(4)),
    }
}

fn estimate_node_view_bytes(node: &StructuralNode) -> usize {
    let own = node
        .node_type()
        .len()
        .saturating_add(node.field().map_or(0, str::len))
        .saturating_add(node.value().len().saturating_mul(2))
        .saturating_add(48);
    node.children().iter().fold(own, |total, child| {
        total.saturating_add(estimate_node_view_bytes(child))
    })
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        application::historical_indexing::index_git_history, history_storage::TursoHistoryStore,
    };
    use std::{path::Path, process::Command};

    fn git(path: &Path, args: &[&str]) {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    fn oid(path: &Path, revision: &str) -> CommitId {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["rev-parse", revision])
            .output()
            .unwrap();
        CommitId::parse(String::from_utf8(output.stdout).unwrap().trim()).unwrap()
    }

    #[tokio::test]
    async fn computes_bounded_verified_diff_between_historical_commits() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        std::fs::write(repo.join("main.rs"), "fn old() { 1 }\nfn removed() {}\n").unwrap();
        git(&repo, &["add", "main.rs"]);
        git(&repo, &["commit", "--quiet", "-m", "first"]);
        let from = oid(&repo, "HEAD");
        std::fs::write(
            repo.join("main.rs"),
            "fn new() { 2 }\nfn added() {}\nfn third() {}\n",
        )
        .unwrap();
        git(&repo, &["add", "main.rs"]);
        git(&repo, &["commit", "--quiet", "-m", "second"]);
        let to = oid(&repo, "HEAD");
        let store = TursoHistoryStore::open(dir.path().join("history.cqdb").to_str().unwrap())
            .await
            .unwrap();
        index_git_history(&repo, &store).await.unwrap();

        let result = get_historical_structural_diff(
            &store,
            &from,
            &to,
            "main.rs",
            1,
            IndexingOptions::default(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.from_commit, from.as_str());
        assert_eq!(result.to_commit, to.as_str());
        assert_eq!(result.path, "main.rs");
        assert!(result.operation_count > 1);
        assert_eq!(result.operations.len(), 1);
        assert!(result.truncated);
        assert!(!result.reconstructable);
        assert_eq!(result.target_hash, result.verified_target_hash);

        let full = get_historical_structural_diff(
            &store,
            &from,
            &to,
            "main.rs",
            10_000,
            IndexingOptions::default(),
        )
        .await
        .unwrap()
        .unwrap();
        let operation_names = full
            .operations
            .iter()
            .map(|operation| operation.operation)
            .collect::<std::collections::BTreeSet<_>>();
        assert!(operation_names.contains("delete_child"));
        assert!(operation_names.contains("insert_child"));
        assert!(full.reconstructable);
        assert!(
            full.operations
                .iter()
                .any(|operation| operation.subtree.is_some())
        );
    }

    #[test]
    fn decoder_rejects_ast_payload_when_persisted_hash_disagrees() {
        let mut parser =
            crate::parser_adapter::TreeSitterAdapter::new(crate::parser_adapter::LanguageId::Rust)
                .unwrap();
        let parsed = parser
            .parse(
                b"fn value() {}",
                crate::structural_domain::NormalizationProfile::Structural,
            )
            .unwrap();
        let canonical = parsed.root.canonical_bytes(&parsed.format);
        let compressed = zstd::stream::encode_all(Cursor::new(canonical), 3).unwrap();
        assert!(decode_ast(&compressed, &[0; 32]).is_err());
    }
}
