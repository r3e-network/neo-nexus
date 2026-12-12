use crate::types::NodeConfig;

pub(super) trait NodePorts {
    fn ports(&self) -> Vec<(&'static str, u16)>;
}

impl NodePorts for NodeConfig {
    fn ports(&self) -> Vec<(&'static str, u16)> {
        let mut ports = Vec::new();
        if self.rpc_port != 0 {
            ports.push(("RPC", self.rpc_port));
        }
        ports.push(("P2P", self.p2p_port));
        if let Some(port) = self.ws_port.filter(|&port| port != 0) {
            ports.push(("WS", port));
        }
        ports
    }
}
