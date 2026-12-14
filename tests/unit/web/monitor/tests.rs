use super::*;

fn reading(at_unix: u64, cpu: f32, memory: f32) -> HostSample {
    HostSample {
        at_unix,
        cpu_usage_percent: cpu,
        memory_usage_percent: memory,
    }
}

/// The `d` attribute of every path in the rendered chart, in document order.
fn drawn_paths(chart: &str) -> Vec<&str> {
    chart
        .split("d=\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap_or_default())
        .collect()
}

/// A stretch with no readings is not a load that ramped from one end of it to
/// the other. The chart used to join every consecutive pair, so a stalled tick
/// drew a line across the stall, and the caption claimed the configured
/// interval rather than the one that was recorded.
#[test]
fn a_gap_in_the_readings_is_not_drawn_as_a_line() {
    let history = vec![
        reading(1_000, 10.0, 20.0),
        reading(1_010, 12.0, 21.0),
        reading(1_020, 14.0, 22.0),
        reading(1_500, 90.0, 30.0),
        reading(1_510, 15.0, 23.0),
    ];

    let chart = host_chart(&history, 1_510);

    let paths = drawn_paths(&chart);
    assert_eq!(paths.len(), 2, "one path per series: {chart}");
    for path in &paths {
        assert_eq!(
            path.matches('M').count(),
            2,
            "the series has to start again after the gap: {path}"
        );
        assert_eq!(
            path.matches('L').count(),
            3,
            "readings either side of the gap stay joined: {path}"
        );
    }
    assert!(
        chart.contains("1 gap of"),
        "the caption must say so: {chart}"
    );
    assert!(
        chart.contains("one every 10s"),
        "unexpected caption: {chart}"
    );
}

#[test]
fn a_steady_series_is_one_line_and_reports_the_cadence_that_was_recorded() {
    let history = vec![
        reading(2_000, 5.0, 50.0),
        reading(2_030, 6.0, 51.0),
        reading(2_060, 7.0, 52.0),
    ];

    let chart = host_chart(&history, 2_060);

    for path in drawn_paths(&chart) {
        assert_eq!(path.matches('M').count(), 1, "one unbroken line: {path}");
        assert_eq!(path.matches('L').count(), 2, "unexpected path: {path}");
    }
    assert!(
        chart.contains("one every 30s"),
        "the caption has to describe the recorded cadence, not the configured one: {chart}"
    );
    assert!(
        !chart.contains("gap of") && !chart.contains("gaps, longest"),
        "nothing was missed: {chart}"
    );
}

#[test]
fn a_single_reading_is_not_drawn_as_a_line() {
    let chart = host_chart(&[reading(3_000, 1.0, 2.0)], 3_000);

    assert!(
        chart.contains("a line needs at least two points"),
        "unexpected chart: {chart}"
    );
    assert!(drawn_paths(&chart).is_empty());
}
