# Measurement harness

The benchmark executable must emit machine-readable JSON with a corpus identity,
Git revision, FastCQ format and grammar versions, engine, workload, elapsed time,
bytes processed, persistent database and sidecar bytes, CPU, peak RSS, and sample
count. Query workloads report raw samples so p50, p95, p99, and maximum can be
recalculated.

The first harness milestone records environment and Git corpus metadata. Later
tasks add ingestion and query measurements through stable application interfaces.
