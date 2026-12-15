use super::sample_history_chart;

#[test]
fn unreadable_sample_history_is_named_rather_than_reported_as_no_samples() {
    let rendered = sample_history_chart(Err(anyhow::anyhow!("database is locked")), None);
    assert!(
        rendered.contains("sampled history for this node could not be read"),
        "the read failure must be named: {rendered}"
    );
    assert!(rendered.contains("database is locked"));
    assert!(
        !rendered.contains("Not enough sampled history yet to plot"),
        "a read failure must not be reported as no recorded samples: {rendered}"
    );
}
