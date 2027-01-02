use super::*;

/// The value of one sample of the exposition.
fn sample(metrics: &OperationalMetrics, key: &str) -> u64 {
    let exposition = metrics.export_prometheus();
    let value = exposition
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(' '));
    value
        .and_then(|value| value.parse().ok())
        .expect("test: a sample")
}

const STATUSES: [(&str, QueryOutcome); 3] = [
    ("success", QueryOutcome::Success),
    ("error", QueryOutcome::Error),
    ("rate_limited", QueryOutcome::RateLimited),
];

/// A query moves the counter of how it ended and that of what it is, by one,
/// and no other.
#[test]
fn a_query_is_counted_once_under_what_it_is_and_how_it_ended() {
    let kinds = [
        ("vector", QueryKind::Vector),
        ("graph", QueryKind::Graph),
        ("hybrid", QueryKind::Hybrid),
        ("other", QueryKind::Other),
    ];
    for (kind_name, kind) in kinds {
        for (status, outcome) in STATUSES {
            let metrics = OperationalMetrics::new();
            metrics.record_query(kind, outcome);
            for (other, _) in STATUSES {
                let key = format!("velesdb_queries_total{{status=\"{other}\"}}");
                assert_eq!(sample(&metrics, &key), u64::from(other == status), "{key}");
            }
            for (other, _) in &kinds[..3] {
                let key = format!("velesdb_queries_by_type{{type=\"{other}\"}}");
                assert_eq!(
                    sample(&metrics, &key),
                    u64::from(*other == kind_name),
                    "{key}"
                );
            }
        }
    }
}

#[test]
fn test_operational_metrics_gauges() {
    let metrics = OperationalMetrics::new();

    metrics.set_documents(1000);
    metrics.set_index_size(1024 * 1024);
    metrics.inc_connections();
    metrics.inc_connections();
    metrics.dec_connections();

    assert_eq!(metrics.documents_total.load(Ordering::Relaxed), 1000);
    assert_eq!(
        metrics.index_size_bytes.load(Ordering::Relaxed),
        1024 * 1024
    );
    assert_eq!(metrics.active_connections.load(Ordering::Relaxed), 1);
}

#[test]
fn test_operational_metrics_prometheus_export() {
    let metrics = OperationalMetrics::new();
    metrics.set_documents(100);

    let output = metrics.export_prometheus();

    assert!(output.contains("velesdb_queries_total"));
    assert!(output.contains("velesdb_documents_total 100"));
    assert!(output.contains("# TYPE"));
    assert!(output.contains("# HELP"));
}
