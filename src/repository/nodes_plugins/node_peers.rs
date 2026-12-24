use super::*;

impl Repository {
    /// Configured peer and oracle endpoints for one node, in stable kind/address order.
    pub fn load_node_peers(&self, node_id: &str) -> Result<Vec<NodePeer>> {
        crate::types::validate_node_id(node_id)?;
        let connection = self.connection()?;
        Self::load_node_peers_on(&connection, node_id)
    }

    pub(in crate::repository) fn load_node_peers_on(
        connection: &Connection,
        node_id: &str,
    ) -> Result<Vec<NodePeer>> {
        let mut statement = connection.prepare(
            "SELECT kind, address, note
             FROM node_peers
             WHERE node_id = ?1
             ORDER BY kind ASC, address ASC",
        )?;
        let rows = statement.query_map(params![node_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut peers = Vec::new();
        for row in rows {
            let (kind_raw, address, note) = row?;
            let kind = NodePeerKind::from_str(&kind_raw)
                .with_context(|| format!("node {node_id} has unreadable peer kind {kind_raw:?}"))?;
            let peer = NodePeer {
                kind,
                address,
                note,
            };
            peer.validate_for(None)
                .with_context(|| format!("node {node_id} has invalid stored peer"))?;
            peers.push(peer);
        }
        Ok(peers)
    }

    /// Every node's configured peers in one read, keyed by node id.
    pub fn list_node_peers(&self) -> Result<std::collections::HashMap<String, Vec<NodePeer>>> {
        let connection = self.connection()?;
        Self::list_node_peers_on(&connection)
    }

    pub(in crate::repository) fn list_node_peers_on(
        connection: &Connection,
    ) -> Result<std::collections::HashMap<String, Vec<NodePeer>>> {
        let mut statement = connection.prepare(
            "SELECT node_id, kind, address, note
             FROM node_peers
             ORDER BY node_id ASC, kind ASC, address ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut grouped: std::collections::HashMap<String, Vec<NodePeer>> =
            std::collections::HashMap::new();
        for row in rows {
            let (node_id, kind_raw, address, note) = row?;
            let kind = NodePeerKind::from_str(&kind_raw)
                .with_context(|| format!("node {node_id} has unreadable peer kind {kind_raw:?}"))?;
            let peer = NodePeer {
                kind,
                address,
                note,
            };
            peer.validate_for(None)
                .with_context(|| format!("node {node_id} has invalid stored peer"))?;
            grouped.entry(node_id).or_default().push(peer);
        }
        Ok(grouped)
    }

    /// Replace a node's configured peers inside one transaction.
    pub fn save_node_peers(&self, node_id: &str, peers: &[NodePeer]) -> Result<()> {
        crate::types::validate_node_id(node_id)?;
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        let node_type_raw: String = transaction
            .query_row(
                "SELECT node_type FROM nodes WHERE id = ?1",
                params![node_id],
                |row| row.get(0),
            )
            .with_context(|| format!("node {node_id} was not found"))?;
        let node_type = NodeType::from_str(&node_type_raw)?;
        let validated = validate_node_peers(peers, Some(node_type))?;
        Self::write_node_peers_on(&transaction, node_id, &validated)?;
        transaction.commit()?;
        Ok(())
    }

    /// Replace a restored node's peers inside the workspace-restore transaction.
    pub(in crate::repository) fn replace_node_peers_tx(
        transaction: &rusqlite::Transaction<'_>,
        node_id: &str,
        node_type: NodeType,
        peers: &[NodePeer],
    ) -> Result<()> {
        crate::types::validate_node_id(node_id)?;
        let validated = validate_node_peers(peers, Some(node_type))?;
        Self::write_node_peers_on(transaction, node_id, &validated)
    }

    fn write_node_peers_on(
        connection: &rusqlite::Connection,
        node_id: &str,
        peers: &[NodePeer],
    ) -> Result<()> {
        connection.execute(
            "DELETE FROM node_peers WHERE node_id = ?1",
            params![node_id],
        )?;
        for peer in peers {
            connection.execute(
                "INSERT INTO node_peers (node_id, kind, address, note)
                 VALUES (?1, ?2, ?3, ?4)",
                params![node_id, peer.kind.as_str(), &peer.address, &peer.note],
            )?;
        }
        Ok(())
    }
}
