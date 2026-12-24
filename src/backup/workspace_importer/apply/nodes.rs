use anyhow::Result;

use crate::{
    backup::{
        restore::{restored_node, RestoredNode},
        schema::WorkspaceBackup,
    },
    repository::RestoredNodeBundle,
};

pub(super) fn prepare_nodes(backup: &WorkspaceBackup) -> Result<Vec<RestoredNodeBundle>> {
    backup
        .nodes
        .iter()
        .map(|node_backup| {
            let RestoredNode {
                node,
                plugins,
                plugin_installations,
                bindings,
                hermes,
                labels,
                peers,
                restart_hold,
                runtime_pin,
            } = restored_node(node_backup)?;
            Ok(RestoredNodeBundle {
                node,
                plugins,
                plugin_installations,
                role: bindings.role,
                wallet_profile_id: bindings.wallet_profile_id,
                signer_key: bindings.signer_key,
                inspection_source: bindings.inspection_source,
                identity_witness: bindings.identity_witness,
                identity_watches: bindings.identity_watches,
                agent: hermes.agent,
                skills: hermes.skills,
                demoted_skill_count: hermes.demoted_skill_count,
                labels,
                peers,
                restart_hold,
                runtime_pin,
            })
        })
        .collect()
}
