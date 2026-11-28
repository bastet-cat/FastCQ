//! Same-payload SQLite/Turso baseline. Run with:
//! cargo bench --bench storage-comparison -- --rows 2000

use rusqlite::{Connection as SqliteConnection, params as sqlite_params};
use serde::Serialize;
use std::{env, fs, path::Path, time::Instant};
use turso::{Builder, params};

#[derive(Serialize)]
struct EngineResult {
    engine: &'static str,
    write_micros: u128,
    point_query_samples_micros: Vec<u128>,
    point_query_p50_micros: u128,
    point_query_p95_micros: u128,
    point_query_p99_micros: u128,
    point_query_max_micros: u128,
    full_scan_micros: u128,
    payload_bytes: u64,
    rows_read: usize,
    physical_bytes_after_close: u64,
    sidecar_bytes_after_close: u64,
}

#[derive(Serialize)]
struct Report {
    format: &'static str,
    workload: &'static str,
    rows: usize,
    query_samples: usize,
    compression: &'static str,
    payload_bytes: u64,
    engines: Vec<EngineResult>,
    limitations: Vec<&'static str>,
}

fn main() -> anyhow::Result<()> {
    let rows = env::args()
        .skip_while(|arg| arg != "--rows")
        .nth(1)
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(2_000)
        .max(1);
    let root = env::temp_dir().join(format!("fastcq-storage-bench-{}", std::process::id()));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(root.join("turso"))?;
    fs::create_dir_all(root.join("sqlite"))?;

    let payloads = payloads(rows)?;
    let payload_bytes = payloads.iter().map(|payload| payload.len() as u64).sum();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let turso_result = runtime.block_on(run_turso(&root.join("turso/index.db"), &payloads))?;
    let sqlite_result = run_sqlite(&root.join("sqlite/index.db"), &payloads)?;

    let report = Report {
        format: "same compressed payloads in table(id INTEGER PRIMARY KEY, payload BLOB)",
        workload: "transactional insert, 100 deterministic point reads, full payload scan",
        rows,
        query_samples: 100,
        compression: "zstd level 3, deterministic generated source records",
        payload_bytes,
        engines: vec![turso_result, sqlite_result],
        limitations: vec![
            "This isolates a basic BLOB workload, not the production snapshot schema or AST query plan.",
            "SQLite uses bundled SQLite 3 via rusqlite 0.32.1; Turso uses the repository-pinned turso 0.9.0-pre.6.",
            "Each engine uses its default durability and sidecar behavior; timing is not a controlled cross-machine result.",
            "CPU, peak RSS, cold-cache runs, crash recovery, and concurrent writers are not measured.",
            "Physical byte counts include all files under each engine's benchmark directory after close.",
        ],
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    fs::remove_dir_all(root)?;
    Ok(())
}

fn payloads(rows: usize) -> anyhow::Result<Vec<Vec<u8>>> {
    (0..rows)
        .map(|index| {
            let source = format!(
                "function symbol_{index}() {{ return dependency_{} + {}; }}\n",
                index % 137,
                index % 251
            );
            Ok(zstd::stream::encode_all(source.as_bytes(), 3)?)
        })
        .collect()
}

async fn run_turso(path: &Path, payloads: &[Vec<u8>]) -> anyhow::Result<EngineResult> {
    let db = Builder::new_local(&path.to_string_lossy()).build().await?;
    let connection = db.connect()?;
    connection
        .execute_batch(
            "CREATE TABLE blobs (id INTEGER PRIMARY KEY, payload BLOB NOT NULL);
             BEGIN IMMEDIATE;",
        )
        .await?;
    let started = Instant::now();
    for (id, payload) in payloads.iter().enumerate() {
        connection
            .execute(
                "INSERT INTO blobs(id, payload) VALUES (?1, ?2)",
                params![id as i64, payload.as_slice()],
            )
            .await?;
    }
    connection.execute_batch("COMMIT;").await?;
    let write_micros = started.elapsed().as_micros();

    let mut samples = Vec::with_capacity(100);
    for query in 0..100 {
        let id = (query * 7919) % payloads.len();
        let started = Instant::now();
        let mut rows = connection
            .query("SELECT payload FROM blobs WHERE id = ?1", [id as i64])
            .await?;
        if let Some(row) = rows.next().await? {
            let _: Vec<u8> = row.get(0)?;
        }
        samples.push(started.elapsed().as_micros());
    }
    let started = Instant::now();
    let mut rows = connection
        .query("SELECT payload FROM blobs ORDER BY id", ())
        .await?;
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        let _: Vec<u8> = row.get(0)?;
        count += 1;
    }
    let full_scan_micros = started.elapsed().as_micros();
    drop(connection);
    drop(db);
    Ok(engine_result(
        "turso",
        write_micros,
        samples,
        full_scan_micros,
        count,
        payloads,
        path.parent().unwrap(),
    ))
}

