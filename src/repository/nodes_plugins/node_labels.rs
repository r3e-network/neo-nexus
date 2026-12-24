use super::*;

impl Repository {
    /// Grouping labels for one node; an unlabelled node reads as default empty.
    pub fn load_node_labels(&self, node_id: &str) -> Result<NodeLabels> {
        crate::types::validate_node_id(node_id)?;
        Self::load_node_labels_on(&self.connection()?, node_id)
    }

    pub(in crate::repository) fn load_node_labels_on(
        connection: &Connection,
        node_id: &str,
    ) -> Result<NodeLabels> {
        let row = connection
            .query_row(
                "SELECT environment, owner, tags FROM node_labels WHERE node_id = ?1",
                params![node_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        match row {
            Some((environment, owner, tags)) => {
                NodeLabels::from_stored(&environment, &owner, &tags)
            }
            None => Ok(NodeLabels::default()),
        }
    }

    /// Every labelled node, keyed by node id, for one-pass list rendering.
    pub fn list_node_labels(&self) -> Result<std::collections::HashMap<String, NodeLabels>> {
        let connection = self.connection()?;
        Self::list_node_labels_on(&connection)
    }

    pub(in crate::repository) fn list_node_labels_on(
        connection: &Connection,
    ) -> Result<std::collections::HashMap<String, NodeLabels>> {
        let mut statement =
            connection.prepare("SELECT node_id, environment, owner, tags FROM node_labels")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut labels = std::collections::HashMap::new();
        for row in rows {
            let (node_id, environment, owner, tags) = row?;
            let parsed = NodeLabels::from_stored(&environment, &owner, &tags)
                .with_context(|| format!("node {node_id} has unreadable grouping labels"))?;
            labels.insert(node_id, parsed);
        }
        Ok(labels)
    }

    /// Replace a node's grouping labels; empty labels remove the stored row.
    pub fn save_node_labels(&self, node_id: &str, labels: &NodeLabels) -> Result<()> {
        crate::types::validate_node_id(node_id)?;
        let labels = NodeLabels::from_parts(&labels.environment, &labels.owner, &labels.tags)?;
        let connection = self.connection()?;
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM nodes WHERE id = ?1)",
            params![node_id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(exists, "node {node_id} was not found");
        Self::write_node_labels_on(&connection, node_id, &labels)
    }

    /// Replace a restored node's labels inside the workspace-restore
    /// transaction. An empty label set removes the row, so an archive that
    /// carries no labels for a node does not leave labels from the node this
    /// restore overwrote behind.
    pub(in crate::repository) fn replace_node_labels_tx(
        transaction: &rusqlite::Transaction<'_>,
        node_id: &str,
        labels: &NodeLabels,
    ) -> Result<()> {
        crate::types::validate_node_id(node_id)?;
        let labels = NodeLabels::from_parts(&labels.environment, &labels.owner, &labels.tags)?;
        Self::write_node_labels_on(transaction, node_id, &labels)
    }

    fn write_node_labels_on(
        connection: &rusqlite::Connection,
        node_id: &str,
        labels: &NodeLabels,
    ) -> Result<()> {
        if labels.is_empty() {
            connection.execute(
                "DELETE FROM node_labels WHERE node_id = ?1",
                params![node_id],
            )?;
        } else {
            connection.execute(
                "INSERT INTO node_labels (node_id, environment, owner, tags)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(node_id) DO UPDATE SET
                    environment = excluded.environment,
                    owner = excluded.owner,
                    tags = excluded.tags",
                params![
                    node_id,
                    &labels.environment,
                    &labels.owner,
                    labels.tags_text()
                ],
            )?;
        }
        Ok(())
    }
}
