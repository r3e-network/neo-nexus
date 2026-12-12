use anyhow::Result;

use crate::{
    backup::{restore::restored_event, schema::WorkspaceBackup},
    repository::RestoredRuntimeEvent,
};

pub(super) fn prepare_events(backup: &WorkspaceBackup) -> Result<Vec<RestoredRuntimeEvent>> {
    backup.events.iter().map(restored_event).collect()
}
