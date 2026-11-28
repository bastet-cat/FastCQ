//! Measurement records are application outputs. Adapters provide observations.

use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Duration;

/// A measurement that may not be available on the current platform or for the
/// selected workload. `reason` makes an absent value distinguishable from 0.
#[derive(Debug, Clone, Serialize)]
pub struct Observed<T> {
    pub value: Option<T>,
    pub unavailable_reason: Option<String>,
}

impl<T> Observed<T> {
    pub fn measured(value: T) -> Self {
        Self {
            value: Some(value),
            unavailable_reason: None,
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            value: None,
            unavailable_reason: Some(reason.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PhaseMeasurement {
    pub name: String,
    pub elapsed_micros: u128,
    pub bytes_processed: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueryLatencySummary {
    pub sample_count: usize,
    pub p50_micros: Option<u64>,
    pub p95_micros: Option<u64>,
    pub p99_micros: Option<u64>,
    pub max_micros: Option<u64>,
    pub unavailable_reason: Option<String>,
}

impl QueryLatencySummary {
    pub fn from_samples(samples: &[u64]) -> Self {
        if samples.is_empty() {
            return Self {
                sample_count: 0,
                p50_micros: None,
                p95_micros: None,
                p99_micros: None,
                max_micros: None,
                unavailable_reason: Some("no query samples were collected".into()),
            };
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let percentile = |percent: usize| {
            let index = (percent * sorted.len()).div_ceil(100).saturating_sub(1);
            sorted[index]
        };
        Self {
            sample_count: sorted.len(),
            p50_micros: Some(percentile(50)),
            p95_micros: Some(percentile(95)),
            p99_micros: Some(percentile(99)),
            max_micros: sorted.last().copied(),
            unavailable_reason: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MeasurementRun {
    pub schema_version: u32,
    pub product_version: String,
    pub source_revision: String,
    pub corpus_id: String,
    pub corpus_revision: String,
    pub format_version: String,
    pub engine: String,
    pub workload: String,
    pub elapsed_micros: u128,
    pub source_bytes_processed: u64,
    pub database_bytes: u64,
    pub sidecar_bytes: u64,
    pub peak_rss_bytes: Option<u64>,
    pub cpu_micros: Option<u128>,
    pub cpu_unavailable_reason: Option<String>,
    pub query_samples_micros: Vec<u64>,
    pub phases: Vec<PhaseMeasurement>,
    pub metadata: BTreeMap<String, String>,
}

impl MeasurementRun {
    pub fn elapsed(&self) -> Duration {
        Duration::from_micros(self.elapsed_micros.min(u64::MAX as u128) as u64)
    }

    pub fn bytes_per_second(&self) -> Option<f64> {
        (self.elapsed_micros > 0)
            .then(|| self.source_bytes_processed as f64 * 1_000_000.0 / self.elapsed_micros as f64)
    }

    pub fn physical_bytes(&self) -> u64 {
        self.database_bytes.saturating_add(self.sidecar_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(elapsed_micros: u128) -> MeasurementRun {
        MeasurementRun {
            schema_version: 1,
            product_version: "test".into(),
            source_revision: "source".into(),
            corpus_id: "fixture".into(),
            corpus_revision: "fixture-1".into(),
            format_version: "format-1".into(),
            engine: "turso".into(),
            workload: "cold-ingest".into(),
            elapsed_micros,
            source_bytes_processed: 4_000_000,
            database_bytes: 100,
            sidecar_bytes: 25,
            peak_rss_bytes: Some(300),
            cpu_micros: Some(900),
            cpu_unavailable_reason: None,
            query_samples_micros: Vec::new(),
            phases: Vec::new(),
            metadata: BTreeMap::new(),
        }
    }

    #[test]
    fn reports_throughput_and_physical_bytes_with_sidecars() {
        let report = run(2_000_000);
        assert_eq!(report.physical_bytes(), 125);
        assert_eq!(report.bytes_per_second(), Some(2_000_000.0));
        assert_eq!(report.elapsed(), Duration::from_secs(2));
    }

    #[test]
    fn zero_duration_does_not_report_infinite_throughput() {
        assert_eq!(run(0).bytes_per_second(), None);
    }

    #[test]
    fn measurement_report_serializes_as_json() {
        let report = run(10);
        let json = serde_json::to_value(report).unwrap();
        assert_eq!(json["engine"], "turso");
        assert_eq!(json["sidecar_bytes"], 25);
        assert_eq!(json["schema_version"], 1);
    }

    #[test]
    fn query_percentiles_are_reproducible_and_nearest_rank() {
        let summary = QueryLatencySummary::from_samples(&[90, 10, 50, 30, 70, 100, 20, 40, 60, 80]);
        assert_eq!(summary.p50_micros, Some(50));
        assert_eq!(summary.p95_micros, Some(100));
        assert_eq!(summary.p99_micros, Some(100));
        assert_eq!(summary.max_micros, Some(100));
    }

    #[test]
    fn absent_query_measurements_are_explicit() {
        let summary = QueryLatencySummary::from_samples(&[]);
        assert_eq!(summary.sample_count, 0);
        assert!(summary.p50_micros.is_none());
        assert!(summary.unavailable_reason.is_some());
    }
}
