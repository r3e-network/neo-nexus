use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::repository::Repository;

use super::{
    discovery,
    schema::{WorkspaceBackup, WorkspaceBackupImport, WorkspaceBackupValidation},
};

mod apply;
mod reader;
mod summary;

pub struct WorkspaceBackupImporter;

impl WorkspaceBackupImporter {
    pub fn validate_path(path: impl AsRef<Path>) -> Result<WorkspaceBackupValidation> {
        let path = path.as_ref();
        let backup = Self::read(path)?;
        let mut validation = Self::validate(&backup)?;
        validation.source_path = Some(path.to_path_buf());
        Ok(validation)
    }

    pub fn import_path(
        repository: &Repository,
        path: impl AsRef<Path>,
    ) -> Result<WorkspaceBackupImport> {
        let path = path.as_ref();
        let backup = Self::read(path)?;
        let mut result = Self::import(repository, &backup)?;
        result.source_path = Some(path.to_path_buf());
        Ok(result)
    }

    /// A content identity for an archive file, so a reviewed archive can be
    /// told apart from a different one later written at the same path.
    pub fn archive_fingerprint(path: impl AsRef<Path>) -> Result<String> {
        let path = path.as_ref();
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed to read backup {}", path.display()))?;
        Ok(format!(
            "{}:{}",
            crate::snapshots::sha256_bytes(&bytes),
            bytes.len()
        ))
    }

    pub fn read(path: impl AsRef<Path>) -> Result<WorkspaceBackup> {
        reader::read_backup(path.as_ref())
    }

    pub fn validate(backup: &WorkspaceBackup) -> Result<WorkspaceBackupValidation> {
        summary::validate_backup_summary(backup)
    }

    pub fn import(
        repository: &Repository,
        backup: &WorkspaceBackup,
    ) -> Result<WorkspaceBackupImport> {
        apply::import_backup(repository, backup)
    }

    pub fn latest_backup_path(input_dir: impl AsRef<Path>) -> Result<Option<PathBuf>> {
        discovery::latest_backup_path(input_dir)
    }

    /// Refuse to overwrite a workspace while one of its nodes is running.
    ///
    /// The CLI has always refused this; the console did not, so the same archive
    /// could be applied over live nodes from a browser — rewriting the binary
    /// path, arguments and ports of processes the supervisor is running, and
    /// releasing the signer lease a running node holds. `workspace` names the
    /// target in the refusal.
    pub fn ensure_no_active_nodes(repository: &Repository, workspace: &str) -> Result<()> {
        let nodes = repository
            .list_nodes()
            .with_context(|| format!("failed to inspect target workspace {workspace}"))?;
        Self::refuse_active_nodes(&nodes, workspace)
    }

    /// The same refusal for a caller that already holds the node list, which is
    /// what the console has: its workspace handle reads through a query facade.
    pub fn refuse_active_nodes(nodes: &[crate::types::NodeConfig], workspace: &str) -> Result<()> {
        if let Some(node) = nodes
            .iter()
            .find(|node| node.status.is_active() || node.pid.is_some())
        {
            anyhow::bail!(
                "refusing to import backup into {workspace} while node {} is {} (pid {:?}); stop active nodes and confirm exit before importing",
                node.name,
                node.status,
                node.pid
            );
        }
        Ok(())
    }
}
