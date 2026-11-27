use anyhow::{Context, Result};
use fastcq::Scdb;
use notify::{RecursiveMode, Watcher};
use rmcp::{
    ServiceExt, handler::server::wrapper::Parameters, schemars, tool, tool_router, transport::stdio,
};
use serde::Deserialize;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct FileParams {
    path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CommitFileParams {
    commit: String,
    path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SymbolParams {
    name: String,
    scope: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ImpactParams {
    name: String,
    max_depth: Option<usize>,
    limit: Option<usize>,
}

#[derive(Clone)]
struct ScdbMcp {
    db: Scdb,
}

#[tool_router(server_handler)]
impl ScdbMcp {
    #[tool(description = "Return the normalized structural AST for an indexed Rust or Go file.")]
    async fn get_ast(&self, Parameters(params): Parameters<FileParams>) -> String {
        match self.db.get_file(&params.path).await {
            Ok(Some(ast)) => {
                serde_json::to_string(&ast).unwrap_or_else(|e| format!("serialization error: {e}"))
            }
            Ok(None) => format!("File is not indexed: {}", params.path),
            Err(error) => format!("SCDB error: {error:#}"),
        }
    }

    #[tool(description = "Return a file AST at an indexed Git commit.")]
    async fn get_commit_ast(&self, Parameters(params): Parameters<CommitFileParams>) -> String {
        match self.db.get_commit_file(&params.commit, &params.path).await {
            Ok(Some(ast)) => {
                serde_json::to_string(&ast).unwrap_or_else(|e| format!("serialization error: {e}"))
            }
            Ok(None) => format!(
                "File is not indexed at commit {}: {}",
                params.commit, params.path
            ),
            Err(error) => format!("FastCQ error: {error:#}"),
        }
    }

    #[tool(description = "Return current SCDB file, unique structure, and encoded payload counts.")]
    async fn stats(&self) -> String {
        self.db
            .stats()
            .await
            .unwrap_or_else(|error| format!("SCDB error: {error:#}"))
    }

    #[tool(
        description = "Remove unreferenced structural/symbol dictionary rows. Turso currently retains freed database pages; this command does not promise to shrink the file."
    )]
    async fn compact(&self) -> String {
        match self.db.compact().await {
            Ok(reclaimed) => format!(
                "orphan pruning complete; physical_bytes_delta={reclaimed}; {}",
                self.db.stats().await.unwrap_or_default()
            ),
            Err(error) => format!("FastCQ error: {error:#}"),
        }
    }

    #[tool(
        description = "Verify stored AST payload sizes, hashes, encodings, and database references."
    )]
    async fn verify(&self) -> String {
        match self.db.verify().await {
            Ok(report) => serde_json::to_string(&report)
                .unwrap_or_else(|e| format!("serialization error: {e}")),
            Err(error) => format!("FastCQ verification failed: {error:#}"),
        }
    }

    #[tool(
        description = "Find syntactic declarations by spelling in the current working tree; not semantic resolution."
    )]
    async fn find_symbols(&self, Parameters(params): Parameters<SymbolParams>) -> String {
        match self
            .db
            .find_symbols(
                &params.name,
                params.scope.as_deref(),
                params.limit.unwrap_or(100),
            )
            .await
        {
            Ok(results) => serde_json::to_string(&results)
                .unwrap_or_else(|e| format!("serialization error: {e}")),
            Err(error) => format!("FastCQ error: {error:#}"),
        }
    }

    #[tool(
        description = "Find syntactic identifier occurrences by spelling in the current working tree; not semantically resolved references."
    )]
    async fn find_references(&self, Parameters(params): Parameters<SymbolParams>) -> String {
        match self
            .db
            .find_references(
                &params.name,
                params.scope.as_deref(),
                params.limit.unwrap_or(100),
            )
            .await
        {
            Ok(results) => serde_json::to_string(&results)
                .unwrap_or_else(|e| format!("serialization error: {e}")),
            Err(error) => format!("FastCQ error: {error:#}"),
        }
    }

    #[tool(
        description = "Build a bounded file-level impact graph by matching identifier spellings. This is a syntactic approximation, not semantic impact analysis."
    )]
    async fn impact_tree(&self, Parameters(params): Parameters<ImpactParams>) -> String {
        match self
            .db
            .impact_tree(
                &params.name,
                params.max_depth.unwrap_or(2),
                params.limit.unwrap_or(100),
            )
            .await
        {
            Ok(result) => serde_json::to_string(&result)
                .unwrap_or_else(|e| format!("serialization error: {e}")),
            Err(error) => format!("FastCQ error: {error:#}"),
        }
    }

    #[tool(
        description = "Re-scan supported source files under the configured root; unchanged structures are skipped."
    )]
    async fn refresh(&self) -> String {
        match self.db.index_all().await {
            Ok(results) => format!(
                "scanned={} updated={}",
                results.len(),
                results.iter().filter(|r| r.changed).count()
            ),
            Err(error) => format!("SCDB error: {error:#}"),
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let (root, db_path, ingest_only) = args()?;
    let root = std::fs::canonicalize(&root)
        .with_context(|| format!("source root does not exist: {}", root.display()))?;
    let db = Scdb::open(&root, &db_path).await?;
    let history_metrics = db.ingest_git_history().await?;
    eprintln!("FastCQ Git history indexed: {history_metrics}");
    if ingest_only {
        let scan_started = std::time::Instant::now();
        let initial = db.index_all().await?;
        let scan_elapsed_ms = scan_started.elapsed().as_millis();
        eprintln!(
            "SCDB ready: root={} indexed={} changed={} working_tree_scan_ms={}",
            root.display(),
            initial.len(),
            initial.iter().filter(|r| r.changed).count(),
            scan_elapsed_ms
        );
        println!("history={history_metrics}\n{}", db.stats().await?);
        return Ok(());
    }

    let pending_paths = Arc::new(Mutex::new(HashSet::<PathBuf>::new()));
    let event_notify = Arc::new(Notify::new());
    let watcher_failed = Arc::new(AtomicBool::new(false));
    let event_paths = pending_paths.clone();
    let event_signal = event_notify.clone();
    let event_failed = watcher_failed.clone();
    let event_root = root.clone();
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
            Ok(event) => {
                for path in event.paths {
                    if watchable(&event_root, &path) {
                        event_paths
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(path);
                        event_signal.notify_one();
                    }
                }
            }
            Err(error) => {
                eprintln!("SCDB watcher error; scheduling reconciliation: {error}");
                event_failed.store(true, Ordering::Release);
                event_signal.notify_one();
            }
        })?;
    watcher
        .watch(&root, RecursiveMode::Recursive)
        .context("watch source root")?;
    tokio::spawn(watch_files(
        db.clone(),
        pending_paths,
        event_notify,
        watcher_failed,
    ));
    let scan_started = std::time::Instant::now();
    let initial = db.index_all().await?;
    let scan_elapsed_ms = scan_started.elapsed().as_millis();
    eprintln!(
        "SCDB ready: root={} indexed={} changed={} working_tree_scan_ms={}",
        root.display(),
        initial.len(),
        initial.iter().filter(|r| r.changed).count(),
        scan_elapsed_ms
    );

    let service = ScdbMcp { db }.serve(stdio()).await?;
    service.waiting().await?;
    drop(watcher);
    Ok(())
}

