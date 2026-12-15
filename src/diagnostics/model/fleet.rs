use super::NodeDiagnostics;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetDiagnostics {
    pub score: usize,
    pub ready_nodes: usize,
    pub warning_count: usize,
    pub critical_count: usize,
    pub nodes: Vec<NodeDiagnostics>,
}

impl FleetDiagnostics {
    /// Whether any node was evaluated. An empty workspace was never checked,
    /// so its score is not a verdict of `ready`.
    pub fn evaluated(&self) -> bool {
        !self.nodes.is_empty()
    }
}
