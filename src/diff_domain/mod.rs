//! Deterministic, hash-verified structural deltas over immutable syntax trees.

use crate::structural_domain::{IdentityPart, StructuralFormat, StructuralNode};
use std::fmt;

/// Primitive operations are deliberately small and independently applicable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuralOperation {
    ReplaceSubtree {
        path: Vec<u32>,
        replacement: StructuralNode,
    },
    UpdateNode {
        path: Vec<u32>,
        node_type: String,
        field: Option<String>,
        value: Vec<u8>,
    },
    DeleteChild {
        parent: Vec<u32>,
        index: u32,
    },
    InsertChild {
        parent: Vec<u32>,
        index: u32,
        subtree: StructuralNode,
    },
    MoveChild {
        parent: Vec<u32>,
        from: u32,
        to: u32,
    },
    ReorderChildren {
        parent: Vec<u32>,
        order: Vec<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StructuralDelta {
    pub operations: Vec<StructuralOperation>,
    pub source_hash: [u8; 32],
    pub target_hash: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepresentationKind {
    Delta,
    Snapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepresentationChoice {
    pub kind: RepresentationKind,
    pub compressed_bytes: usize,
    pub delta_depth: u32,
}

/// Compare the real compressed byte sizes before choosing a stored form. A
/// maximum chain depth forces a snapshot even when the raw delta is smaller.
pub fn choose_representation(
    source: &StructuralNode,
    target: &StructuralNode,
    delta: &StructuralDelta,
    format: &StructuralFormat,
    current_delta_depth: u32,
    max_delta_depth: u32,
) -> Result<RepresentationChoice, DiffError> {
    if source.structural_hash(format) != delta.source_hash {
        return Err(DiffError::SourceHashMismatch);
    }
    if target.structural_hash(format) != delta.target_hash {
        return Err(DiffError::TargetHashMismatch);
    }
    if apply(source, delta, format)? != *target {
        return Err(DiffError::TargetHashMismatch);
    }
    let snapshot_bytes = zstd::stream::encode_all(target.canonical_bytes(format).as_slice(), 3)
        .map_err(|_| DiffError::EncodingFailure)?
        .len();
    let next_depth = current_delta_depth.saturating_add(1);
    let delta_bytes = zstd::stream::encode_all(delta.canonical_bytes(format).as_slice(), 3)
        .map_err(|_| DiffError::EncodingFailure)?
        .len();
    if next_depth <= max_delta_depth && delta_bytes < snapshot_bytes {
        Ok(RepresentationChoice {
            kind: RepresentationKind::Delta,
            compressed_bytes: delta_bytes,
            delta_depth: next_depth,
        })
    } else {
        Ok(RepresentationChoice {
            kind: RepresentationKind::Snapshot,
            compressed_bytes: snapshot_bytes,
            delta_depth: 0,
        })
    }
}

impl StructuralDelta {
    /// Deterministic compact operation encoding used for cost estimates and
    /// later binary persistence; lengths are explicit and all fields canonical.
    pub fn canonical_bytes(&self, format: &StructuralFormat) -> Vec<u8> {
        let mut out = b"fastcq.delta.v1\0".to_vec();
        out.extend_from_slice(&self.source_hash);
        out.extend_from_slice(&self.target_hash);
        put_u64(&mut out, self.operations.len() as u64);
        for operation in &self.operations {
            match operation {
                StructuralOperation::ReplaceSubtree { path, replacement } => {
                    out.push(0);
                    put_path(&mut out, path);
                    put_bytes(&mut out, &replacement.canonical_bytes(format));
                }
                StructuralOperation::UpdateNode {
                    path,
                    node_type,
                    field,
                    value,
                } => {
                    out.push(1);
                    put_path(&mut out, path);
                    put_bytes(&mut out, node_type.as_bytes());
                    match field {
                        Some(field) => {
                            out.push(1);
                            put_bytes(&mut out, field.as_bytes());
                        }
                        None => out.push(0),
                    }
                    put_bytes(&mut out, value);
                }
                StructuralOperation::DeleteChild { parent, index } => {
                    out.push(2);
                    put_path(&mut out, parent);
                    put_u64(&mut out, u64::from(*index));
                }
                StructuralOperation::InsertChild {
                    parent,
                    index,
                    subtree,
                } => {
                    out.push(3);
                    put_path(&mut out, parent);
                    put_u64(&mut out, u64::from(*index));
                    put_bytes(&mut out, &subtree.canonical_bytes(format));
                }
                StructuralOperation::MoveChild { parent, from, to } => {
                    out.push(4);
                    put_path(&mut out, parent);
                    put_u64(&mut out, u64::from(*from));
                    put_u64(&mut out, u64::from(*to));
                }
                StructuralOperation::ReorderChildren { parent, order } => {
                    out.push(5);
                    put_path(&mut out, parent);
                    put_u64(&mut out, order.len() as u64);
                    for index in order {
                        put_u64(&mut out, u64::from(*index));
                    }
                }
            }
        }
        out
    }
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn put_bytes(out: &mut Vec<u8>, value: &[u8]) {
    put_u64(out, value.len() as u64);
    out.extend_from_slice(value);
}
fn put_path(out: &mut Vec<u8>, path: &[u32]) {
    put_u64(out, path.len() as u64);
    for index in path {
        put_u64(out, u64::from(*index));
    }
}

pub fn diff(
    source: &StructuralNode,
    target: &StructuralNode,
    format: &StructuralFormat,
) -> StructuralDelta {
    let mut operations = Vec::new();
    diff_at(source, target, format, &mut Vec::new(), &mut operations);
    StructuralDelta {
        operations,
        source_hash: source.structural_hash(format),
        target_hash: target.structural_hash(format),
    }
}

fn diff_at(
    source: &StructuralNode,
    target: &StructuralNode,
    format: &StructuralFormat,
    path: &mut Vec<u32>,
    out: &mut Vec<StructuralOperation>,
) {
    if source.structural_hash(format) == target.structural_hash(format) {
        return;
    }
    if source.node_type() != target.node_type()
        || source.field() != target.field()
        || source.value() != target.value()
    {
        out.push(StructuralOperation::UpdateNode {
            path: path.clone(),
            node_type: target.node_type().to_owned(),
            field: target.field().map(str::to_owned),
            value: target.value().to_vec(),
        });
    }

    let old_hashes: Vec<_> = source
        .children()
        .iter()
        .map(|n| n.structural_hash(format))
        .collect();
    let new_hashes: Vec<_> = target
        .children()
        .iter()
        .map(|n| n.structural_hash(format))
        .collect();
    // Ambiguous duplicate subtrees cannot be matched safely by identity. Replace
    // the smallest parent rather than inventing a nondeterministic move.
    if has_duplicates(&old_hashes) || has_duplicates(&new_hashes) {
        out.push(StructuralOperation::ReplaceSubtree {
            path: path.clone(),
            replacement: target.clone(),
        });
        return;
    }

    // Same arity with non-permutation changes represents in-place edits.
    // Preserve positional correspondence so literal changes remain granular.
    let old_set: std::collections::BTreeSet<_> = old_hashes.iter().copied().collect();
    let new_set: std::collections::BTreeSet<_> = new_hashes.iter().copied().collect();
    if old_hashes.len() == new_hashes.len() && old_set == new_set && old_hashes != new_hashes {
        if old_hashes.len() > 2 {
            let order = new_hashes
                .iter()
                .map(|hash| {
                    old_hashes
                        .iter()
                        .position(|old| old == hash)
                        .expect("same hash set") as u32
                })
                .collect();
            out.push(StructuralOperation::ReorderChildren {
                parent: path.clone(),
                order,
            });
        } else {
            let mut current = old_hashes.clone();
            for (to, wanted) in new_hashes.iter().enumerate() {
                if current[to] != *wanted {
                    let from = current
                        .iter()
                        .position(|hash| hash == wanted)
                        .expect("same hash set");
                    out.push(StructuralOperation::MoveChild {
                        parent: path.clone(),
                        from: from as u32,
                        to: to as u32,
                    });
                    let item = current.remove(from);
                    current.insert(to, item);
                }
            }
        }
        return;
    }
    if old_hashes.len() == new_hashes.len() && old_set != new_set {
        for (index, (left, right)) in source.children().iter().zip(target.children()).enumerate() {
            path.push(index as u32);
            diff_at(left, right, format, path, out);
            path.pop();
        }
        return;
    }

    let new_set: std::collections::BTreeSet<_> = new_hashes.iter().copied().collect();
    for index in (0..old_hashes.len()).rev() {
        if !new_set.contains(&old_hashes[index]) {
            out.push(StructuralOperation::DeleteChild {
                parent: path.clone(),
                index: index as u32,
            });
        }
    }
    let mut current: Vec<_> = old_hashes
        .iter()
        .copied()
        .filter(|h| new_set.contains(h))
        .collect();
    for (target_index, target_hash) in new_hashes.iter().enumerate() {
        if let Some(existing_index) = current.iter().position(|hash| hash == target_hash) {
            if existing_index != target_index {
                out.push(StructuralOperation::MoveChild {
                    parent: path.clone(),
                    from: existing_index as u32,
                    to: target_index as u32,
                });
                let item = current.remove(existing_index);
                current.insert(target_index, item);
            }
        } else {
            out.push(StructuralOperation::InsertChild {
                parent: path.clone(),
                index: target_index as u32,
                subtree: target.children()[target_index].clone(),
            });
            current.insert(target_index, *target_hash);
        }
    }
}

fn has_duplicates(hashes: &[[u8; 32]]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    hashes.iter().any(|hash| !seen.insert(*hash))
}

pub fn apply(
    source: &StructuralNode,
    delta: &StructuralDelta,
    format: &StructuralFormat,
) -> Result<StructuralNode, DiffError> {
    if source.structural_hash(format) != delta.source_hash {
        return Err(DiffError::SourceHashMismatch);
    }
    let mut result = source.clone();
    for operation in &delta.operations {
        match operation {
            StructuralOperation::ReplaceSubtree { path, replacement } => {
                replace_at(&mut result, path, replacement.clone())?
            }
            StructuralOperation::UpdateNode {
                path,
                node_type,
                field,
                value,
            } => {
                let node = node_at_mut(&mut result, path)?;
                let ty = IdentityPart::new(node_type.clone())
                    .map_err(|_| DiffError::InvalidOperation)?;
                let field = field
                    .as_ref()
                    .map(|s| IdentityPart::new(s.clone()))
                    .transpose()
                    .map_err(|_| DiffError::InvalidOperation)?;
                *node = StructuralNode::new(ty, field, value.clone(), node.children().to_vec());
            }
            StructuralOperation::DeleteChild { parent, index } => {
                let children = node_at_mut(&mut result, parent)?.children_mut();
                if *index as usize >= children.len() {
                    return Err(DiffError::InvalidPath);
                }
                children.remove(*index as usize);
            }
            StructuralOperation::InsertChild {
                parent,
                index,
                subtree,
            } => {
                let children = node_at_mut(&mut result, parent)?.children_mut();
                if *index as usize > children.len() {
                    return Err(DiffError::InvalidPath);
                }
                children.insert(*index as usize, subtree.clone());
            }
            StructuralOperation::MoveChild { parent, from, to } => {
                let children = node_at_mut(&mut result, parent)?.children_mut();
                if *from as usize >= children.len() || *to as usize >= children.len() {
                    return Err(DiffError::InvalidPath);
                }
                let item = children.remove(*from as usize);
                children.insert(*to as usize, item);
            }
            StructuralOperation::ReorderChildren { parent, order } => {
                let children = node_at_mut(&mut result, parent)?.children_mut();
                if order.len() != children.len() {
                    return Err(DiffError::InvalidOperation);
                }
                let original = children.clone();
                let mut reordered = Vec::with_capacity(order.len());
                let mut seen = std::collections::BTreeSet::new();
                for index in order {
                    if *index as usize >= original.len() || !seen.insert(*index) {
                        return Err(DiffError::InvalidOperation);
                    }
                    reordered.push(original[*index as usize].clone());
                }
                *children = reordered;
            }
        }
    }
    if result.structural_hash(format) != delta.target_hash {
        return Err(DiffError::TargetHashMismatch);
    }
    Ok(result)
}

fn replace_at(
    root: &mut StructuralNode,
    path: &[u32],
    replacement: StructuralNode,
) -> Result<(), DiffError> {
    let Some((&index, parent_path)) = path.split_last() else {
        *root = replacement;
        return Ok(());
    };
    let parent = node_at_mut(root, parent_path)?;
    let child = parent
        .children_mut()
        .get_mut(index as usize)
        .ok_or(DiffError::InvalidPath)?;
    *child = replacement;
    Ok(())
}
fn node_at_mut<'a>(
    mut node: &'a mut StructuralNode,
    path: &[u32],
) -> Result<&'a mut StructuralNode, DiffError> {
    for index in path {
        node = node
            .children_mut()
            .get_mut(*index as usize)
            .ok_or(DiffError::InvalidPath)?;
    }
    Ok(node)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffError {
    SourceHashMismatch,
    TargetHashMismatch,
    InvalidPath,
    InvalidOperation,
    EncodingFailure,
}
impl fmt::Display for DiffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceHashMismatch => f.write_str("delta source hash does not match"),
            Self::TargetHashMismatch => f.write_str("delta result hash does not match"),
            Self::InvalidPath => f.write_str("delta contains an invalid node path"),
            Self::InvalidOperation => f.write_str("delta contains an invalid structural operation"),
            Self::EncodingFailure => f.write_str("could not compress structural representation"),
        }
    }
}
impl std::error::Error for DiffError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structural_domain::NormalizationProfile;
    fn node(kind: &str, value: &[u8], children: Vec<StructuralNode>) -> StructuralNode {
        StructuralNode::new(
            IdentityPart::new(kind).unwrap(),
            None,
            value.to_vec(),
            children,
        )
    }
    fn format() -> StructuralFormat {
        StructuralFormat::new(
            IdentityPart::new("v1").unwrap(),
            IdentityPart::new("rust").unwrap(),
            IdentityPart::new("grammar").unwrap(),
            NormalizationProfile::Structural,
        )
    }
    fn round_trip(old: StructuralNode, new: StructuralNode) -> StructuralDelta {
        let f = format();
        let d = diff(&old, &new, &f);
        assert_eq!(apply(&old, &d, &f).unwrap(), new);
        d
    }
    #[test]
    fn value_update_is_deterministic_and_reconstructs_hash() {
        let old = node("file", b"", vec![node("literal", b"1", vec![])]);
        let new = node("file", b"", vec![node("literal", b"2", vec![])]);
        let d = round_trip(old.clone(), new);
        assert_eq!(
            d,
            diff(
                &old,
                &node("file", b"", vec![node("literal", b"2", vec![])]),
                &format()
            )
        );
        assert!(matches!(
            d.operations[0],
            StructuralOperation::UpdateNode { .. }
        ));
    }
    #[test]
    fn insertion_and_deletion_are_explicit() {
        let old = node("file", b"", vec![node("a", b"", vec![])]);
        let added = node(
            "file",
            b"",
            vec![node("a", b"", vec![]), node("b", b"", vec![])],
        );
        let d = round_trip(old, added);
        assert!(
            d.operations
                .iter()
                .any(|op| matches!(op, StructuralOperation::InsertChild { .. }))
        );
        let removed = node("file", b"", vec![node("b", b"", vec![])]);
        let d = round_trip(
            node(
                "file",
                b"",
                vec![node("a", b"", vec![]), node("b", b"", vec![])],
            ),
            removed,
        );
        assert!(
            d.operations
                .iter()
                .any(|op| matches!(op, StructuralOperation::DeleteChild { .. }))
        );
    }
    #[test]
    fn reorder_is_represented_as_move() {
        let a = node("a", b"", vec![]);
        let b = node("b", b"", vec![]);
        let d = round_trip(
            node("file", b"", vec![a.clone(), b.clone()]),
            node("file", b"", vec![b, a]),
        );
        assert!(
            d.operations
                .iter()
                .any(|op| matches!(op, StructuralOperation::MoveChild { .. }))
        );
    }
    #[test]
    fn larger_permutation_is_represented_as_reorder() {
        let a = node("a", b"", vec![]);
        let b = node("b", b"", vec![]);
        let c = node("c", b"", vec![]);
        let d = round_trip(
            node("file", b"", vec![a.clone(), b.clone(), c.clone()]),
            node("file", b"", vec![c, a, b]),
        );
        assert!(
            d.operations
                .iter()
                .any(|op| matches!(op, StructuralOperation::ReorderChildren { .. }))
        );
    }
    #[test]
    fn representation_choice_compares_compressed_sizes_and_caps_delta_depth() {
        let format = format();
        let source = node("file", b"", vec![node("literal", b"1", vec![])]);
        let target = node("file", b"", vec![node("literal", b"2", vec![])]);
        let delta = diff(&source, &target, &format);
        let allowed = choose_representation(&source, &target, &delta, &format, 0, 4).unwrap();
        let capped = choose_representation(&source, &target, &delta, &format, 4, 4).unwrap();
        assert_eq!(capped.kind, RepresentationKind::Snapshot);
        assert_eq!(capped.delta_depth, 0);
        assert!(allowed.compressed_bytes > 0);
        assert!(capped.compressed_bytes > 0);
    }
    #[test]
    fn type_change_updates_smallest_node() {
        let old = node(
            "file",
            b"",
            vec![node("block", b"", vec![node("a", b"", vec![])])],
        );
        let new = node(
            "file",
            b"",
            vec![node("block", b"", vec![node("b", b"", vec![])])],
        );
        let d = round_trip(old, new);
        assert!(d.operations.iter().any(
            |op| matches!(op, StructuralOperation::UpdateNode { path, node_type, .. } if path == &[0,0] && node_type == "b")
        ));
    }
    #[test]
    fn rejects_wrong_source_hash() {
        let old = node("a", b"1", vec![]);
        let new = node("a", b"2", vec![]);
        let f = format();
        let d = diff(&old, &new, &f);
        assert_eq!(apply(&new, &d, &f), Err(DiffError::SourceHashMismatch));
    }
}
