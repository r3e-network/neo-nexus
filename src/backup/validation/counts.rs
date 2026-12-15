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
    /// Of those, how many the archive holds enabled and this build cannot
    /// run, so a restore will land them proposed.
    pub(in crate::backup) skill_demoted_count: usize,
    /// Nodes carrying grouping labels (environment, owner or tags).
    pub(in crate::backup) label_count: usize,
    /// Nodes whose automatic restart is held.
    pub(in crate::backup) restart_hold_count: usize,
    /// Nodes pinned to their current runtime version.
    pub(in crate::backup) runtime_pin_count: usize,
    /// Registered NeoFS monitoring endpoints carried by the archive.
    pub(in crate::backup) neofs_monitor_count: usize,
    /// Nodes reading identity evidence from an independent inspection source.
    pub(in crate::backup) inspection_source_count: usize,
    /// Nodes requiring a second independent identity witness.
    pub(in crate::backup) identity_witness_count: usize,
    /// Networks following an automatic N3 block-cache source.
    pub(in crate::backup) n3_cache_source_count: usize,
    /// Identity watch entries across all restored nodes.
    pub(in crate::backup) identity_watch_count: usize,
}
