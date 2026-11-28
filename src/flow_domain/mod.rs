//! Directed trace queries over revision-pinned, evidence-bearing relations.

use crate::impact_domain::{ImpactEdge, NodeId};
use std::collections::{BTreeMap, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowLimits {
    pub max_depth: usize,
    pub max_paths: usize,
    pub max_edges_examined: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowPath {
    pub nodes: Vec<NodeId>,
    pub edges: Vec<ImpactEdge>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowOutcome {
    Paths(Vec<FlowPath>),
    NoPath,
    CoverageUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowResult {
    pub outcome: FlowOutcome,
    pub truncated: bool,
    pub edges_examined: usize,
}

pub fn trace_flow(
    start: &str,
    destination: Option<&str>,
    adjacency: &BTreeMap<NodeId, Vec<ImpactEdge>>,
    coverage_available: bool,
    limits: FlowLimits,
) -> FlowResult {
    if !coverage_available {
        return FlowResult {
            outcome: FlowOutcome::CoverageUnavailable,
            truncated: false,
            edges_examined: 0,
        };
    }
    if limits.max_paths == 0 || limits.max_edges_examined == 0 {
        return FlowResult {
            outcome: FlowOutcome::Paths(Vec::new()),
            truncated: true,
            edges_examined: 0,
        };
    }

    let mut queue = VecDeque::from([FlowPath {
        nodes: vec![start.to_owned()],
        edges: Vec::new(),
    }]);
    let mut paths = Vec::new();
    let mut examined = 0usize;
    let mut truncated = false;
    'traversal: while let Some(path) = queue.pop_front() {
        let current = path.nodes.last().expect("path always has a start node");
        let depth = path.edges.len();
        if destination.is_some_and(|target| target == current) {
            paths.push(path);
            if paths.len() >= limits.max_paths {
                truncated |= !queue.is_empty();
                break;
            }
            continue;
        }
        if depth >= limits.max_depth {
            truncated |= adjacency
                .get(current)
                .is_some_and(|edges| edges.iter().any(|edge| !path.nodes.contains(&edge.to)));
            continue;
        }
        let Some(edges) = adjacency.get(current) else {
            continue;
        };
        for edge in edges {
            if examined >= limits.max_edges_examined {
                truncated = true;
                break;
            }
            examined += 1;
            if path.nodes.contains(&edge.to) {
                continue;
            }
            let mut next = path.clone();
            next.nodes.push(edge.to.clone());
            next.edges.push(edge.clone());
            if destination.is_none() {
                paths.push(next.clone());
                if paths.len() >= limits.max_paths {
                    truncated = true;
                    break 'traversal;
                }
            }
            queue.push_back(next);
        }
        if examined >= limits.max_edges_examined && !queue.is_empty() {
            truncated = true;
            break;
        }
    }

    let outcome = if paths.is_empty() {
        FlowOutcome::NoPath
    } else {
        FlowOutcome::Paths(paths)
    };
    FlowResult {
        outcome,
        truncated,
        edges_examined: examined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::impact_domain::ImpactConfidence;

    fn edge(from: &str, to: &str) -> ImpactEdge {
        ImpactEdge {
            from: from.into(),
            to: to.into(),
            evidence: format!("call {from} -> {to}"),
            confidence: ImpactConfidence::Resolved,
            location: None,
        }
    }

    #[test]
    fn traces_paths_without_repeating_cycle_nodes_and_keeps_evidence() {
        let mut graph = BTreeMap::new();
        graph.insert("entry".into(), vec![edge("entry", "middle")]);
        graph.insert(
            "middle".into(),
            vec![edge("middle", "entry"), edge("middle", "exit")],
        );
        let result = trace_flow(
            "entry",
            Some("exit"),
            &graph,
            true,
            FlowLimits {
                max_depth: 5,
                max_paths: 4,
                max_edges_examined: 20,
            },
        );
        let FlowOutcome::Paths(paths) = result.outcome else {
            panic!("expected path")
        };
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].nodes, ["entry", "middle", "exit"]);
        assert!(paths[0].edges.iter().all(|edge| !edge.evidence.is_empty()));
    }

    #[test]
    fn distinguishes_absent_path_from_missing_coverage_and_limits() {
        let graph = BTreeMap::new();
        assert_eq!(
            trace_flow(
                "a",
                Some("b"),
                &graph,
                false,
                FlowLimits {
                    max_depth: 4,
                    max_paths: 3,
                    max_edges_examined: 8
                }
            )
            .outcome,
            FlowOutcome::CoverageUnavailable
        );
        assert_eq!(
            trace_flow(
                "a",
                Some("b"),
                &graph,
                true,
                FlowLimits {
                    max_depth: 4,
                    max_paths: 3,
                    max_edges_examined: 8
                }
            )
            .outcome,
            FlowOutcome::NoPath
        );
    }

    #[test]
    fn limits_are_reported_instead_of_returning_an_unbounded_path_set() {
        let mut graph = BTreeMap::new();
        graph.insert("a".into(), vec![edge("a", "b"), edge("a", "c")]);
        graph.insert("b".into(), vec![edge("b", "d")]);
        graph.insert("c".into(), vec![edge("c", "d")]);
        let result = trace_flow(
            "a",
            Some("d"),
            &graph,
            true,
            FlowLimits {
                max_depth: 4,
                max_paths: 1,
                max_edges_examined: 20,
            },
        );
        assert!(result.truncated);
        assert_eq!(
            match result.outcome {
                FlowOutcome::Paths(ref paths) => paths.len(),
                _ => 0,
            },
            1
        );
    }

    #[test]
    fn reachable_flow_never_emits_more_paths_than_the_requested_limit() {
        let mut graph = BTreeMap::new();
        graph.insert(
            "entry".into(),
            vec![edge("entry", "left"), edge("entry", "right")],
        );
        graph.insert("left".into(), vec![edge("left", "left-leaf")]);
        graph.insert("right".into(), vec![edge("right", "right-leaf")]);
        let result = trace_flow(
            "entry",
            None,
            &graph,
            true,
            FlowLimits {
                max_depth: 4,
                max_paths: 1,
                max_edges_examined: 20,
            },
        );
        assert!(result.truncated);
        assert!(matches!(result.outcome, FlowOutcome::Paths(paths) if paths.len() == 1));
    }

    #[test]
    fn reports_paths_cut_off_by_maximum_depth() {
        let mut graph = BTreeMap::new();
        graph.insert("entry".into(), vec![edge("entry", "middle")]);
        graph.insert("middle".into(), vec![edge("middle", "exit")]);
        let result = trace_flow(
            "entry",
            Some("exit"),
            &graph,
            true,
            FlowLimits {
                max_depth: 1,
                max_paths: 4,
                max_edges_examined: 20,
            },
        );
        assert!(result.truncated);
        assert_eq!(result.outcome, FlowOutcome::NoPath);
    }
}
