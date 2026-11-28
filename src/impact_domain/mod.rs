//! Bounded graph traversal used by impact queries.
//!
//! This domain algorithm is independent of symbol resolution and persistence:
//! adapters provide stable, already-classified edges for a fixed revision.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub type NodeId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImpactConfidence {
    Resolved,
    SyntacticInference,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct EvidenceLocation {
    pub file: String,
    pub start_byte: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ImpactEdge {
    pub from: NodeId,
    pub to: NodeId,
    pub evidence: String,
    pub confidence: ImpactConfidence,
    pub location: Option<EvidenceLocation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImpactLimits {
    pub max_nodes: usize,
    pub max_edges: usize,
    pub max_depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactResult {
    pub nodes: Vec<NodeId>,
    pub edges: Vec<ImpactEdge>,
    pub truncated_nodes: bool,
    pub truncated_edges: bool,
    pub truncated_depth: bool,
    /// Breadth-first shortest path from the queried symbol to each result.
    pub paths: Vec<ImpactPath>,
    pub coverage: ImpactCoverage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactPath {
    pub node: NodeId,
    pub distance: usize,
    pub edges: Vec<ImpactEdge>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactCoverage {
    Complete,
    Partial {
        indexed_files: u64,
        total_files: u64,
    },
}

/// Returns the stable breadth-first impact closure within both result limits.
/// No adjacency list is expanded after either output budget is exhausted.
pub fn trace_impact(
    start: &str,
    adjacency: &BTreeMap<NodeId, Vec<ImpactEdge>>,
    limits: ImpactLimits,
) -> ImpactResult {
    trace_impact_with_coverage(start, adjacency, limits, ImpactCoverage::Complete)
}

pub fn trace_impact_with_coverage(
    start: &str,
    adjacency: &BTreeMap<NodeId, Vec<ImpactEdge>>,
    limits: ImpactLimits,
    coverage: ImpactCoverage,
) -> ImpactResult {
    if limits.max_nodes == 0 {
        return ImpactResult {
            nodes: Vec::new(),
            edges: Vec::new(),
            truncated_nodes: true,
            truncated_edges: false,
            truncated_depth: false,
            paths: Vec::new(),
            coverage,
        };
    }

    let mut nodes = vec![start.to_owned()];
    let mut visited = BTreeSet::from([start.to_owned()]);
    let mut edges = Vec::new();
    let mut seen_edges = BTreeSet::new();
    let mut queue = VecDeque::from([(start.to_owned(), 0usize)]);
    let mut paths = BTreeMap::<NodeId, ImpactPath>::new();
    let mut truncated_nodes = false;
    let mut truncated_edges = false;
    let mut truncated_depth = false;

    while let Some((current, depth)) = queue.pop_front() {
        if depth >= limits.max_depth {
            truncated_depth |= adjacency
                .get(&current)
                .is_some_and(|outgoing| outgoing.iter().any(|edge| !seen_edges.contains(edge)));
            continue;
        }
        let Some(outgoing) = adjacency.get(&current) else {
            continue;
        };
        for edge in outgoing {
            if !seen_edges.insert(edge.clone()) {
                continue;
            }
            if edges.len() >= limits.max_edges {
                truncated_edges = true;
                break;
            }
            if !visited.contains(&edge.to) && nodes.len() >= limits.max_nodes {
                truncated_nodes = true;
                break;
            }
            edges.push(edge.clone());
            if visited.insert(edge.to.clone()) {
                nodes.push(edge.to.clone());
                let mut path = paths
                    .get(&current)
                    .map(|path| path.edges.clone())
                    .unwrap_or_default();
                path.push(edge.clone());
                paths.insert(
                    edge.to.clone(),
                    ImpactPath {
                        node: edge.to.clone(),
                        distance: depth + 1,
                        edges: path,
                    },
                );
                queue.push_back((edge.to.clone(), depth + 1));
            }
        }
        if truncated_edges {
            break;
        }
    }

    ImpactResult {
        nodes,
        edges,
        truncated_nodes,
        truncated_edges,
        truncated_depth,
        paths: paths.into_values().collect(),
        coverage,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(from: &str, to: &str) -> ImpactEdge {
        ImpactEdge {
            from: from.into(),
            to: to.into(),
            evidence: format!("{from}->{to}"),
            confidence: ImpactConfidence::Resolved,
            location: None,
        }
    }

    #[test]
    fn fanout_cannot_exceed_node_or_edge_budgets() {
        let mut graph = BTreeMap::new();
        graph.insert(
            "root".into(),
            (0..8)
                .map(|n| edge("root", &format!("child-{n}")))
                .collect(),
        );
        let result = trace_impact(
            "root",
            &graph,
            ImpactLimits {
                max_nodes: 4,
                max_edges: 3,
                max_depth: 2,
            },
        );
        assert_eq!(result.nodes.len(), 4);
        assert_eq!(result.edges.len(), 3);
        assert!(result.truncated_edges);
    }

    #[test]
    fn repeated_edges_and_cycles_are_bounded_deterministically() {
        let a_to_b = edge("a", "b");
        let mut graph = BTreeMap::new();
        graph.insert("a".into(), vec![a_to_b.clone(), a_to_b]);
        graph.insert("b".into(), vec![edge("b", "a")]);
        let limits = ImpactLimits {
            max_nodes: 5,
            max_edges: 5,
            max_depth: 5,
        };
        let first = trace_impact("a", &graph, limits);
        let second = trace_impact("a", &graph, limits);
        assert_eq!(first, second);
        assert_eq!(first.nodes, ["a", "b"]);
        assert_eq!(first.edges.len(), 2);
    }

    #[test]
    fn reports_depth_truncation_and_ignores_duplicate_edges_at_edge_cap() {
        let duplicate = edge("root", "child");
        let mut graph = BTreeMap::from([("root".to_owned(), vec![duplicate.clone(), duplicate])]);
        let capped_edges = trace_impact(
            "root",
            &graph,
            ImpactLimits {
                max_nodes: 3,
                max_edges: 1,
                max_depth: 3,
            },
        );
        assert_eq!(capped_edges.edges.len(), 1);
        assert!(!capped_edges.truncated_edges);

        graph.insert("child".into(), vec![edge("child", "grandchild")]);
        let capped_depth = trace_impact(
            "root",
            &graph,
            ImpactLimits {
                max_nodes: 5,
                max_edges: 5,
                max_depth: 1,
            },
        );
        assert!(capped_depth.truncated_depth);

        graph.insert("child".into(), vec![edge("child", "root")]);
        let cycle_cutoff = trace_impact(
            "root",
            &graph,
            ImpactLimits {
                max_nodes: 5,
                max_edges: 5,
                max_depth: 1,
            },
        );
        assert!(cycle_cutoff.truncated_depth);
    }
}
