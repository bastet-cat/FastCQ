//! Revision-pinned directed flow queries over persisted symbol relations.

use crate::{
    flow_domain::{FlowOutcome, trace_flow},
    impact_domain::{EvidenceLocation, ImpactConfidence, ImpactEdge, NodeId},
    snapshot_storage::TursoSnapshotStore,
    symbol_domain::{RelationKind, RelationResolution},
    symbol_storage::{ProjectionBudgetExceeded, StoredSymbolDefinition, TursoSymbolStore},
};
use anyhow::Result;
use serde::Serialize;
use std::collections::BTreeMap;

const MAX_RUST_FILES: usize = 100_000;
const MAX_FLOW_DEFINITIONS: usize = 50_000;
const MAX_FLOW_RELATIONS: usize = 100_000;
const MAX_FLOW_PROJECTION_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct ProjectionBudget {
    definitions: usize,
    relations: usize,
    decoded_bytes: usize,
}

const DEFAULT_PROJECTION_BUDGET: ProjectionBudget = ProjectionBudget {
    definitions: MAX_FLOW_DEFINITIONS,
    relations: MAX_FLOW_RELATIONS,
    decoded_bytes: MAX_FLOW_PROJECTION_BYTES,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowQueryLimits {
    pub max_depth: usize,
    pub max_paths: usize,
    pub max_edges_examined: usize,
}

impl Default for FlowQueryLimits {
    fn default() -> Self {
        Self {
            max_depth: 12,
            max_paths: 32,
            max_edges_examined: 2_000,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CurrentFlowResult {
    pub start: String,
    pub destination: Option<String>,
    pub generation: u64,
    pub revision: String,
    pub coverage: &'static str,
    pub interpretation: &'static str,
    pub outcome: &'static str,
    pub start_candidates: Vec<FlowNodeView>,
    pub destination_candidates: Vec<FlowNodeView>,
    pub paths: Vec<FlowPathView>,
    /// Syntactic call sites without one unique target in the loaded projections.
    pub unresolved_call_candidates: usize,
    pub truncated: bool,
    pub truncation_reason: Option<&'static str>,
    pub edges_examined: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlowPathView {
    pub nodes: Vec<FlowNodeView>,
    pub edges: Vec<FlowEdgeView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlowNodeView {
    pub symbol_id: String,
    pub name: String,
    pub kind: String,
    pub file: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlowEdgeView {
    pub from: String,
    pub to: String,
    pub evidence: String,
    pub confidence: &'static str,
    pub file: Option<String>,
    pub start_byte: Option<u64>,
}

/// Trace possible syntactic call paths from one unique Rust symbol in the
/// current generation. Stored relations are never presented as type-resolved.
pub async fn trace_current_flow(
    snapshots: &TursoSnapshotStore,
    symbols: &TursoSymbolStore,
    start_name: &str,
    destination_name: Option<&str>,
    limits: FlowQueryLimits,
) -> Result<Option<CurrentFlowResult>> {
    trace_current_flow_with_projection_budget(
        snapshots,
        symbols,
        start_name,
        destination_name,
        limits,
        DEFAULT_PROJECTION_BUDGET,
    )
    .await
}

async fn trace_current_flow_with_projection_budget(
    snapshots: &TursoSnapshotStore,
    symbols: &TursoSymbolStore,
    start_name: &str,
    destination_name: Option<&str>,
    limits: FlowQueryLimits,
    projection_budget: ProjectionBudget,
) -> Result<Option<CurrentFlowResult>> {
    if start_name.is_empty() || start_name.len() > 512 {
        anyhow::bail!("flow start symbol must contain 1 to 512 bytes");
    }
    if destination_name.is_some_and(|name| name.is_empty() || name.len() > 512) {
        anyhow::bail!("flow destination symbol must contain 1 to 512 bytes");
    }
    let Some((generation, revision, paths)) = snapshots.current_snapshot_paths().await? else {
        return Ok(None);
    };
    if paths.len() > MAX_RUST_FILES {
        anyhow::bail!("snapshot exceeds the directed-flow file limit");
    }
    let rust_paths = paths
        .into_iter()
        .filter(|path| path.ends_with(".rs"))
        .collect::<Vec<_>>();
    let revision_key = format!("worktree:{generation}");
    let indexed_paths = symbols
        .revision_paths(&revision_key, MAX_RUST_FILES)
        .await?;
    let projection_coverage = symbols.revision_coverage(&revision_key).await?;
    let mut complete = !rust_paths.is_empty()
        && projection_coverage.is_some_and(|coverage| {
            coverage.complete && coverage.expected_files as usize == rust_paths.len()
        })
        && !indexed_paths.truncated
        && indexed_paths.rows == rust_paths
        && !snapshots
            .current_excluded_paths()
            .await?
            .iter()
            .any(|path| path.ends_with(".rs"));

    let mut definitions_by_id = BTreeMap::<String, StoredSymbolDefinition>::new();
    let mut definitions_by_name = BTreeMap::<String, Vec<String>>::new();
    let mut relation_rows = Vec::new();
    let mut projections_loaded = 0usize;
    let mut decoded_projection_bytes = 0usize;
    let mut projection_budget_exceeded = false;
    if complete {
        for path in &rust_paths {
            let Some(identity) = symbols.projection_for_revision(&revision_key, path).await? else {
                complete = false;
                continue;
            };
            let projection = symbols
                .projection_by_id_bounded(
                    &identity.projection_id,
                    projection_budget
                        .definitions
                        .saturating_sub(definitions_by_id.len()),
                    projection_budget
                        .relations
                        .saturating_sub(relation_rows.len()),
                    projection_budget
                        .decoded_bytes
                        .saturating_sub(decoded_projection_bytes),
                )
                .await;
            let projection = match projection {
                Ok(Some(projection)) => projection,
                Ok(None) => {
                    complete = false;
                    continue;
                }
                Err(error) if error.downcast_ref::<ProjectionBudgetExceeded>().is_some() => {
                    complete = false;
                    projection_budget_exceeded = true;
                    break;
                }
                Err(error) => return Err(error),
            };
            projections_loaded += 1;
            decoded_projection_bytes =
                decoded_projection_bytes.saturating_add(projection.decoded_bytes);
            for definition in projection.definitions {
                definitions_by_name
                    .entry(definition.name.clone())
                    .or_default()
                    .push(definition.symbol_id.clone());
                definitions_by_id.insert(definition.symbol_id.clone(), definition);
            }
            relation_rows.extend(projection.relations);
        }
    }
    let complete = complete && projections_loaded == rust_paths.len();
    let definitions_by_name = definitions_by_name
        .into_iter()
        .map(|(name, mut ids)| {
            ids.sort();
            ids.dedup();
            (name, ids)
        })
        .collect::<BTreeMap<_, _>>();
    let start_ids = definitions_by_name
        .get(start_name)
        .cloned()
        .unwrap_or_default();
    let destination_ids = destination_name
        .and_then(|name| definitions_by_name.get(name).cloned())
        .unwrap_or_default();
    let unresolved_call_candidates = relation_rows
        .iter()
        .filter(|relation| relation.kind == RelationKind::Call)
        .filter(|relation| match &relation.to_symbol {
            Some(id) => !definitions_by_id.contains_key(id),
            None => definitions_by_name
                .get(&relation.target_name)
                .is_none_or(|candidates| candidates.len() != 1),
        })
        .count();
    let mut result = CurrentFlowResult {
        start: start_name.to_owned(),
        destination: destination_name.map(str::to_owned),
        generation,
        revision,
        coverage: if complete {
            "complete_rust_call_projection"
        } else if projection_coverage.is_some() {
            "partial_rust_call_projection"
        } else {
            "unavailable"
        },
        interpretation: "syntactic_call_candidates; not compiler-resolved",
        outcome: "coverage_unavailable",
        start_candidates: start_ids
            .iter()
            .filter_map(|id| definitions_by_id.get(id))
            .map(flow_node_view)
            .collect(),
        destination_candidates: destination_ids
            .iter()
            .filter_map(|id| definitions_by_id.get(id))
            .map(flow_node_view)
            .collect(),
        paths: Vec::new(),
        unresolved_call_candidates,
        truncated: false,
        truncation_reason: None,
        edges_examined: 0,
    };
    if !complete {
        if projection_budget_exceeded {
            result.truncated = true;
            result.truncation_reason = Some("projection_budget_exceeded");
        }
        return Ok(Some(result));
    }
    if start_ids.len() != 1 || destination_name.is_some() && destination_ids.len() != 1 {
        result.outcome = if start_ids.is_empty() {
            "start_not_found"
        } else if destination_name.is_some() && destination_ids.is_empty() {
            "destination_not_found"
        } else {
            "ambiguous_symbol"
        };
        return Ok(Some(result));
    }

    let mut adjacency = BTreeMap::<NodeId, Vec<ImpactEdge>>::new();
    for relation in &relation_rows {
        if relation.kind != RelationKind::Call {
            continue;
        }
        let target = match &relation.to_symbol {
            Some(id) => Some(id.clone()),
            None if relation.resolution == RelationResolution::SyntacticInference => {
                definitions_by_name
                    .get(&relation.target_name)
                    .filter(|candidates| candidates.len() == 1)
                    .and_then(|candidates| candidates.first().cloned())
            }
            None => None,
        };
        let Some(target) = target else {
            continue;
        };
        if !definitions_by_id.contains_key(&target) {
            continue;
        }
        adjacency
            .entry(relation.from_symbol.clone())
            .or_default()
            .push(ImpactEdge {
                from: relation.from_symbol.clone(),
                to: target,
                evidence: relation.evidence.clone(),
                confidence: match relation.resolution {
                    RelationResolution::Resolved => ImpactConfidence::Resolved,
                    RelationResolution::SyntacticInference => ImpactConfidence::SyntacticInference,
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

    let flow = trace_flow(
        &start_ids[0],
        destination_name.map(|_| destination_ids[0].as_str()),
        &adjacency,
        complete,
        crate::flow_domain::FlowLimits {
            max_depth: limits.max_depth.min(64),
            max_paths: limits.max_paths.clamp(1, 200),
            max_edges_examined: limits.max_edges_examined.clamp(1, 10_000),
        },
    );
    result.outcome = match flow.outcome {
        FlowOutcome::Paths(paths) => {
            result.paths = paths
                .into_iter()
                .map(|path| FlowPathView {
                    nodes: path
                        .nodes
                        .iter()
                        .filter_map(|id| definitions_by_id.get(id))
                        .map(flow_node_view)
                        .collect(),
                    edges: path.edges.into_iter().map(flow_edge_view).collect(),
                })
                .collect();
            "paths"
        }
        FlowOutcome::NoPath => "no_path",
        FlowOutcome::CoverageUnavailable => "coverage_unavailable",
    };
    result.truncated = flow.truncated;
    if flow.truncated {
        result.truncation_reason = Some("flow_traversal_limit");
    }
    result.edges_examined = flow.edges_examined;
    let response_size = serde_json::to_vec(&result)?.len();
    if response_size > 1_048_576 {
        anyhow::bail!("flow query exceeds the 1 MiB response limit");
    }
    Ok(Some(result))
}

fn flow_node_view(definition: &StoredSymbolDefinition) -> FlowNodeView {
    FlowNodeView {
        symbol_id: definition.symbol_id.clone(),
        name: definition.name.clone(),
        kind: format!("{:?}", definition.kind),
        file: definition.file.clone(),
    }
}

fn flow_edge_view(edge: ImpactEdge) -> FlowEdgeView {
    FlowEdgeView {
        from: edge.from,
        to: edge.to,
        evidence: edge.evidence,
        confidence: match edge.confidence {
            ImpactConfidence::Resolved => "resolved",
            ImpactConfidence::SyntacticInference => "syntactic_inference",
        },
        file: edge.location.as_ref().map(|location| location.file.clone()),
        start_byte: edge.location.map(|location| location.start_byte),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        application::indexing::index_worktree, snapshot_storage::TursoSnapshotStore,
        symbol_storage::TursoSymbolStore,
    };
    use std::fs;

    #[tokio::test]
    async fn traces_persisted_call_path_with_revision_and_edge_evidence() {
        let repository = tempfile::tempdir().unwrap();
        let database = tempfile::tempdir().unwrap();
        fs::write(
            repository.path().join("lib.rs"),
            "fn target() {}\nfn middle() { target(); }\nfn entry() { middle(); }\nfn caller() { target(); target(); }\nfn external_caller() { outside_crate(); }\n",
        )
        .unwrap();
        let database_path = database.path().join("flow.cqdb");
        let snapshots = TursoSnapshotStore::open(database_path.to_str().unwrap())
            .await
            .unwrap();
        index_worktree(&snapshots, repository.path(), "revision-a")
            .await
            .unwrap();
        let symbols = TursoSymbolStore::open(database_path.to_str().unwrap())
            .await
            .unwrap();

        let budget_limited = trace_current_flow_with_projection_budget(
            &snapshots,
            &symbols,
            "entry",
            Some("target"),
            FlowQueryLimits::default(),
            ProjectionBudget {
                definitions: 1,
                relations: 1,
                decoded_bytes: 1_000_000,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(budget_limited.coverage, "partial_rust_call_projection");
        assert_eq!(budget_limited.outcome, "coverage_unavailable");
        assert!(budget_limited.truncated);
        assert_eq!(
            budget_limited.truncation_reason,
            Some("projection_budget_exceeded")
        );

        let result = trace_current_flow(
            &snapshots,
            &symbols,
            "entry",
            Some("target"),
            FlowQueryLimits::default(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.coverage, "complete_rust_call_projection");
        assert_eq!(result.revision, "revision-a");
        assert_eq!(result.outcome, "paths");
        assert_eq!(result.paths.len(), 1);
        assert_eq!(
            result.paths[0]
                .nodes
                .iter()
                .map(|node| node.name.as_str())
                .collect::<Vec<_>>(),
            ["entry", "middle", "target"]
        );
        assert_eq!(result.paths[0].edges.len(), 2);
        assert!(
            result.paths[0]
                .edges
                .iter()
                .all(|edge| edge.file.as_deref() == Some("lib.rs") && !edge.evidence.is_empty())
        );
        assert_eq!(result.unresolved_call_candidates, 1);

        let missing = trace_current_flow(
            &snapshots,
            &symbols,
            "missing",
            None,
            FlowQueryLimits::default(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(missing.coverage, "complete_rust_call_projection");
        assert_eq!(missing.outcome, "start_not_found");
        assert_eq!(missing.unresolved_call_candidates, 1);

        fs::write(repository.path().join("lib.rs"), "// no declarations\n").unwrap();
        index_worktree(&snapshots, repository.path(), "revision-b")
            .await
            .unwrap();
        let empty = trace_current_flow(
            &snapshots,
            &symbols,
            "missing",
            None,
            FlowQueryLimits::default(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(empty.coverage, "complete_rust_call_projection");
        assert_eq!(empty.outcome, "start_not_found");
    }
}
