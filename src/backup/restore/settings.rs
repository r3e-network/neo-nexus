use anyhow::Result;

use crate::repository::{validate_backup_setting, WorkspaceSetting};

use super::super::schema::WorkspaceSettingBackup;

pub fn restored_workspace_setting(backup: &WorkspaceSettingBackup) -> Result<WorkspaceSetting> {
    if backup.key.trim().is_empty() {
        anyhow::bail!("backup workspace setting key is required");
    }
    validate_backup_setting(&backup.key, &backup.value)?;
    Ok(WorkspaceSetting {
        key: backup.key.clone(),
        value: backup.value.clone(),
    })
}
