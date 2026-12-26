use crate::{Edge, Graph};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug)]
pub struct Step<'a> {
    pub depth: usize,
    pub edge: &'a Edge,
}

type Links<'a> = BTreeMap<&'a str, Vec<&'a Edge>>;

pub struct Query<'a> {
    graph: &'a Graph,
    /// Edges by the object that they start from, and by the one that they lead to.
    links: [OnceCell<Links<'a>>; 2],
}

impl<'a> Query<'a> {
    pub fn new(graph: &'a Graph) -> Self {
        Self {
            graph,
            links: Default::default(),
        }
    }

    pub fn deps(&self, start: &str, depth: usize) -> Vec<Step<'a>> {
        self.walk(start, depth, false)
    }

    pub fn refs(&self, start: &str, depth: usize) -> Vec<Step<'a>> {
        self.walk(start, depth, true)
    }

    // Expand each object once, retaining all evidence at its shortest distance.
    fn walk(&self, start: &str, limit: usize, reverse: bool) -> Vec<Step<'a>> {
        let links = self.links[usize::from(reverse)].get_or_init(|| {
            let mut links = Links::new();
            for edge in &self.graph.edges {
                if !edge.kind.eq_ignore_ascii_case("CONTAINS") {
                    let key = if reverse { &edge.to } else { &edge.from };
                    links.entry(key).or_default().push(edge);
                }
            }
            links
        });
        let mut distance = BTreeMap::from([(start, 0)]);
        let mut queue = VecDeque::from([start]);
        let mut steps = Vec::new();
        while let Some(node) = queue.pop_front() {
            let depth = distance[node];
            if depth >= limit {
                continue;
            }
            for &edge in links.get(node).into_iter().flatten() {
                let next = if reverse { &edge.from } else { &edge.to };
                let found = distance.entry(next).or_insert_with(|| {
                    queue.push_back(next);
                    depth + 1
                });
                if *found == depth + 1 {
                    steps.push(Step {
                        depth: *found,
                        edge,
                    });
                }
            }
        }
        steps.sort_unstable_by_key(|step| {
            let edge = step.edge;
            let name = if reverse { &edge.from } else { &edge.to };
            (step.depth, name, edge)
        });
        steps
    }

    /// Select one deterministic shortest path, breaking ties by the sorted evidence.
    pub fn path(&self, from: &str, to: &str, limit: usize) -> Option<Vec<Step<'a>>> {
        let mut parents = BTreeMap::new();
        for step in self.deps(from, limit) {
            parents.entry(step.edge.to.as_str()).or_insert(step);
        }
        let mut node = to;
        let mut path = Vec::new();
        while node != from {
            let step = parents.remove(node)?;
            node = &step.edge.from;
            path.push(step);
        }
        path.reverse();
        Some(path)
    }

    /// Include every piece of evidence for the hops along the selected path.
    pub fn explain(&self, from: &str, to: &str, limit: usize) -> Option<Vec<Step<'a>>> {
        let path = self.path(from, to, limit)?;
        let hops: BTreeSet<_> = path.iter().map(|s| (&s.edge.from, &s.edge.to)).collect();
        let mut evidence = self.deps(from, limit);
        evidence.retain(|s| hops.contains(&(&s.edge.from, &s.edge.to)));
        Some(evidence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(from: &str, to: &str, line: u32) -> Edge {
        Edge {
            from: from.into(),
            to: to.into(),
            kind: "CALLS".into(),
            file: "Demo.cs".into(),
            line,
        }
    }

    #[test]
    fn cycles_stop_at_the_shortest_distance_and_containment_never_propagates() {
        let mut contains = edge("folder", "b", 5);
        contains.kind = "CONTAINS".into();
        let graph = Graph {
            objects: vec![],
            edges: vec![
                edge("a", "b", 1),
                edge("b", "c", 2),
                edge("c", "a", 3),
                contains,
            ],
            gaps: vec![],
        };
        let query = Query::new(&graph);
        assert!(query.deps("a", 0).is_empty());
        assert!(query.deps("folder", 1).is_empty());
        assert_eq!(query.deps("a", usize::MAX).len(), 2);
        assert_eq!(query.refs("c", 1).len(), 1);
        let refs = query.refs("c", 10);
        assert_eq!(refs.len(), 2);
        assert_eq!((refs[1].depth, refs[1].edge.line), (2, 1));
        assert!(query.path("a", "c", 1).is_none());
        assert!(query.explain("folder", "b", 1).is_none());
    }

    #[test]
    fn tied_paths_and_repeated_evidence_are_independent_of_input_order() {
        let mut graph = Graph {
            objects: vec![],
            edges: vec![
                edge("a", "c", 1),
                edge("c", "d", 2),
                edge("b", "d", 3),
                edge("a", "b", 5),
                edge("a", "b", 4),
            ],
            gaps: vec![],
        };
        for _ in 0..2 {
            let query = Query::new(&graph);
            let path = query.path("a", "d", 2).unwrap();
            assert_eq!(path[0].edge.line, 4);
            assert_eq!(path[1].edge.line, 3);
            let evidence = query.explain("a", "d", 2).unwrap();
            let lines: Vec<_> = evidence.iter().map(|s| s.edge.line).collect();
            assert_eq!(lines, [4, 5, 3]);
            graph.edges.reverse();
        }
    }
}