fn run_sqlite(path: &Path, payloads: &[Vec<u8>]) -> anyhow::Result<EngineResult> {
    let mut connection = SqliteConnection::open(path)?;
    connection
        .execute_batch("CREATE TABLE blobs (id INTEGER PRIMARY KEY, payload BLOB NOT NULL);")?;
    let started = Instant::now();
    {
        let tx = connection.transaction()?;
        {
            let mut insert = tx.prepare("INSERT INTO blobs(id, payload) VALUES (?1, ?2)")?;
            for (id, payload) in payloads.iter().enumerate() {
                insert.execute(sqlite_params![id as i64, payload])?;
            }
        }
        tx.commit()?;
    }
    let write_micros = started.elapsed().as_micros();
    let mut samples = Vec::with_capacity(100);
    for query in 0..100 {
        let id = (query * 7919) % payloads.len();
        let started = Instant::now();
        let _: Vec<u8> = connection.query_row(
            "SELECT payload FROM blobs WHERE id = ?1",
            [id as i64],
            |row| row.get(0),
        )?;
        samples.push(started.elapsed().as_micros());
    }
    let started = Instant::now();
    let mut statement = connection.prepare("SELECT payload FROM blobs ORDER BY id")?;
    let mut rows = statement.query([])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let _: Vec<u8> = row.get(0)?;
        count += 1;
    }
    let full_scan_micros = started.elapsed().as_micros();
    drop(rows);
    drop(statement);
    drop(connection);
    Ok(engine_result(
        "sqlite",
        write_micros,
        samples,
        full_scan_micros,
        count,
        payloads,
        path.parent().unwrap(),
    ))
}

fn engine_result(
    engine: &'static str,
    write_micros: u128,
    mut samples: Vec<u128>,
    full_scan_micros: u128,
    rows_read: usize,
    payloads: &[Vec<u8>],
    directory: &Path,
) -> EngineResult {
    samples.sort_unstable();
    let physical_bytes_after_close = directory_bytes(directory).unwrap_or(0);
    let database = directory.join("index.db");
    let main_bytes = fs::metadata(&database)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    EngineResult {
        engine,
        write_micros,
        point_query_p50_micros: percentile(&samples, 0.50),
        point_query_p95_micros: percentile(&samples, 0.95),
        point_query_p99_micros: percentile(&samples, 0.99),
        point_query_max_micros: samples.last().copied().unwrap_or(0),
        point_query_samples_micros: samples,
        full_scan_micros,
        payload_bytes: payloads.iter().map(|payload| payload.len() as u64).sum(),
        rows_read,
        physical_bytes_after_close,
        sidecar_bytes_after_close: physical_bytes_after_close.saturating_sub(main_bytes),
    }
}

fn percentile(samples: &[u128], percentile: f64) -> u128 {
    if samples.is_empty() {
        return 0;
    }
    let index = ((samples.len() - 1) as f64 * percentile).ceil() as usize;
    samples[index.min(samples.len() - 1)]
}

fn directory_bytes(directory: &Path) -> anyhow::Result<u64> {
    let mut total = 0;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            total += entry.metadata()?.len();
        }
    }
    Ok(total)
}
