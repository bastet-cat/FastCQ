//! Revision-scoped symbols and evidence-bearing syntactic/resolved relations.

use crate::impact_domain::{
    EvidenceLocation, ImpactConfidence, ImpactCoverage, ImpactEdge, ImpactLimits, ImpactResult,
    NodeId, trace_impact_with_coverage,
};
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum SymbolKind {
    Function,
    Method,
    Class,
    Type,
    Variable,
    Module,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RelationKind {
    Call,
    Reference,
    Import,
    TypeUse,
    ModuleDependency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RelationResolution {
    Resolved,
    SyntacticInference,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolId(String);

impl SymbolId {
    pub fn parse(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self(value.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolDefinition {
    pub id: SymbolId,
    pub name: String,
    pub kind: SymbolKind,
    pub language: String,
    pub file: String,
    pub scope: Vec<String>,
    pub signature: Vec<u8>,
    pub start_byte: u64,
    pub end_byte: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolDefinitionInput {
    pub name: String,
    pub kind: SymbolKind,
    pub language: String,
    pub file: String,
    pub scope: Vec<String>,
    pub signature: Vec<u8>,
    pub start_byte: u64,
    pub end_byte: u64,
}

/// Conservative parser-only extraction. The adapter intentionally does not
/// claim name resolution or type checking; candidate call edges are marked as
/// syntactic inference and must not be presented as resolved references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntacticSymbolExtraction {
    pub index: RevisionSymbolIndex,
    pub has_syntax_errors: bool,
    pub definitions: usize,
    pub call_candidates: usize,
    pub unresolved_calls: usize,
}

#[derive(Debug)]
pub enum SymbolExtractionError {
    Parser(String),
    InvalidSourceRange,
}

impl std::fmt::Display for SymbolExtractionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parser(error) => write!(f, "Rust parser setup failed: {error}"),
            Self::InvalidSourceRange => f.write_str("Tree-sitter returned an invalid source range"),
        }
    }
}

impl std::error::Error for SymbolExtractionError {}

/// Extract Rust function definitions and direct call candidates from one file.
/// This is a syntax-only projection and is deliberately not persisted here.
pub fn extract_rust_symbols(
    source: &[u8],
    file: &str,
) -> Result<SyntacticSymbolExtraction, SymbolExtractionError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .map_err(|error| SymbolExtractionError::Parser(error.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| SymbolExtractionError::Parser("parse cancelled".into()))?;
    let root = tree.root_node();
    let has_syntax_errors = root.has_error();
    let mut definitions = Vec::new();
    collect_rust_definitions(root, source, file, &[], &mut definitions)?;
    let mut index = RevisionSymbolIndex::default();
    for definition in &definitions {
        index.add_definition(definition.clone());
    }
    let mut calls = RustCallCollector {
        source,
        definitions: &definitions,
        index,
        call_candidates: 0,
        unresolved_calls: 0,
        file,
    };
    calls.walk(root, None)?;
    Ok(SyntacticSymbolExtraction {
        index: calls.index,
        has_syntax_errors,
        definitions: definitions.len(),
        call_candidates: calls.call_candidates,
        unresolved_calls: calls.unresolved_calls,
    })
}

fn collect_rust_definitions(
    node: Node<'_>,
    source: &[u8],
    file: &str,
    scope: &[String],
    output: &mut Vec<SymbolDefinition>,
) -> Result<(), SymbolExtractionError> {
    let kind = node.kind();
    let name_node = node.child_by_field_name("name");
    let name = name_node
        .and_then(|name| source.get(name.byte_range()))
        .and_then(|bytes| std::str::from_utf8(bytes).ok());
    let is_function = kind == "function_item";
    let is_scope = matches!(kind, "mod_item" | "impl_item" | "trait_item");
    let mut child_scope = scope.to_vec();
    if (is_scope || is_function)
        && let Some(name) = name
    {
        if is_function {
            let signature_end = node
                .child_by_field_name("body")
                .map_or(node.end_byte(), |body| body.start_byte());
            let signature = source
                .get(node.start_byte()..signature_end)
                .ok_or(SymbolExtractionError::InvalidSourceRange)?
                .to_vec();
            output.push(SymbolDefinition::new(SymbolDefinitionInput {
                name: name.to_owned(),
                kind: if scope.iter().any(|item| item.starts_with("impl ")) {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                },
                language: "rust".into(),
                file: file.to_owned(),
                scope: scope.to_vec(),
                signature,
                start_byte: node.start_byte() as u64,
                end_byte: node.end_byte() as u64,
            }));
        }
        if is_scope {
            child_scope.push(if kind == "impl_item" {
                format!("impl {name}")
            } else {
                name.to_owned()
            });
        } else if is_function {
            child_scope.push(name.to_owned());
        }
    }
    for index in 0..node.child_count() {
        if let Some(child) = node.child(index) {
            collect_rust_definitions(child, source, file, &child_scope, output)?;
        }
    }
    Ok(())
}

struct RustCallCollector<'a> {
    source: &'a [u8],
    definitions: &'a [SymbolDefinition],
    index: RevisionSymbolIndex,
    call_candidates: usize,
    unresolved_calls: usize,
    file: &'a str,
}

impl RustCallCollector<'_> {
    fn walk(
        &mut self,
        node: Node<'_>,
        current_function: Option<SymbolId>,
    ) -> Result<(), SymbolExtractionError> {
        let current_function = if node.kind() == "function_item" {
            self.definitions
                .iter()
                .find(|definition| {
                    definition.start_byte == node.start_byte() as u64
                        && definition.end_byte == node.end_byte() as u64
                })
                .map(|definition| definition.id.clone())
        } else {
            current_function
        };
        if node.kind() == "call_expression"
            && let (Some(caller), Some(callee)) = (
                current_function.as_ref(),
                node.child_by_field_name("function"),
            )
        {
            let callee_bytes = self
                .source
                .get(callee.byte_range())
                .ok_or(SymbolExtractionError::InvalidSourceRange)?;
            let expression = std::str::from_utf8(callee_bytes)
                .map_err(|_| SymbolExtractionError::InvalidSourceRange)?
                .trim();
            let target_name = expression
                .rsplit([':', '.'])
                .find(|part| !part.is_empty())
                .unwrap_or(expression)
                .to_owned();
            let matches = self
                .definitions
                .iter()
                .filter(|definition| definition.name == target_name)
                .collect::<Vec<_>>();
            let to_symbol = (matches.len() == 1).then(|| matches[0].id.clone());
            if to_symbol.is_none() {
                self.unresolved_calls = self.unresolved_calls.saturating_add(1);
            }
            self.call_candidates = self.call_candidates.saturating_add(1);
            self.index.add_relation(SymbolRelation {
                from_symbol: caller.clone(),
                to_symbol,
                target_name,
                kind: RelationKind::Call,
                resolution: RelationResolution::SyntacticInference,
                file: self.file.to_owned(),
                start_byte: callee.start_byte() as u64,
                evidence: format!("Rust call expression `{expression}`"),
            });
        }
        if node.kind() == "identifier"
            && let Some(caller) = current_function.as_ref()
            && !is_function_name(node)
            && !is_call_callee(node)
        {
            let bytes = self
                .source
                .get(node.byte_range())
                .ok_or(SymbolExtractionError::InvalidSourceRange)?;
            let target_name = std::str::from_utf8(bytes)
                .map_err(|_| SymbolExtractionError::InvalidSourceRange)?
                .to_owned();
            self.index.add_relation(SymbolRelation {
                from_symbol: caller.clone(),
                to_symbol: None,
                target_name,
                kind: RelationKind::Reference,
                resolution: RelationResolution::SyntacticInference,
                file: self.file.to_owned(),
                start_byte: node.start_byte() as u64,
                evidence: "Rust identifier spelling".into(),
            });
        }
        for child_index in 0..node.child_count() {
            if let Some(child) = node.child(child_index) {
                self.walk(child, current_function.clone())?;
            }
        }
        Ok(())
    }
}

fn is_function_name(node: Node<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        parent.kind() == "function_item"
            && parent
                .child_by_field_name("name")
                .is_some_and(|name| name.id() == node.id())
    })
}

