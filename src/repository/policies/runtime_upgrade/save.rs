use super::{
    settings::{save_bool, save_display, save_optional_display},
    *,
};

impl Repository {
    /// A user can cancel or edit a schedule while a download is running.
    /// Only advance timestamps on the unchanged schedule.
    pub(crate) fn finish_runtime_upgrade_pass(
        &self,
        before: &RuntimeUpgradePolicy,
        now: u64,
        applied: bool,
    ) -> Result<bool> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if Self::read_upgrade_policy(&tx)? != *before {
            return Ok(false);
        }
        save_display(&tx, SETTING_RUNTIME_UPGRADE_LAST_CHECKED_AT_UNIX, now)?;
        if applied {
            save_display(&tx, SETTING_RUNTIME_UPGRADE_LAST_APPLIED_AT_UNIX, now)?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn save_runtime_upgrade_policy(&self, policy: &RuntimeUpgradePolicy) -> Result<()> {
        let policy = normalized_runtime_upgrade_policy(policy);
        validate_runtime_upgrade_policy(&policy)?;
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        Self::save_policy(&transaction, &policy)?;
        transaction.commit()?;
        Ok(())
    }

    pub(crate) fn commit_upgrade_schedule(
        &self,
        before: &RuntimeUpgradePolicy,
        after: &RuntimeUpgradePolicy,
        profile: Option<&crate::runtime::RuntimeCatalogProfile>,
        message: &str,
    ) -> Result<()> {
        validate_runtime_upgrade_policy(after)?;
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        anyhow::ensure!(
            Self::read_upgrade_policy(&tx)? == *before,
            "策略已变更，请重新预览。"
        );
        if after.enabled {
            let p = profile.context("缺少签名目录。")?;
            anyhow::ensure!(
                after.require_signed_catalog
                    && p.enabled
                    && Some(&p.id) == after.catalog_profile_id.as_ref()
                    && self.list_runtime_catalog_profiles()?.contains(p),
                "目录已变更，请重新预览。"
            );
        }
        Self::save_with_event(tx, after, message)
    }

    /// Settings may opt out of catalogue signatures explicitly. A repair
    /// request can only replace invalid configuration with disabled defaults.
    pub(crate) fn save_upgrade_form(
        &self,
        policy: Option<&RuntimeUpgradePolicy>,
        message: &str,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current = Self::read_upgrade_policy(&tx);
        let next = if let Some(policy) = policy {
            let current = current?;
            let mut next = normalized_runtime_upgrade_policy(policy);
            next.last_checked_at_unix = current.last_checked_at_unix;
            next.last_applied_at_unix = current.last_applied_at_unix;
            validate_runtime_upgrade_policy(&next)?;
            next
        } else {
            anyhow::ensure!(
                current.is_err_and(|e| Self::invalid_upgrade_policy(&e)),
                "Schedule changed. Reload Settings."
            );
            RuntimeUpgradePolicy::disabled()
        };
        Self::save_with_event(tx, &next, message)
    }

    fn save_with_event(
        tx: rusqlite::Transaction<'_>,
        after: &RuntimeUpgradePolicy,
        message: &str,
    ) -> Result<()> {
        Self::save_policy(&tx, after)?;
        tx.execute("INSERT INTO runtime_events(occurred_at_unix,kind,severity,message) VALUES(?1,?2,'info',?3)",
            rusqlite::params![crate::repository::current_unix_time()?, crate::events::EventKind::RuntimeUpgradePolicyUpdated.to_string(),message])?;
        tx.commit()?;
        Ok(())
    }

    fn save_policy(
        transaction: &rusqlite::Transaction<'_>,
        policy: &RuntimeUpgradePolicy,
    ) -> Result<()> {
        save_bool(transaction, SETTING_RUNTIME_UPGRADE_ENABLED, policy.enabled)?;
        save_setting(
            transaction,
            SETTING_RUNTIME_UPGRADE_CATALOG_PROFILE_ID,
            policy.catalog_profile_id.as_deref().unwrap_or(""),
        )?;
        save_display(
            transaction,
            SETTING_RUNTIME_UPGRADE_INTERVAL_MINUTES,
            policy.interval_minutes,
        )?;
        save_bool(
            transaction,
            SETTING_RUNTIME_UPGRADE_REQUIRE_SIGNED_CATALOG,
            policy.require_signed_catalog,
        )?;
        save_display(
            transaction,
            SETTING_RUNTIME_UPGRADE_MAX_NODES_PER_RUN,
            policy.max_nodes_per_run,
        )?;
        save_bool(
            transaction,
            SETTING_RUNTIME_UPGRADE_MAINTENANCE_WINDOW_ENABLED,
            policy.maintenance_window_enabled,
        )?;
        save_display(
            transaction,
            SETTING_RUNTIME_UPGRADE_MAINTENANCE_WINDOW_START_MINUTE_UTC,
            policy.maintenance_window_start_minute_utc,
        )?;
        save_display(
            transaction,
            SETTING_RUNTIME_UPGRADE_MAINTENANCE_WINDOW_END_MINUTE_UTC,
            policy.maintenance_window_end_minute_utc,
        )?;
        save_display(
            transaction,
            SETTING_RUNTIME_UPGRADE_WAVE_DELAY_MINUTES,
            policy.wave_delay_minutes,
        )?;
        save_optional_display(
            transaction,
            SETTING_RUNTIME_UPGRADE_LAST_CHECKED_AT_UNIX,
            policy.last_checked_at_unix,
        )?;
        save_optional_display(
            transaction,
            SETTING_RUNTIME_UPGRADE_LAST_APPLIED_AT_UNIX,
            policy.last_applied_at_unix,
        )?;
        Ok(())
    }
}
