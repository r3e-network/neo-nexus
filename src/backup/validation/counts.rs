#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::backup) struct BackupValidationCounts {
    pub(in crate::backup) plugin_state_count: usize,
    pub(in crate::backup) plugin_installation_count: usize,
    /// Agent associations the archive carries.
    pub(in crate::backup) agent_count: usize,
    /// Associations that held an autonomous-healing grant the archive
    /// records and a restore does not hand back.
    pub(in crate::backup) healing_grant_withheld_count: usize,
    /// Stored procedures the archive carries.
    pub(in crate::backup) skill_count: usize,
}
