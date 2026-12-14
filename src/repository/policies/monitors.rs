use super::*;

impl Repository {
    pub fn load_rpc_health_monitor_policy(&self) -> Result<RpcHealthMonitorPolicy> {
        let connection = self.connection()?;
        let default_policy = RpcHealthMonitorPolicy::enabled_default();
        let policy = RpcHealthMonitorPolicy {
            enabled: load_setting(&connection, SETTING_RPC_HEALTH_MONITOR_ENABLED)?
                .as_deref()
                .map_or(default_policy.enabled, parse_bool_setting),
            interval_seconds: load_setting(
                &connection,
                SETTING_RPC_HEALTH_MONITOR_INTERVAL_SECONDS,
            )?
            .as_deref()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(default_policy.interval_seconds),
        }
        .normalized();
        Ok(policy)
    }

    pub fn save_rpc_health_monitor_policy(&self, policy: RpcHealthMonitorPolicy) -> Result<()> {
        let policy = policy.normalized();
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        save_setting(
            &transaction,
            SETTING_RPC_HEALTH_MONITOR_ENABLED,
            if policy.enabled { "true" } else { "false" },
        )?;
        save_setting(
            &transaction,
            SETTING_RPC_HEALTH_MONITOR_INTERVAL_SECONDS,
            &policy.interval_seconds.to_string(),
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// How much of one observation pass the sampling loop may spend.
    pub fn load_observation_budget(&self) -> Result<ObservationBudget> {
        let connection = self.connection()?;
        let default_budget = ObservationBudget::default();
        let budget = ObservationBudget {
            max_nodes_per_tick: load_setting(&connection, SETTING_OBSERVATION_MAX_NODES_PER_TICK)?
                .as_deref()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(default_budget.max_nodes_per_tick),
            probe_timeout_seconds: load_setting(
                &connection,
                SETTING_OBSERVATION_PROBE_TIMEOUT_SECONDS,
            )?
            .as_deref()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(default_budget.probe_timeout_seconds),
        }
        .normalized();
        Ok(budget)
    }

    pub fn save_observation_budget(&self, budget: ObservationBudget) -> Result<()> {
        let budget = budget.normalized();
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        save_setting(
            &transaction,
            SETTING_OBSERVATION_MAX_NODES_PER_TICK,
            &budget.max_nodes_per_tick.to_string(),
        )?;
        save_setting(
            &transaction,
            SETTING_OBSERVATION_PROBE_TIMEOUT_SECONDS,
            &budget.probe_timeout_seconds.to_string(),
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn load_remote_federation_monitor_policy(&self) -> Result<RemoteFederationMonitorPolicy> {
        Self::federation_policy_on(&self.connection()?)
    }

    pub(in crate::repository) fn federation_policy_on(
        connection: &Connection,
    ) -> Result<RemoteFederationMonitorPolicy> {
        let default_policy = RemoteFederationMonitorPolicy::enabled_default();
        let policy = RemoteFederationMonitorPolicy {
            enabled: load_setting(connection, SETTING_REMOTE_FEDERATION_MONITOR_ENABLED)?
                .as_deref()
                .map_or(default_policy.enabled, parse_bool_setting),
            interval_seconds: load_setting(
                connection,
                SETTING_REMOTE_FEDERATION_MONITOR_INTERVAL_SECONDS,
            )?
            .as_deref()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(default_policy.interval_seconds),
        }
        .normalized();
        Ok(policy)
    }

    pub fn save_remote_federation_monitor_policy(
        &self,
        policy: RemoteFederationMonitorPolicy,
    ) -> Result<()> {
        let policy = policy.normalized();
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        save_setting(
            &transaction,
            SETTING_REMOTE_FEDERATION_MONITOR_ENABLED,
            if policy.enabled { "true" } else { "false" },
        )?;
        save_setting(
            &transaction,
            SETTING_REMOTE_FEDERATION_MONITOR_INTERVAL_SECONDS,
            &policy.interval_seconds.to_string(),
        )?;
        transaction.commit()?;
        Ok(())
    }
}
