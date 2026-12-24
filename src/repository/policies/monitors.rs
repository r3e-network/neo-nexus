use super::*;

/// Policy recovery and inventory recovery are independent. An unreadable
/// inventory must not look like an empty fleet or a failed policy read.
pub(crate) struct ObservationSnapshot {
    pub(crate) monitor: RpcHealthMonitorPolicy,
    pub(crate) budget: ObservationBudget,
    pub(crate) nodes: Result<Vec<NodeConfig>>,
    pub(crate) writer: ObservationWriter,
}

impl Repository {
    #[cfg(test)]
    pub(crate) fn observation_snapshot(&self) -> Result<ObservationSnapshot> {
        self.observation_snapshot_for(|nodes, _, _| !nodes.is_empty())
    }

    /// Decide whether there is work using only the in-memory scheduler.
    /// Release the read transaction before probing or recording any events.
    pub(crate) fn observation_snapshot_for(
        &self,
        has_work: impl FnOnce(&[NodeConfig], &RpcHealthMonitorPolicy, &ObservationBudget) -> bool,
    ) -> Result<ObservationSnapshot> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        let monitor = Self::rpc_monitor_on(&tx)?;
        let budget = Self::observation_budget_on(&tx).map_err(|error| {
            anyhow::anyhow!("failed to read the observation batch and timeout: {error}")
        })?;
        let mut last_event = 0;
        let nodes = if monitor.enabled {
            Self::query_nodes_on(&tx, None).and_then(|nodes| {
                // A timestamp cannot order a restart and a read in the same second.
                if has_work(&nodes, &monitor, &budget) {
                    last_event = crate::repository::events_health::observation::event_mark(&tx)?;
                }
                Ok(nodes)
            })
        } else {
            Ok(Vec::new())
        };
        tx.commit()?;
        Ok(ObservationSnapshot {
            monitor,
            budget,
            nodes,
            writer: ObservationWriter {
                db: connection,
                last_event,
            },
        })
    }

    pub fn load_rpc_health_monitor_policy(&self) -> Result<RpcHealthMonitorPolicy> {
        Self::rpc_monitor_on(&self.connection()?)
    }

    pub(in crate::repository) fn rpc_monitor_on(
        connection: &Connection,
    ) -> Result<RpcHealthMonitorPolicy> {
        let default_policy = RpcHealthMonitorPolicy::enabled_default();
        let policy = RpcHealthMonitorPolicy {
            enabled: load_setting(connection, SETTING_RPC_HEALTH_MONITOR_ENABLED)?
                .as_deref()
                .map_or(default_policy.enabled, parse_bool_setting),
            interval_seconds: load_setting(
                connection,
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
        Self::observation_budget_on(&self.connection()?)
    }

    fn observation_budget_on(connection: &Connection) -> Result<ObservationBudget> {
        let default_budget = ObservationBudget::default();
        let budget = ObservationBudget {
            max_nodes_per_tick: load_setting(connection, SETTING_OBSERVATION_MAX_NODES_PER_TICK)?
                .as_deref()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(default_budget.max_nodes_per_tick),
            probe_timeout_seconds: load_setting(
                connection,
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
