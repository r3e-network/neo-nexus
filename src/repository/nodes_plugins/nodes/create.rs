use super::*;

pub(super) fn check_planned_ports(tx: &rusqlite::Transaction<'_>, node: &NodeConfig) -> Result<()> {
    let conflict: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM nodes WHERE id<>?1 AND
        (?2 IN (rpc_port,p2p_port,ws_port) OR ?3 IN (rpc_port,p2p_port,ws_port)
         OR ?4 IN (rpc_port,p2p_port,ws_port)))",
        params![node.id, node.rpc_port, node.p2p_port, node.ws_port],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        !conflict,
        "Another node reserved a port during setup. Review the port plan"
    );
    Ok(())
}

impl Repository {
    pub(crate) fn create_planned_node(
        &self,
        input: NewNode,
        package: &crate::runtime::RuntimeInstallation,
    ) -> Result<NodeConfig> {
        anyhow::ensure!(
            input.node_type == package.node_type
                && input.runtime_version == package.version
                && input.binary_path == package.binary_path
                && package.platform == crate::runtime::RuntimePlatform::current(),
            "Review the installed client for this host"
        );
        crate::config::check_public_runtime(input.node_type, input.network, &package.version)?;
        crate::runtime::RuntimePackageManager::verify_installation(package)?;
        let node = new_node_config(input)?;
        self.insert_nodes(vec![(node,vec![])],|tx,_,node|{
            let registered:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM runtime_installations WHERE package_id=?1 AND node_type=?2
                 AND version=?3 AND binary_path=?4 AND sha256=?5 AND bytes=?6)",
                params![package.package_id,package.node_type.to_string(),package.version,package.binary_path.to_string_lossy(),
                    package.sha256,package.bytes],|r|r.get(0))?;
            anyhow::ensure!(registered,"Runtime registration changed during setup");
            check_planned_ports(tx,node)
        })?.into_iter().next().context("Missing node after creation")
    }

    pub fn create_node(&self, input: NewNode) -> Result<NodeConfig> {
        self.create_nodes_with_plugins(vec![(input, Vec::new())])?
            .into_iter()
            .next()
            .context("failed to create node")
    }

    pub fn create_nodes_with_plugins(
        &self,
        inputs: Vec<(NewNode, Vec<PluginState>)>,
    ) -> Result<Vec<NodeConfig>> {
        let mut nodes = Vec::with_capacity(inputs.len());
        for (input, plugins) in inputs {
            nodes.push((new_node_config(input)?, plugins));
        }

        self.insert_nodes(nodes, |_, _, _| Ok(()))
    }

    pub(in crate::repository) fn insert_nodes(
        &self,
        nodes: Vec<(NodeConfig, Vec<PluginState>)>,
        mut after_insert: impl FnMut(&rusqlite::Transaction<'_>, usize, &NodeConfig) -> Result<()>,
    ) -> Result<Vec<NodeConfig>> {
        if nodes.is_empty() {
            return Ok(Vec::new());
        }

        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        for (index, (node, plugins)) in nodes.iter().enumerate() {
            transaction.execute(
                "INSERT INTO nodes (
                    id, name, node_type, network, binary_path, args,
                    runtime_version, storage_engine, rpc_port, p2p_port, ws_port, status, pid
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    &node.id,
                    &node.name,
                    node.node_type.to_string(),
                    node.network.to_string(),
                    node.binary_path.to_string_lossy(),
                    encode_args(&node.args),
                    &node.runtime_version,
                    node.storage_engine.to_string(),
                    node.rpc_port,
                    node.p2p_port,
                    node.ws_port,
                    node.status.to_string(),
                    node.pid,
                ],
            )?;

            for plugin in plugins {
                transaction.execute(
                    "INSERT INTO plugin_states (node_id, plugin_id, enabled)
                     VALUES (?1, ?2, ?3)",
                    params![&node.id, plugin.plugin_id.to_string(), plugin.enabled],
                )?;
            }
            after_insert(&transaction, index, node)?;
        }
        transaction.commit()?;

        Ok(nodes.into_iter().map(|(node, _)| node).collect())
    }
}
