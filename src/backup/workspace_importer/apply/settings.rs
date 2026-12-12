use anyhow::Result;

use crate::{
    backup::{restore::restored_workspace_setting, schema::WorkspaceBackup},
    repository::WorkspaceSetting,
};

pub(super) fn prepare_workspace_settings(
    backup: &WorkspaceBackup,
) -> Result<Vec<WorkspaceSetting>> {
    backup
        .workspace_settings
        .iter()
        .map(restored_workspace_setting)
        .collect()
}
