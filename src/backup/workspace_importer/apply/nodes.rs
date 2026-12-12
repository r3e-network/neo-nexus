use anyhow::Result;

use crate::{
    backup::{restore::restored_node, schema::WorkspaceBackup},
    repository::RestoredNodeBundle,
};

pub(super) fn prepare_nodes(backup: &WorkspaceBackup) -> Result<Vec<RestoredNodeBundle>> {
    backup
        .nodes
        .iter()
        .map(|node_backup| {
            let (node, plugins, plugin_installations, bindings) = restored_node(node_backup)?;
            Ok(RestoredNodeBundle {
                node,
                plugins,
                plugin_installations,
                role: bindings.role,
                wallet_profile_id: bindings.wallet_profile_id,
                signer_key: bindings.signer_key,
            })
        })
        .collect()
}
