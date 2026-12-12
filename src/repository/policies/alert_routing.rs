use super::*;

use crate::events::EventKind;

impl Repository {
    pub fn load_alert_routing_policy(&self) -> Result<AlertRoutingPolicy> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        Self::alert_policy_on(&tx)
    }

    pub(in crate::repository) fn alert_policy_on(
        connection: &Connection,
    ) -> Result<AlertRoutingPolicy> {
        let default_policy = AlertRoutingPolicy::default();
        let webhook_url = load_setting(connection, SETTING_ALERT_ROUTING_WEBHOOK_URL)?
            .and_then(|value| normalized_webhook_url(&value).ok());
        let policy = AlertRoutingPolicy {
            enabled: load_setting(connection, SETTING_ALERT_ROUTING_ENABLED)?
                .as_deref()
                .map_or(default_policy.enabled, parse_bool_setting),
            provider: load_setting(connection, SETTING_ALERT_ROUTING_PROVIDER)?
                .as_deref()
                .and_then(|value| AlertProvider::from_str(value).ok())
                .unwrap_or(default_policy.provider),
            min_severity: load_setting(connection, SETTING_ALERT_ROUTING_MIN_SEVERITY)?
                .as_deref()
                .and_then(|value| EventSeverity::from_str(value).ok())
                .unwrap_or(default_policy.min_severity),
            webhook_url,
            timeout_seconds: load_setting(connection, SETTING_ALERT_ROUTING_TIMEOUT_SECONDS)?
                .as_deref()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(default_policy.timeout_seconds),
            // An unrecognised kind is dropped rather than failing the load: a
            // workspace written by a newer build must not leave an operator
            // with no alert policy at all, and the ones this build does know
            // still route.
            kinds: load_setting(connection, SETTING_ALERT_ROUTING_KINDS)?
                .map(|value| {
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|entry| !entry.is_empty())
                        .filter_map(|entry| EventKind::from_str(entry).ok())
                        .collect()
                })
                .unwrap_or_default(),
            node_ids: load_setting(connection, SETTING_ALERT_ROUTING_NODE_IDS)?
                .map(|value| {
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|entry| !entry.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        }
        .normalized();
        Ok(policy)
    }

    pub fn save_alert_routing_policy(&self, policy: AlertRoutingPolicy) -> Result<()> {
        self.save_alert_routing_checked(policy, None)
    }

    pub(crate) fn save_alert_routing_checked(
        &self,
        policy: AlertRoutingPolicy,
        expected: Option<&AlertRoutingPolicy>,
    ) -> Result<()> {
        if let Some(message) = policy.validation_message() {
            anyhow::bail!(message);
        }
        let policy = policy.normalized();
        let mut connection = self.connection()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let before = Self::alert_policy_on(&transaction)?;
        if let Some(expected) = expected {
            anyhow::ensure!(expected == &before, "告警设置已变化，请重新预览。");
        }
        save_setting(
            &transaction,
            SETTING_ALERT_ROUTING_ENABLED,
            if policy.enabled { "true" } else { "false" },
        )?;
        save_setting(
            &transaction,
            SETTING_ALERT_ROUTING_PROVIDER,
            &policy.provider.to_string(),
        )?;
        save_setting(
            &transaction,
            SETTING_ALERT_ROUTING_MIN_SEVERITY,
            &policy.min_severity.to_string(),
        )?;
        save_setting(
            &transaction,
            SETTING_ALERT_ROUTING_WEBHOOK_URL,
            policy.webhook_url.as_deref().unwrap_or(""),
        )?;
        save_setting(
            &transaction,
            SETTING_ALERT_ROUTING_TIMEOUT_SECONDS,
            &policy.timeout_seconds.to_string(),
        )?;
        save_setting(
            &transaction,
            SETTING_ALERT_ROUTING_KINDS,
            &policy
                .kinds
                .iter()
                .map(|kind| kind.label())
                .collect::<Vec<_>>()
                .join(","),
        )?;
        save_setting(
            &transaction,
            SETTING_ALERT_ROUTING_NODE_IDS,
            &policy.node_ids.join(","),
        )?;
        if before != policy {
            let drop_all = !policy.enabled
                || before.webhook_url != policy.webhook_url
                || before.provider != policy.provider;
            Self::cancel_pending_alerts(&transaction, &before, drop_all)?;
        }
        if expected.is_some() && before != policy {
            let message = format!(
                "Alert delivery {} via {}, minimum {}, {} kind filters, {} node filters",
                if policy.enabled { "enabled" } else { "paused" },
                policy.provider,
                policy.min_severity,
                policy.kinds.len(),
                policy.node_ids.len()
            );
            transaction.execute("INSERT INTO runtime_events(occurred_at_unix,kind,severity,message) VALUES (?1,?2,'info',?3)",
            params![current_unix_time()?, EventKind::AlertRoutingPolicyUpdated.label(),message])?;
        }
        transaction.commit()?;
        Ok(())
    }
}
