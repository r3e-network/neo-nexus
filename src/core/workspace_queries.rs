//! High-level workspace data queries for frontends. Frontends read workspace
//! collections (snapshots, event journal) through these operations instead of
//! reaching into the repository's row API, so a view does not query SQLite
//! directly during paint and the persistence layer stays behind the core facade.

use anyhow::Result;

use crate::{
    events::RuntimeEvent,
    repository::Repository,
    rpc_health::RpcHealthRecord,
    snapshots::FastSyncSnapshot,
    types::{NodeConfig, NodeLabels, NodeStatus},
};

use super::operations::RuntimeEventFilter;

/// Read-only workspace service shared by the web and CLI adapters. Keeping
/// these queries here prevents presentation handlers from accumulating SQL
/// knowledge and gives future pagination/caching one boundary.
///
/// This service cannot change the workspace: mutations live in
/// [`super::workspace_commands::WorkspaceCommands`].
#[derive(Clone)]
pub struct WorkspaceQueries {
    repository: Repository,
}

impl WorkspaceQueries {
    pub fn new(repository: Repository) -> Self {
        Self { repository }
    }

    // ── Reads ────────────────────────────────────────────────────────────────

    pub fn list_nodes(&self) -> Result<Vec<NodeConfig>> {
        self.repository.list_nodes()
    }

    pub(crate) fn agent_snapshot(
        &self,
        id: &str,
        recheck_grant: bool,
    ) -> Result<Option<crate::repository::AgentSnapshot>> {
        self.repository.agent_snapshot(id, recheck_grant)
    }

    pub(crate) fn node_by_id(&self, id: &str) -> Result<Option<NodeConfig>> {
        self.repository.node_by_id(id)
    }

