use super::*;

#[test]
fn filter_process_rows_prioritizes_missing_then_resource_pressure() {
    let rows = filter_process_rows(
        &[
            observed("low", "Low CPU", 10.0, 256),
            observed("hot", "Hot CPU", 76.0, 768),
        ],
        &[missing("gone", "Gone PID")],
        &ProcessFilter::default(),
    );

    assert_eq!(rows[0].node_id(), "gone");
    assert_eq!(rows[1].node_id(), "hot");
    assert_eq!(rows[2].node_id(), "low");
}

#[test]
fn filter_process_rows_applies_state_pressure_and_query_filters() {
    let observed_rows = [
        observed("hot-rpc", "RPC Hot", 88.0, 1024),
        observed("cold", "Cold Node", 4.0, 128),
    ];
    let missing_rows = [missing("missing-rpc", "RPC Missing")];

    let rows = filter_process_rows(
        &observed_rows,
        &missing_rows,
        &ProcessFilter::new(Some(ProcessStateFilter::Observed), true, true, "rpc"),
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].node_id(), "hot-rpc");

    let missing = filter_process_rows(
        &observed_rows,
        &missing_rows,
        &ProcessFilter::new(Some(ProcessStateFilter::Missing), false, false, "rpc"),
    );
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].node_id(), "missing-rpc");
}

/// A node scope is exact, and it survives whatever else is filtered on.
///
/// The page used to scope itself by putting the node name into the search box,
/// which is a substring match over names, ids and every reading in the row: a
/// node named `rpc-1` was matched by a search for `rpc`, and typing any search
/// at all widened the table back out to the whole host.
#[test]
fn a_node_scope_is_exact_and_survives_a_search() {
    let observed_rows = [
        observed("rpc-1", "RPC One", 10.0, 256),
        observed("rpc-2", "RPC Two", 20.0, 256),
        observed("cold", "Cold Node", 4.0, 128),
    ];
    let missing_rows = [missing("rpc-1", "RPC One")];

    let scoped = filter_process_rows(
        &observed_rows,
        &missing_rows,
        &ProcessFilter::default().scoped_to("rpc-1"),
    );
    assert_eq!(
        scoped.len(),
        2,
        "one observed row and one missing row: {scoped:?}"
    );
    assert!(scoped.iter().all(|row| row.node_id() == "rpc-1"));

    // A search that matches the other nodes too must not widen the scope.
    let searched = filter_process_rows(
        &observed_rows,
        &missing_rows,
        &ProcessFilter::new(None, false, false, "rpc").scoped_to("rpc-1"),
    );
    assert_eq!(searched.len(), 2, "{searched:?}");
    assert!(searched.iter().all(|row| row.node_id() == "rpc-1"));

    let partial = filter_process_rows(
        &observed_rows,
        &missing_rows,
        &ProcessFilter::default().scoped_to("rpc"),
    );
    assert!(
        partial.is_empty(),
        "a node scope is not a substring match: {partial:?}"
    );
}

fn observed(id: &str, name: &str, cpu: f32, memory_mib: u64) -> NodeProcessMetrics {
    NodeProcessMetrics {
        node_id: id.to_string(),
        node_name: name.to_string(),
        pid: 100,
        cpu_usage_percent: cpu,
        memory_bytes: memory_mib * 1024 * 1024,
        virtual_memory_bytes: memory_mib * 2 * 1024 * 1024,
        run_time_seconds: 60,
        status: "run".to_string(),
    }
}

fn missing(id: &str, name: &str) -> MissingProcessMetric {
    MissingProcessMetric {
        node_id: id.to_string(),
        node_name: name.to_string(),
        pid: 200,
    }
}
