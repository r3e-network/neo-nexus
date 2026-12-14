use super::*;

pub(in crate::repository::schema) fn create_indexes(connection: &Connection) -> Result<()> {
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_runtime_events_recent
         ON runtime_events (occurred_at_unix DESC, id DESC)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_alert_deliveries_recent
         ON alert_deliveries (attempted_at_unix DESC, id DESC)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_rpc_health_checks_node_recent
         ON rpc_health_checks (node_id, checked_at_unix DESC, id DESC)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_remote_servers_enabled
         ON remote_servers (enabled DESC, name COLLATE NOCASE ASC)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_remote_server_probe_records_recent
         ON remote_server_probe_records (remote_server_id, checked_at_unix DESC, id DESC)",
        [],
    )?;
    // Every read of this table is "the most recent samples for one node", which
    // is what the derivations walk backwards over.
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_node_samples_recent
         ON node_samples (node_id, sampled_at_unix DESC, id DESC)",
        [],
    )?;
    // The attention queue asks "which nodes are not healthy", fleet-wide, on
    // every page load of the home screen.
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_node_health_state_by_state
         ON node_health_state (state, since_unix ASC)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_node_health_transitions_recent
         ON node_health_transitions (node_id, at_unix DESC, id DESC)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_api_tokens_secret_hash
         ON api_tokens (secret_hash)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_runtime_events_node_recent
         ON runtime_events (node_id, occurred_at_unix DESC, id DESC)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_runtime_events_kind
         ON runtime_events (kind, occurred_at_unix DESC, id DESC)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_alert_deliveries_event_id
         ON alert_deliveries (event_id)",
        [],
    )?;
    // Two procedures with the same name on one node are two different things
    // to the operator reading the list and to the agent choosing one by name,
    // so the second is refused rather than shadowing the first. Compared
    // without regard to case because a name that differs only in case reads
    // as the same procedure.
    connection.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS hermes_skills_node_name
         ON hermes_skills (node_id, name COLLATE NOCASE)",
        [],
    )?;
    Ok(())
}