    pub(crate) fn agent_verifier<'a>(
        &self,
        target: &'a NodeConfig,
    ) -> Result<impl Fn() -> Result<crate::repository::AgentCheck> + 'a> {
        self.repository.agent_verifier(target)
    }

    pub(crate) fn node_choices(
        &self,
        receipts: Option<(i64, bool)>,
    ) -> Result<(Vec<crate::types::NodeChoice>, bool, Option<i64>)> {
        self.repository.node_choices(receipts)
    }

    pub(crate) fn node_processes(&self) -> Result<Vec<(String, NodeStatus)>> {
        self.repository.node_processes()
    }

    pub fn db_path(&self) -> &std::path::Path {
        self.repository.db_path()
    }

    pub fn list_plugin_states(&self, node_id: &str) -> Result<Vec<crate::catalog::PluginState>> {
        self.repository.list_plugin_states(node_id)
    }

    pub fn list_all_plugin_states(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Vec<crate::catalog::PluginState>>> {
        self.repository.list_all_plugin_states()
    }

    pub fn load_node_role(&self, node_id: &str) -> Result<Option<crate::roles::NodeRole>> {
        self.repository.load_node_role(node_id)
    }

    pub fn load_node_labels(&self, node_id: &str) -> Result<NodeLabels> {
        self.repository.load_node_labels(node_id)
    }

    pub fn list_node_labels(&self) -> Result<std::collections::HashMap<String, NodeLabels>> {
        self.repository.list_node_labels()
    }

    pub fn load_node_peers(&self, node_id: &str) -> Result<Vec<crate::types::NodePeer>> {
        self.repository.load_node_peers(node_id)
    }

    pub fn list_node_peers(
        &self,
    ) -> Result<std::collections::HashMap<String, Vec<crate::types::NodePeer>>> {
        self.repository.list_node_peers()
    }

    /// Every recorded duty in one read, for callers that need one per row.
    pub fn list_node_roles(
        &self,
    ) -> Result<std::collections::HashMap<String, crate::roles::NodeRole>> {
        self.repository.list_node_roles()
    }

    pub fn list_recent_events(&self, limit: usize) -> Result<Vec<RuntimeEvent>> {
        self.repository.list_recent_events(limit)
    }

    pub fn list_events(&self, filter: RuntimeEventFilter) -> Result<Vec<RuntimeEvent>> {
        self.repository.list_events(filter)
    }

    /// Nodes the watchdog stopped retrying and that have not come back.
    ///
    /// Read from the journal rather than from the engine's in-memory ledger: a
    /// page is served by a different thread, and a surface that reports "the
    /// watchdog is fine" needs to survive a restart of the process that knows
    /// otherwise. A node that has since been started by hand is `Running` and
    /// drops out, which is the question an operator is actually asking.
    pub fn nodes_the_watchdog_gave_up_on(&self) -> Result<Vec<NodeConfig>> {
        use crate::events::EventKind;
        let exhausted = self.repository.unresolved_event_node_ids(
            EventKind::WatchdogExhausted,
            &[
                EventKind::NodeStarted,
                EventKind::NodeRestarted,
                EventKind::WatchdogRestarted,
                EventKind::NodeStopped,
            ],
        )?;
        Ok(self
            .repository
            .list_nodes()?
            .into_iter()
            .filter(|node| {
                exhausted.contains(&node.id) && node.status == crate::types::NodeStatus::Error
            })
            .collect())
    }

    pub fn count_events(&self, filter: &RuntimeEventFilter) -> Result<usize> {
        self.repository.count_events(filter)
    }

    /// Every event kind the journal holds, for the journal filter.
    pub fn event_kinds_present(&self) -> Result<Vec<crate::events::EventKind>> {
        self.repository.event_kinds_present()
    }

    /// Count one kind of event after a cutoff, optionally for one node.
    pub fn count_events_since(
        &self,
        kind: crate::events::EventKind,
        node_id: Option<&str>,
        since_unix: u64,
    ) -> Result<usize> {
        self.repository
            .count_events_since(kind, node_id, since_unix)
    }

    pub(crate) fn count_event_kinds_since(
        &self,
        kinds: &[crate::events::EventKind],
        node_id: Option<&str>,
        since_unix: u64,
    ) -> Result<usize> {
        self.repository
            .count_event_kinds_since(kinds, node_id, since_unix)
    }

    pub fn latest_node_rpc_health(&self, node_id: &str) -> Result<Option<RpcHealthRecord>> {
        crate::core::node_health::latest_node_rpc_health(&self.repository, node_id)
    }

    /// Every node's most recent RPC health probe, keyed by node id, in one read.
    pub fn latest_node_rpc_health_by_node(
        &self,
    ) -> Result<std::collections::BTreeMap<String, RpcHealthRecord>> {
        self.repository.list_latest_rpc_health()
    }

    /// Every remote server's most recent probe record, keyed by server id.
    pub fn latest_remote_server_probes_by_id(
        &self,
    ) -> Result<std::collections::BTreeMap<String, crate::federation::RemoteServerProbeRecord>>
    {
        self.repository.list_latest_remote_server_probes()
    }

    /// Every node's chain state: the stored verdict plus the numbers behind it.
    ///
    /// Fleet-wide because a node's lag is measured against the highest height
    /// among the nodes sharing its chain, so one node's answer needs the group.
    pub fn fleet_chain_view(
        &self,
        nodes: &[NodeConfig],
        now_unix: u64,
    ) -> Result<Vec<crate::core::node_health::NodeChainView>> {
        crate::core::node_health::fleet_chain_view(&self.repository, nodes, now_unix)
    }

    pub(crate) fn fleet_chain_details(
        &self,
        nodes: &[NodeConfig],
        now_unix: u64,
    ) -> Result<Vec<crate::core::node_health::NodeChainDetail>> {
        crate::core::node_health::fleet_chain_details(&self.repository, nodes, now_unix)
    }

    pub fn node_chain_view(
        &self,
        nodes: &[NodeConfig],
        node_id: &str,
        now_unix: u64,
    ) -> Result<Option<crate::core::node_health::NodeChainView>> {
        crate::core::node_health::node_chain_view(&self.repository, nodes, node_id, now_unix)
    }

    pub(crate) fn node_chain_detail(
        &self,
        nodes: &[NodeConfig],
        node_id: &str,
        now_unix: u64,
    ) -> Result<Option<crate::core::node_health::NodeChainDetail>> {
        crate::core::node_health::node_chain_detail(&self.repository, nodes, node_id, now_unix)
    }

    pub(crate) fn load_node_health(&self, id: &str) -> Result<Option<crate::observe::NodeHealth>> {
        self.repository.load_node_health(id)
    }

    /// Every node's stored verdict, worst first.
    pub fn list_node_health(&self) -> Result<Vec<crate::observe::NodeHealth>> {
        self.repository.list_node_health()
    }

    /// The launch material a restored node arrived with, if it is still held.
    ///
    /// A restore deliberately blanks `binary_path` so a backup cannot make this
    /// host run a path chosen on another — and then stashed the original where
    /// nothing could show it, so the operator retyped argv the database was
    /// holding. The word "quarantine" appeared nowhere in `src/web/`.
    pub fn quarantined_runtime_spec(
        &self,
        node_id: &str,
    ) -> Result<Option<crate::repository::QuarantinedRuntimeSpec>> {
        self.repository.quarantined_runtime_spec(node_id)
    }

    /// Whether the watchdog has been told to leave this node alone, and why.
    pub fn node_restart_hold(&self, node_id: &str) -> Result<Option<(u64, String)>> {
        self.repository.node_restart_hold(node_id)
    }

    pub fn node_health_timeline(
        &self,
        node_id: &str,
        limit: usize,
    ) -> Result<Vec<crate::observe::HealthTransition>> {
        crate::core::node_health::node_health_timeline(&self.repository, node_id, limit)
    }

    pub fn node_sample_history(
        &self,
        node_id: &str,
        limit: usize,
    ) -> Result<Vec<crate::observe::NodeSample>> {
        crate::core::node_health::node_sample_history(&self.repository, node_id, limit)
    }

    pub fn node_rpc_health_history(
        &self,
        node_id: &str,
        limit: usize,
    ) -> Result<Vec<RpcHealthRecord>> {
        crate::core::node_health::node_rpc_health_history(&self.repository, node_id, limit)
    }

    pub fn export_backup(
        &self,
        output_dir: impl AsRef<std::path::Path>,
        version: &str,
    ) -> Result<crate::backup::WorkspaceBackupExport> {
        crate::backup::WorkspaceBackupExporter::write(&self.repository, output_dir, version)
    }

    pub fn list_remote_servers(&self) -> Result<Vec<crate::federation::RemoteServerProfile>> {
        self.repository.list_remote_servers()
    }

    pub fn latest_remote_server_probe(
        &self,
        profile_id: &str,
    ) -> Result<Option<crate::federation::RemoteServerProbeRecord>> {
        self.repository.latest_remote_server_probe(profile_id)
    }

    pub fn list_neo_wallet_profiles(&self) -> Result<Vec<crate::wallet::NeoWalletProfile>> {
        self.repository.list_neo_wallet_profiles()
    }

    pub fn list_runtime_catalog_profiles(
        &self,
    ) -> Result<Vec<crate::runtime::RuntimeCatalogProfile>> {
        self.repository.list_runtime_catalog_profiles()
    }

    pub fn list_runtime_installations(&self) -> Result<Vec<crate::runtime::RuntimeInstallation>> {
        self.repository.list_runtime_installations()
    }

    pub fn list_fast_sync_snapshots(&self) -> Result<Vec<FastSyncSnapshot>> {
        self.repository.list_fast_sync_snapshots()
    }

    pub fn load_alert_routing_policy(&self) -> Result<crate::alerts::AlertRoutingPolicy> {
        self.repository.load_alert_routing_policy()
    }

    pub fn load_runtime_upgrade_policy(&self) -> Result<crate::runtime::RuntimeUpgradePolicy> {
        self.repository.load_runtime_upgrade_policy()
    }

    pub fn load_node_signer_key(
        &self,
        node_id: &str,
    ) -> Result<Option<crate::signing::SignerKeyRef>> {
        self.repository.load_node_signer_key(node_id)
    }

    pub fn list_all_signer_bindings(&self) -> Result<Vec<(String, crate::signing::SignerKeyRef)>> {
        self.repository.list_all_signer_bindings()
    }

    pub fn find_node_by_signer_key(
        &self,
        backend_id: &str,
        key_id: &str,
    ) -> Result<Option<String>> {
        self.repository.find_node_by_signer_key(backend_id, key_id)
    }

    /// Resolve a presented API-token secret, or `None` when it matches nothing.
    /// Reading, not writing: a failed lookup leaves the workspace untouched.
    pub fn verify_token_secret(
        &self,
        provided_secret: &str,
    ) -> Result<Option<crate::wallet::ApiToken>> {
        self.repository.verify_token_secret(provided_secret)
    }

    pub fn list_api_tokens(&self) -> Result<Vec<crate::wallet::ApiToken>> {
        self.repository.list_api_tokens()
    }

    pub fn load_watchdog_policy(&self) -> Result<crate::watchdog::RestartPolicy> {
        self.repository.load_watchdog_policy()
    }

    pub fn load_rpc_health_monitor_policy(
        &self,
    ) -> Result<crate::rpc_health::RpcHealthMonitorPolicy> {
        self.repository.load_rpc_health_monitor_policy()
    }

    pub fn load_observation_budget(&self) -> Result<crate::rpc_health::ObservationBudget> {
        self.repository.load_observation_budget()
    }

    pub fn load_remote_federation_monitor_policy(
        &self,
    ) -> Result<crate::federation::RemoteFederationMonitorPolicy> {
        self.repository.load_remote_federation_monitor_policy()
    }

    pub fn load_app_ui_density(&self) -> Result<Option<String>> {
        self.repository.load_app_ui_density()
    }

    pub fn list_remote_server_probes(
        &self,
        remote_server_id: &str,
        limit: usize,
    ) -> Result<Vec<crate::federation::RemoteServerProbeRecord>> {
        self.repository
            .list_remote_server_probes(remote_server_id, limit)
    }

    pub(crate) fn alert_evidence(
        &self,
        node: Option<&str>,
        limit: usize,
    ) -> Result<(
        crate::alerts::AlertRoutingPolicy,
        crate::repository::outbox::Summary,
        crate::repository::outbox::History,
    )> {
        self.repository.alert_evidence(node, limit)
    }

    pub fn list_alert_deliveries(&self, limit: usize) -> Result<Vec<crate::alerts::AlertDelivery>> {
        self.repository.list_alert_deliveries(limit)
    }

    pub fn load_hermes_agent(
        &self,
        node_id: &str,
    ) -> Result<Option<crate::agents::HermesAgentAssociation>> {
        self.repository.load_hermes_agent(node_id)
    }

    pub fn list_hermes_agents(&self) -> Result<Vec<crate::agents::HermesAgentAssociation>> {
        self.repository.list_hermes_agents()
    }

    pub fn held_node_ids(&self) -> Result<std::collections::BTreeSet<String>> {
        self.repository.held_node_ids()
    }

    pub fn list_plugin_installations(
        &self,
        node_id: &str,
    ) -> Result<Vec<crate::plugins::PluginInstallation>> {
        self.repository.list_plugin_installations(node_id)
    }

    pub fn list_all_plugin_installations(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Vec<crate::plugins::PluginInstallation>>> {
        self.repository.list_all_plugin_installations()
    }

    pub fn load_node_wallet(&self, node_id: &str) -> Result<Option<String>> {
        self.repository.load_node_wallet(node_id)
    }

    pub fn list_all_node_wallets(&self) -> Result<Vec<(String, String)>> {
        self.repository.list_all_node_wallets()
    }

    pub(crate) fn node_list_inventory(&self) -> Result<crate::repository::NodeListInventory> {
        self.repository.node_list_inventory()
    }

    pub(crate) fn agent_node_inventory(&self) -> Result<crate::repository::AgentNodeInventory> {
        self.repository.agent_node_inventory()
    }

    /// Every per-node fact the fleet API needs, read on one connection.
    pub fn workspace_node_inventory(&self) -> Result<crate::repository::WorkspaceNodeInventory> {
        self.repository.workspace_node_inventory()
    }

    pub fn list_hermes_skills(
        &self,
        node_id: &str,
    ) -> Result<Vec<crate::agents::hermes_skill::HermesSkill>> {
        self.repository.list_hermes_skills(node_id)
    }

    /// Every stored agent skill grouped by node id, newest workspace read in one pass.
    pub fn list_all_hermes_skills(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Vec<crate::agents::hermes_skill::HermesSkill>>>
    {
        self.repository.list_all_hermes_skills()
    }

    pub fn load_hermes_skill(
        &self,
        node_id: &str,
        skill_id: &str,
    ) -> Result<Option<crate::agents::hermes_skill::HermesSkill>> {
        self.repository.load_hermes_skill(node_id, skill_id)
    }
}
