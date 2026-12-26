/// A resolved reference. Each source location is independent evidence.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Gap {
    pub from: String,
    pub reference: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct Graph {
    pub edges: Vec<Edge>,
    pub gaps: Vec<Gap>,
}