async fn watch_files(
    db: Scdb,
    pending_paths: Arc<Mutex<HashSet<PathBuf>>>,
    event_notify: Arc<Notify>,
    watcher_failed: Arc<AtomicBool>,
) {
    loop {
        event_notify.notified().await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        if watcher_failed.swap(false, Ordering::AcqRel) {
            match db.index_all().await {
                Ok(results) => eprintln!(
                    "SCDB watcher reconciled files={} changed={}",
                    results.len(),
                    results.iter().filter(|r| r.changed).count()
                ),
                Err(error) => eprintln!("SCDB watcher reconciliation failed: {error:#}"),
            }
            continue;
        }
        let mut changed = pending_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect::<Vec<_>>();
        changed.sort();
        changed.dedup();
        for path in changed {
            match db.index_path(&path).await {
                Ok(Some(result)) if result.changed => {
                    eprintln!("SCDB updated {} {}", result.path, result.hash)
                }
                Ok(_) => {}
                Err(error) => eprintln!("SCDB could not update {}: {error:#}", path.display()),
            }
        }
    }
}

fn supported(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("rs" | "go" | "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs")
    )
}

fn watchable(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
        && supported(path)
        && path.strip_prefix(root).is_ok_and(|relative| {
            !relative.components().any(|component| {
                matches!(
                    component.as_os_str().to_str(),
                    Some(".git" | "target" | "node_modules" | "cqdb" | ".angular")
                )
            })
        })
}

fn args() -> Result<(PathBuf, PathBuf, bool)> {
    let mut root = std::env::current_dir()?;
    let mut db = PathBuf::from("cqdb/codebase-turso-v1.cqdb");
    let mut ingest_only = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => root = args.next().context("--root requires a directory")?.into(),
            "--db" => db = args.next().context("--db requires a path")?.into(),
            "--ingest-only" => ingest_only = true,
            "--help" | "-h" => {
                println!("fastcq-mcp [--root <repository>] [--db <database-file>] [--ingest-only]");
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown argument: {other}"),
        }
    }
    if db.is_relative() {
        db = root.join(db);
    }
    Ok((root, db, ingest_only))
}