fn is_call_callee(node: Node<'_>) -> bool {
    let mut child = node;
    while let Some(parent) = child.parent() {
        if parent.kind() == "call_expression"
            && parent
                .child_by_field_name("function")
                .is_some_and(|callee| {
                    child.start_byte() >= callee.start_byte()
                        && child.end_byte() <= callee.end_byte()
                })
        {
            return true;
        }
        if matches!(
            parent.kind(),
            "function_item" | "closure_expression" | "mod_item"
        ) {
            break;
        }
        child = parent;
    }
    false
}

impl SymbolDefinition {
    pub fn new(input: SymbolDefinitionInput) -> Self {
        let SymbolDefinitionInput {
            name,
            kind,
            language,
            file,
            scope,
            signature,
            start_byte,
            end_byte,
        } = input;
        let mut canonical = Vec::new();
        for part in [
            language.as_bytes(),
            file.as_bytes(),
            name.as_bytes(),
            &signature,
        ] {
            canonical.extend_from_slice(&(part.len() as u64).to_le_bytes());
            canonical.extend_from_slice(part);
        }
        canonical.extend_from_slice(&(scope.len() as u64).to_le_bytes());
        for item in &scope {
            canonical.extend_from_slice(&(item.len() as u64).to_le_bytes());
            canonical.extend_from_slice(item.as_bytes());
        }
        canonical.push(kind as u8);
        let id = SymbolId(blake3::hash(&canonical).to_hex().to_string());
        Self {
            id,
            name,
            kind,
            language,
            file,
            scope,
            signature,
            start_byte,
            end_byte,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolRelation {
    pub from_symbol: SymbolId,
    pub to_symbol: Option<SymbolId>,
    pub target_name: String,
    pub kind: RelationKind,
    pub resolution: RelationResolution,
    pub file: String,
    pub start_byte: u64,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RevisionSymbolIndex {
    definitions: BTreeMap<SymbolId, SymbolDefinition>,
    relations: Vec<SymbolRelation>,
}

impl RevisionSymbolIndex {
    pub fn add_definition(&mut self, definition: SymbolDefinition) {
        self.definitions.insert(definition.id.clone(), definition);
    }

    pub fn add_relation(&mut self, relation: SymbolRelation) {
        self.relations.push(relation);
        self.relations.sort_by(|left, right| {
            (
                &left.from_symbol,
                &left.to_symbol,
                left.kind,
                &left.file,
                left.start_byte,
            )
                .cmp(&(
                    &right.from_symbol,
                    &right.to_symbol,
                    right.kind,
                    &right.file,
                    right.start_byte,
                ))
        });
        self.relations.dedup();
    }

    pub fn find_by_name(&self, name: &str) -> Vec<&SymbolDefinition> {
        self.definitions
            .values()
            .filter(|definition| definition.name == name)
            .collect()
    }

    pub fn definitions(&self) -> impl Iterator<Item = &SymbolDefinition> {
        self.definitions.values()
    }

    pub fn impact(&self, target: &SymbolId, limits: ImpactLimits) -> ImpactResult {
        self.impact_with_coverage(target, limits, ImpactCoverage::Complete)
    }

    /// Trace callers for one revision, carrying explicit index coverage.
    pub fn impact_with_coverage(
        &self,
        target: &SymbolId,
        limits: ImpactLimits,
        coverage: ImpactCoverage,
    ) -> ImpactResult {
        let mut adjacency = BTreeMap::<NodeId, Vec<ImpactEdge>>::new();
        for relation in &self.relations {
            let Some(callee) = &relation.to_symbol else {
                continue;
            };
            if relation.resolution == RelationResolution::SyntacticInference
                && relation.kind != RelationKind::Call
            {
                continue;
            }
            // Impact edges point from changed dependency to its consumer.
            adjacency
                .entry(callee.as_str().to_owned())
                .or_default()
                .push(ImpactEdge {
                    from: callee.as_str().to_owned(),
                    to: relation.from_symbol.as_str().to_owned(),
                    evidence: format!(
                        "{:?}:{:?}:{}:{}",
                        relation.kind, relation.resolution, relation.file, relation.start_byte
                    ),
                    confidence: match relation.resolution {
                        RelationResolution::Resolved => ImpactConfidence::Resolved,
                        RelationResolution::SyntacticInference => {
                            ImpactConfidence::SyntacticInference
                        }
                    },
                    location: Some(EvidenceLocation {
                        file: relation.file.clone(),
                        start_byte: relation.start_byte,
                    }),
                });
        }
        for edges in adjacency.values_mut() {
            edges.sort();
            edges.dedup();
        }
        trace_impact_with_coverage(target.as_str(), &adjacency, limits, coverage)
    }

    /// Query impact from definitions in a file; each result retains its own
    /// symbol identity so same-named declarations remain distinguishable.
    pub fn impact_from_file(
        &self,
        file: &str,
        limits: ImpactLimits,
        coverage: ImpactCoverage,
    ) -> Vec<(SymbolId, ImpactResult)> {
        self.definitions
            .values()
            .filter(|definition| definition.file == file)
            .map(|definition| {
                (
                    definition.id.clone(),
                    self.impact_with_coverage(&definition.id, limits, coverage),
                )
            })
            .collect()
    }

    pub fn definition(&self, id: &SymbolId) -> Option<&SymbolDefinition> {
        self.definitions.get(id)
    }
    pub fn definition_by_stable_id(&self, id: &str) -> Option<&SymbolDefinition> {
        self.definitions
            .values()
            .find(|definition| definition.id.as_str() == id)
    }
    pub fn relations(&self) -> &[SymbolRelation] {
        &self.relations
    }
}

#[derive(Debug, Clone, Default)]
pub struct HistoricalSymbolIndex {
    revisions: BTreeMap<String, RevisionSymbolIndex>,
}

impl HistoricalSymbolIndex {
    pub fn publish_revision(&mut self, revision: impl Into<String>, index: RevisionSymbolIndex) {
        self.revisions.insert(revision.into(), index);
    }

    pub fn revision(&self, revision: &str) -> Option<&RevisionSymbolIndex> {
        self.revisions.get(revision)
    }

    /// Query a fixed historical revision. Deleted definitions remain available
    /// through their earlier revision rather than being silently rebound.
    pub fn impact(
        &self,
        revision: &str,
        target: &SymbolId,
        limits: ImpactLimits,
        coverage: ImpactCoverage,
    ) -> Option<ImpactResult> {
        let index = self.revisions.get(revision)?;
        index
            .definition(target)
            .map(|_| index.impact_with_coverage(target, limits, coverage))
    }

    /// Compute impact for structural definition changes between two revisions.
    /// Each changed definition is evaluated in every revision where it exists,
    /// preserving consumers of removed and signature-changed definitions while
    /// also showing the new revision's call graph.
    pub fn impact_of_changes(
        &self,
        from_revision: &str,
        to_revision: &str,
        limits: ImpactLimits,
        coverage: ImpactCoverage,
    ) -> Option<Vec<(String, SymbolId, ImpactResult)>> {
        let changed = self.changed_definitions(from_revision, to_revision);
        let source = self.revisions.get(from_revision)?;
        let target = self.revisions.get(to_revision)?;
        Some(
            changed
                .into_iter()
                .flat_map(|id| {
                    [(from_revision, source), (to_revision, target)]
                        .into_iter()
                        .filter_map(move |(revision, index)| {
                            index.definition(&id).map(|_| {
                                (
                                    revision.to_owned(),
                                    id.clone(),
                                    index.impact_with_coverage(&id, limits, coverage),
                                )
                            })
                        })
                })
                .collect(),
        )
    }

    pub fn changed_definitions(&self, left: &str, right: &str) -> BTreeSet<SymbolId> {
        let left = self.revisions.get(left);
        let right = self.revisions.get(right);
        let ids = left
            .into_iter()
            .flat_map(|index| index.definitions.keys())
            .chain(right.into_iter().flat_map(|index| index.definitions.keys()))
            .cloned()
            .collect::<BTreeSet<_>>();
        ids.into_iter()
            .filter(|id| {
                left.and_then(|index| index.definitions.get(id))
                    != right.and_then(|index| index.definitions.get(id))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(name: &str, file: &str, scope: &[&str]) -> SymbolDefinition {
        SymbolDefinition::new(SymbolDefinitionInput {
            name: name.into(),
            kind: SymbolKind::Function,
            language: "rust".into(),
            file: file.into(),
            scope: scope.iter().map(|item| (*item).into()).collect(),
            signature: b"()".to_vec(),
            start_byte: 0,
            end_byte: 10,
        })
    }

    #[test]
    fn same_name_in_different_scopes_has_distinct_identity() {
        assert_ne!(
            definition("check", "src/a.rs", &["one"]).id,
            definition("check", "src/b.rs", &["two"]).id
        );
    }

    #[test]
    fn impact_follows_versioned_resolved_calls_and_skips_unresolved_guesses() {
        let target = definition("target", "src/lib.rs", &[]);
        let direct = definition("direct", "src/a.rs", &[]);
        let indirect = definition("indirect", "src/b.rs", &[]);
        let guessed = definition("guessed", "src/c.rs", &[]);
        let mut index = RevisionSymbolIndex::default();
        for def in [&target, &direct, &indirect, &guessed] {
            index.add_definition(def.clone());
        }
        index.add_relation(SymbolRelation {
            from_symbol: direct.id.clone(),
            to_symbol: Some(target.id.clone()),
            target_name: "target".into(),
            kind: RelationKind::Call,
            resolution: RelationResolution::Resolved,
            file: "src/a.rs".into(),
            start_byte: 2,
            evidence: "call expression".into(),
        });
        index.add_relation(SymbolRelation {
            from_symbol: indirect.id.clone(),
            to_symbol: Some(direct.id.clone()),
            target_name: "direct".into(),
            kind: RelationKind::Call,
            resolution: RelationResolution::Resolved,
            file: "src/b.rs".into(),
            start_byte: 4,
            evidence: "call expression".into(),
        });
        index.add_relation(SymbolRelation {
            from_symbol: guessed.id.clone(),
            to_symbol: Some(target.id.clone()),
            target_name: "target".into(),
            kind: RelationKind::Reference,
            resolution: RelationResolution::SyntacticInference,
            file: "src/c.rs".into(),
            start_byte: 8,
            evidence: "identifier".into(),
        });
        let result = index.impact(
            &target.id,
            ImpactLimits {
                max_nodes: 10,
                max_edges: 10,
                max_depth: 5,
            },
        );
        assert!(result.nodes.contains(&direct.id.as_str().into()));
        assert!(result.nodes.contains(&indirect.id.as_str().into()));
        assert!(!result.nodes.contains(&guessed.id.as_str().into()));
        assert_eq!(
            result
                .paths
                .iter()
                .find(|path| path.node == direct.id.as_str())
                .unwrap()
                .distance,
            1
        );
        assert_eq!(
            result
                .paths
                .iter()
                .find(|path| path.node == indirect.id.as_str())
                .unwrap()
                .distance,
            2
        );
        assert_eq!(
            result
                .paths
                .iter()
                .find(|path| path.node == direct.id.as_str())
                .unwrap()
                .edges[0]
                .location
                .as_ref()
                .unwrap()
                .file,
            "src/a.rs"
        );
    }

    #[test]
    fn rust_extraction_keeps_reference_occurrences_separate_from_calls() {
        let extraction = extract_rust_symbols(
            b"fn target() {}\nfn caller() { target(); let _copy = target; }\n",
            "src/lib.rs",
        )
        .unwrap();
        let target_relations = extraction
            .index
            .relations()
            .iter()
            .filter(|relation| relation.target_name == "target")
            .collect::<Vec<_>>();
        assert_eq!(target_relations.len(), 2);
        assert!(
            target_relations
                .iter()
                .any(|relation| relation.kind == RelationKind::Call)
        );
        assert!(
            target_relations
                .iter()
                .any(|relation| relation.kind == RelationKind::Reference)
        );
        assert!(
            target_relations
                .iter()
                .all(|relation| relation.resolution == RelationResolution::SyntacticInference)
        );
    }

    #[test]
    fn historical_revision_keeps_removed_symbol_queryable() {
        let old = definition("legacy", "src/lib.rs", &[]);
        let mut before = RevisionSymbolIndex::default();
        before.add_definition(old.clone());
        let after = RevisionSymbolIndex::default();
        let mut history = HistoricalSymbolIndex::default();
        history.publish_revision("old", before);
        history.publish_revision("new", after);
        assert!(
            history
                .revision("old")
                .unwrap()
                .definition(&old.id)
                .is_some()
        );
        assert!(history.changed_definitions("old", "new").contains(&old.id));
        let result = history
            .impact(
                "old",
                &old.id,
                ImpactLimits {
                    max_nodes: 8,
                    max_edges: 8,
                    max_depth: 3,
                },
                ImpactCoverage::Partial {
                    indexed_files: 1,
                    total_files: 2,
                },
            )
            .unwrap();
        assert_eq!(
            result.coverage,
            ImpactCoverage::Partial {
                indexed_files: 1,
                total_files: 2
            }
        );
        assert!(
            history
                .impact(
                    "new",
                    &old.id,
                    ImpactLimits {
                        max_nodes: 8,
                        max_edges: 8,
                        max_depth: 3
                    },
                    ImpactCoverage::Complete
                )
                .is_none()
        );
    }

    #[test]
    fn signature_change_impact_is_evaluated_in_both_revisions() {
        let old_target = definition("target", "src/lib.rs", &[]);
        let caller = definition("caller", "src/app.rs", &[]);
        let new_target = SymbolDefinition::new(SymbolDefinitionInput {
            name: "target".into(),
            kind: SymbolKind::Function,
            language: "rust".into(),
            file: "src/lib.rs".into(),
            scope: Vec::new(),
            signature: b"(u64)".to_vec(),
            start_byte: 0,
            end_byte: 10,
        });
        let relation = |target: &SymbolDefinition| SymbolRelation {
            from_symbol: caller.id.clone(),
            to_symbol: Some(target.id.clone()),
            target_name: target.name.clone(),
            kind: RelationKind::Call,
            resolution: RelationResolution::Resolved,
            file: "src/app.rs".into(),
            start_byte: 5,
            evidence: "call expression".into(),
        };
        let mut old_index = RevisionSymbolIndex::default();
        old_index.add_definition(old_target.clone());
        old_index.add_definition(caller.clone());
        old_index.add_relation(relation(&old_target));
        let mut new_index = RevisionSymbolIndex::default();
        new_index.add_definition(new_target.clone());
        new_index.add_definition(caller.clone());
        new_index.add_relation(relation(&new_target));
        let mut history = HistoricalSymbolIndex::default();
        history.publish_revision("old", old_index);
        history.publish_revision("new", new_index);

        let impacts = history
            .impact_of_changes(
                "old",
                "new",
                ImpactLimits {
                    max_nodes: 8,
                    max_edges: 8,
                    max_depth: 3,
                },
                ImpactCoverage::Complete,
            )
            .unwrap();
        let revisions = impacts
            .iter()
            .filter(|(_, id, result)| {
                (id == &old_target.id || id == &new_target.id)
                    && result.nodes.contains(&caller.id.as_str().into())
            })
            .map(|(revision, _, _)| revision.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(revisions, BTreeSet::from(["old", "new"]));
    }

    #[test]
    fn rust_extractor_keeps_call_candidates_explicitly_syntactic() {
        let extracted = extract_rust_symbols(
            b"fn target() {}\nfn caller() { target(); external(); }\n",
            "src/lib.rs",
        )
        .unwrap();
        assert_eq!(extracted.definitions, 2);
        assert_eq!(extracted.call_candidates, 2);
        assert_eq!(extracted.unresolved_calls, 1);
        assert!(extracted.index.relations().iter().all(|relation| {
            relation.resolution == RelationResolution::SyntacticInference
                && relation.file == "src/lib.rs"
        }));
        let target = extracted.index.find_by_name("target")[0];
        let caller = extracted.index.find_by_name("caller")[0];
        let impact = extracted.index.impact(
            &target.id,
            ImpactLimits {
                max_nodes: 8,
                max_edges: 8,
                max_depth: 3,
            },
        );
        assert!(impact.nodes.contains(&caller.id.as_str().into()));
        assert_eq!(
            impact.paths[0].edges[0].confidence,
            ImpactConfidence::SyntacticInference
        );
    }
}
